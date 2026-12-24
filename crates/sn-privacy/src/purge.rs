//! The job `user.purge` (DESIGN 4.11, 6.2): every user whose deletion date has passed is purged,
//! crate by crate in the order of DESIGN 6.2, and the audit row `deletion.purged` is appended
//! last. Every hook is idempotent, so a run that stops (a failed hook, a crash) leaves the user
//! with a date in the past, which the next scan finds and finishes; a user's rows left by an
//! earlier step are also removed by the cascade of the last one.
//!
//! Nothing here holds a lock across the steps. The first transaction only checks, under the
//! user's row, that the date has passed (`deletion` explains why a restore then cannot succeed);
//! each hook then takes the user's row itself.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sn_core::{Id, Timestamp};
use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::export::release_all;
use crate::{Inner, Privacy, remove_archives};

/// The lost audit rows one run writes at most. The scan of due users has no cap: the notice says
/// erasure usually comes within an hour of the grace and a large backlog can take longer, so one
/// run purges every user due, and the runner renews the lease while it goes on.
const RUN_LIMIT: i64 = 200;

struct UserPurge(Arc<Inner>);

pub(crate) fn handlers(inner: &Arc<Inner>) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(UserPurge(inner.clone()))]
}

fn step(name: &'static str) -> impl Fn(sqlx::Error) -> String {
    move |e| format!("{name}: {e}")
}

