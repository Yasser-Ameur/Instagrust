//! The `notifications.prune` job (DESIGN 4.11): deletes notifications older than
//! `safety.notification_retention_days`, in batches, so no statement holds a large set of row
//! locks.

use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// Rows one statement deletes at most. The statement carries the same number as a literal.
const BATCH: u64 = 10_000;

/// One batch of notifications past the retention, oldest first, found through
/// `notifications_age` and deleted through the primary key. The ids are collected into an array
/// first, so the planner cannot turn the subquery into a join over the whole table. The rows of
/// a batch are locked in ascending id order before they go, the order of every other writer of
/// several notifications. The statement has no parameter: the retention, clamped to 1 to 36,500
/// days, is an integer literal like the LIMIT, so a generic plan is the same as a custom one.
pub(crate) fn prune_sql(retention_days: u32) -> String {
    let days = retention_days.clamp(1, 36_500);
    format!(
        "DELETE FROM notifications WHERE id = ANY(ARRAY(SELECT id FROM notifications \
         WHERE id = ANY(ARRAY( \
           SELECT id FROM notifications WHERE created_at < now() - interval '{days} days' \
           ORDER BY created_at LIMIT {BATCH})) \
         ORDER BY id FOR UPDATE))"
    )
}

/// Runs the statement until it deletes fewer than a batch; returns the rows deleted.
pub(crate) async fn prune_notifications(
    pool: &sqlx::PgPool,
    retention_days: u32,
) -> Result<u64, sqlx::Error> {
    let sql = prune_sql(retention_days);
    let mut deleted = 0;
    loop {
        let done = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .execute(pool)
            .await?;
        deleted += done.rows_affected();
        if done.rows_affected() < BATCH {
            return Ok(deleted);
        }
    }
}

struct NotificationsPrune {
    pool: sqlx::PgPool,
    retention_days: u32,
}

impl JobHandler for NotificationsPrune {
    fn kind(&self) -> &'static str {
        "notifications.prune"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it deletes only what is still past the retention.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let deleted = prune_notifications(&self.pool, self.retention_days)
                .await
                .map_err(|e| JobError::Retryable(format!("pruning notifications: {e}")))?;
            tracing::info!(deleted, "notifications pruned");
            Ok(())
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

pub(crate) fn handlers(pool: &sqlx::PgPool, retention_days: u32) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(NotificationsPrune {
        pool: pool.clone(),
        retention_days,
    })]
}
