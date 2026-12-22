//! The job `moderation.decided`: what must follow a decision once it is committed, enqueued in
//! the decision's own transaction through sn-jobs, so a crash after the commit loses none of it
//! (DECISIONS Revision 48). Its handler is idempotent, since a job runs at least once:
//! - `PostGone` for a removed post, which the feed caches drop again harmlessly;
//! - the suspension hook (`Hub::close_user` in sn-api), which closes nothing twice;
//! - one `report_decision` notification per decided report that still has a reporter, each in
//!   its own transaction: the reporter's `users` row `FOR NO KEY UPDATE` first, the only `users`
//!   row it takes, then the notification only if that report's is not there yet.
//!
//! There is no faster path after the commit: the decision's answer does not wait for any of it.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sn_core::{Id, SocialEvent};
use sn_graph::{NewNotification, NotificationKind};
use sn_jobs::{ClaimedJob, JobError, JobHandler, NewJob};

use crate::Inner;

pub(crate) const KIND: &str = "moderation.decided";

/// What a decision leaves to do.
pub(crate) struct FollowUp {
    pub(crate) action_id: Id,
    pub(crate) reports: Vec<i64>,
    pub(crate) suspended: Option<Id>,
    /// The removed post and its author.
    pub(crate) post_gone: Option<(Id, Id)>,
}

impl FollowUp {
    pub(crate) fn job(&self) -> NewJob {
        NewJob {
            kind: KIND,
            dedup_key: self.action_id.to_string(),
            payload: json!({
                "action_id": self.action_id.as_i64(),
                "reports": self.reports,
                "suspended": self.suspended.map(Id::as_i64),
                "post_gone": self.post_gone.map(|(p, a)| json!({"post_id": p.as_i64(), "author_id": a.as_i64()})),
            }),
            delay: Duration::ZERO,
            owner_id: None,
            max_attempts: 10,
        }
    }
}

const REPORTER_SQL: &str = "SELECT reporter_id FROM reports WHERE id = $1";
const LOCK_REPORTER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
const SENT_SQL: &str = "SELECT EXISTS (SELECT 1 FROM notifications \
     WHERE user_id = $1 AND kind = $2 AND report_id = $3)";

/// The `report_decision` notification of one report's reporter, once.
async fn notify_reporter(inner: &Inner, report: i64) -> Result<(), sqlx::Error> {
    let mut tx = inner.pool.begin().await?;
    let reporter: Option<Option<i64>> = sqlx::query_scalar(REPORTER_SQL)
        .bind(report)
        .fetch_optional(&mut *tx)
        .await?;
    // A report pruned meanwhile, or whose reporter was purged: nobody left to tell.
    let Some(Some(reporter)) = reporter else {
        return tx.commit().await;
    };
    let locked: Option<i32> = sqlx::query_scalar(LOCK_REPORTER_SQL)
        .bind(reporter)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return tx.commit().await;
    }
    let sent: bool = sqlx::query_scalar(SENT_SQL)
        .bind(reporter)
        .bind(NotificationKind::ReportDecision as i16)
        .bind(report)
        .fetch_one(&mut *tx)
        .await?;
    if !sent {
        inner
            .graph
            .notify(
                &mut tx,
                NewNotification {
                    user_id: Id::from_i64(reporter),
                    kind: NotificationKind::ReportDecision,
                    actor_id: None,
                    post_id: None,
                    comment_id: None,
                    statement_id: None,
                    report_id: Some(Id::from_i64(report)),
                },
            )
            .await?;
    }
    tx.commit().await
}

struct Decided {
    inner: Arc<Inner>,
}

impl JobHandler for Decided {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(60)
    }

    fn concurrency(&self) -> usize {
        4
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    fn run<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let p = &job.payload;
            let id = |v: &Value| v.as_i64().map(Id::from_i64);
            if let Some(gone) = p.get("post_gone")
                && let (Some(post_id), Some(author_id)) = (
                    gone.get("post_id").and_then(id),
                    gone.get("author_id").and_then(id),
                )
            {
                self.inner
                    .social
                    .emit(SocialEvent::PostGone { post_id, author_id });
            }
            if let (Some(user), Some(hook)) =
                (p.get("suspended").and_then(id), self.inner.on_suspend.get())
            {
                hook(user);
            }
            let reports = p
                .get("reports")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_i64).collect::<Vec<_>>())
                .unwrap_or_default();
            for report in reports {
                notify_reporter(&self.inner, report)
                    .await
                    .map_err(|e| JobError::Retryable(format!("notifying a reporter: {e}")))?;
            }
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

pub(crate) fn handlers(inner: &Arc<Inner>) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(Decided {
        inner: inner.clone(),
    })]
}