impl Privacy {
    /// Whether the user's date has passed, read under the user's row after the lock was had.
    /// False for a user who is gone or has no date (restored).
    async fn is_due(&self, user: Id) -> Result<bool, sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        let locked: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
                .bind(user.as_i64())
                .fetch_optional(&mut *tx)
                .await?;
        let due = if locked.is_some() {
            sqlx::query_scalar::<_, Option<bool>>(
                "SELECT deletion_due_at <= clock_timestamp() FROM users WHERE id = $1",
            )
            .bind(user.as_i64())
            .fetch_one(&mut *tx)
            .await?
            .unwrap_or(false)
        } else {
            false
        };
        tx.commit().await?;
        Ok(due)
    }

    /// The eight steps of DESIGN 6.2, with this crate's exports before the last. A step that
    /// fails stops the purge there, with the earlier ones done.
    async fn purge_one(&self, user: Id) -> Result<(), String> {
        let inner = &self.inner;
        // 1 and 2: chat before the devices, which the purge itself holds (DECISIONS Revision 58).
        inner.chat.purge_user(user).await.map_err(step("chat"))?;
        inner
            .devices
            .purge_user(user)
            .await
            .map_err(step("devices"))?;
        // 3, 4, 5, 6
        inner.social.purge_user(user).await.map_err(step("posts"))?;
        inner.graph.purge_user(user).await.map_err(step("graph"))?;
        inner.media.purge_user(user).await.map_err(step("media"))?;
        inner
            .safety
            .purge_user(user)
            .await
            .map_err(step("reports"))?;
        // 7
        let Some(events) = inner.events.get() else {
            return Err("the event log is not wired: step 7 of the purge cannot run".to_owned());
        };
        events.purge_user(user).await.map_err(step("events"))?;
        // A job names its user in `owner_id` for the per user caps (media jobs do). The row stays,
        // as a finished job does until its own retention, but no column keeps the purged id.
        sqlx::query(
            "UPDATE jobs SET owner_id = NULL WHERE id = ANY(ARRAY( \
               SELECT id FROM jobs WHERE owner_id = $1 ORDER BY id FOR UPDATE))",
        )
        .bind(user.as_i64())
        .execute(&inner.pool)
        .await
        .map_err(step("jobs"))?;
        // The archives of the user's exports give their blobs back before their rows cascade.
        let mut tx = inner.pool.begin().await.map_err(step("exports"))?;
        let archives = release_all(&mut tx, user).await.map_err(step("exports"))?;
        tx.commit().await.map_err(step("exports"))?;
        // Their files go now, not after the hour of `blob.gc`.
        remove_archives(inner, &archives).await;
        // 8
        inner
            .accounts
            .purge_user(user)
            .await
            .map_err(step("accounts"))?;
        // The audit row last, naming the user by the numeric id the retention keeps.
        self.append_purged(user, json!({}))
            .await
            .map_err(step("audit"))
    }

    /// Appends `deletion.purged` for a user whose account is gone, unless the row is there
    /// already: a run that lost its lease may finish a user another run has finished. The check
    /// and the append are under the purge lock, so two runs cannot both find none.
    async fn append_purged(&self, user: Id, detail: Value) -> Result<(), sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let missing: Option<i32> = sqlx::query_scalar(
            "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM users WHERE id = $1) \
               AND NOT EXISTS (SELECT 1 FROM audit_log \
                               WHERE object_id = $1 AND action = 'deletion.purged')",
        )
        .bind(user.as_i64())
        .fetch_optional(&mut *tx)
        .await?;
        if missing.is_some() {
            self.inner
                .audit(&mut tx, None, "deletion.purged", user, detail)
                .await?;
        }
        tx.commit().await
    }

    /// Writes the `deletion.purged` row of a user whose account is gone but whose row is not
    /// there: the process stopped between `Accounts::purge_user` and the append (review finding M5).
    /// The scan above finds only users still present, so this looks the other way, at the
    /// `deletion.scheduled` rows of the last `grace_days + 7` days (a range of the primary key,
    /// whose ids lead with their time) naming a user that no longer exists and has no
    /// `deletion.purged` row. Each is re-checked in the transaction that appends, with
    /// `recovered` in the detail so the row says it was written late.
    async fn repair_missing_audit(&self) -> Result<(), String> {
        let since_ms = i64::from(self.inner.grace_days + 7) * 86_400_000;
        let from = Id::min_at(sn_core::Timestamp::now_utc().unix_timestamp() * 1000 - since_ms);
        let lost: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT s.object_id FROM audit_log s \
             WHERE s.id >= $1 AND s.action = 'deletion.scheduled' \
               AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = s.object_id) \
               AND NOT EXISTS (SELECT 1 FROM audit_log p \
                               WHERE p.object_id = s.object_id AND p.action = 'deletion.purged') \
             LIMIT $2",
        )
        .bind(from.as_i64())
        .bind(RUN_LIMIT)
        .fetch_all(&self.inner.pool)
        .await
        .map_err(step("looking for a lost audit row"))?;
        for id in lost {
            self.append_purged(Id::from_i64(id), json!({ "recovered": true }))
                .await
                .map_err(step("audit"))?;
        }
        Ok(())
    }

    /// One run: the audit rows an earlier run lost are written first. A first pass then takes
    /// every user whose date has passed, in id order, each purged in turn; a second takes those
    /// who became due after the run started, so it also covers ids the first had gone past and
    /// leaves the ones the first failed on to the next run. A user whose purge fails does not
    /// stop the others; the first failure is returned at the end.
    async fn purge_due(&self) -> Result<(), JobError> {
        let mut first_failure: Option<String> = None;
        if let Err(message) = self.repair_missing_audit().await {
            tracing::warn!(error = %message, "a lost purge audit row was not repaired");
            first_failure = Some(message);
        }
        let scan_failed = |e| JobError::Retryable(format!("scanning for due users: {e}"));
        let started: Timestamp = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&self.inner.pool)
            .await
            .map_err(scan_failed)?;
        for due_after in [None, Some(started)] {
            let mut after = 0i64;
            loop {
                let batch: Vec<i64> = sqlx::query_scalar(
                    "SELECT id FROM users WHERE deletion_due_at <= now() AND id > $1 \
                       AND ($2::timestamptz IS NULL OR deletion_due_at > $2) \
                     ORDER BY id LIMIT 20",
                )
                .bind(after)
                .bind(due_after)
                .fetch_all(&self.inner.pool)
                .await
                .map_err(scan_failed)?;
                let Some(last) = batch.last().copied() else {
                    break;
                };
                after = last;
                for id in batch {
                    let user = Id::from_i64(id);
                    let outcome = match self.is_due(user).await {
                        Ok(true) => self.purge_one(user).await,
                        Ok(false) => Ok(()),
                        Err(e) => Err(format!("checking the date: {e}")),
                    };
                    if let Err(message) = outcome {
                        tracing::warn!(user = %user, error = %message, "a purge did not finish");
                        // The job row keeps this text, so it names no user; the log line above does.
                        first_failure.get_or_insert(format!("a purge did not finish: {message}"));
                    }
                }
            }
        }
        match first_failure {
            None => Ok(()),
            Some(message) => Err(JobError::Retryable(message)),
        }
    }
}

impl JobHandler for UserPurge {
    fn kind(&self) -> &'static str {
        "user.purge"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(30 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// The scan: each crate's `purge_user` is idempotent, so a rerun after a failure or a crash
    /// finishes what was left.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            Privacy {
                inner: self.0.clone(),
            }
            .purge_due()
            .await
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}
