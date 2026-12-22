//! The `reports.prune` job (DESIGN 4.11): deletes reports, moderation actions and statements of
//! reasons older than `safety.report_retention_days`, in batches, so no statement holds a large
//! set of row locks.

use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// Rows one statement deletes at most. The statements carry the same number as a literal.
const BATCH: u64 = 10_000;
/// Batches of each table one run deletes at most, 100,000 rows, seconds of work against a lease
/// of 10 minutes. A larger backlog is left for the next daily run, so it drains at 100,000 rows
/// of each table a day; the instance's own volume is a small part of that.
const MAX_BATCHES: usize = 10;

/// The retention in days, clamped to 1 to 36,500, written into the statements as an integer
/// literal like the LIMIT, so a generic plan is the same as a custom one.
fn days(retention_days: u32) -> u32 {
    retention_days.clamp(1, 36_500)
}

/// One batch of reports past the retention, oldest first through `reports_age`, locked in id
/// order, the order a purge takes a user's reports in, so the two never wait on each other in a
/// cycle.
fn reports_sql(retention_days: u32) -> String {
    let days = days(retention_days);
    format!(
        "SELECT id FROM reports WHERE id = ANY(ARRAY( \
         SELECT id FROM reports WHERE created_at < now() - interval '{days} days' \
         ORDER BY created_at LIMIT {BATCH})) ORDER BY id FOR UPDATE"
    )
}

/// The locked batch; each deletion cascades to its links in `action_reports` through
/// `action_reports_report`.
const DELETE_REPORTS_SQL: &str = "DELETE FROM reports WHERE id = ANY($1)";

/// One batch of actions past the retention, oldest first, through `moderation_actions_age`.
fn actions_sql(retention_days: u32) -> String {
    let days = days(retention_days);
    format!(
        "SELECT id FROM moderation_actions WHERE created_at < now() - interval '{days} days' \
         ORDER BY created_at LIMIT {BATCH}"
    )
}

/// An action's statement and links go before the action, which they reference.
const DELETE_STATEMENTS_SQL: &str = "DELETE FROM statements_of_reasons WHERE action_id = ANY($1)";
const DELETE_LINKS_SQL: &str = "DELETE FROM action_reports WHERE action_id = ANY($1)";
const DELETE_ACTIONS_SQL: &str = "DELETE FROM moderation_actions WHERE id = ANY($1)";

/// Deletes what is past the retention, at most [`MAX_BATCHES`] batches of each table; returns
/// the reports and the actions deleted, and whether a batch limit was reached. Each batch of
/// actions goes with its statements and links in one transaction, so no statement is ever left
/// without its action.
pub(crate) async fn prune(
    pool: &sqlx::PgPool,
    retention_days: u32,
) -> Result<(u64, u64, bool), sqlx::Error> {
    let sql = reports_sql(retention_days);
    let mut reports = 0;
    let mut more = true;
    for _ in 0..MAX_BATCHES {
        let mut tx = pool.begin().await?;
        let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .fetch_all(&mut *tx)
            .await?;
        let done = sqlx::query(DELETE_REPORTS_SQL)
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        reports += done.rows_affected();
        if u64::try_from(ids.len()).unwrap_or(u64::MAX) < BATCH {
            more = false;
            break;
        }
    }
    let sql = actions_sql(retention_days);
    let mut actions = 0;
    for _ in 0..MAX_BATCHES {
        let mut tx = pool.begin().await?;
        let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .fetch_all(&mut *tx)
            .await?;
        for statement in [DELETE_STATEMENTS_SQL, DELETE_LINKS_SQL, DELETE_ACTIONS_SQL] {
            sqlx::query(statement).bind(&ids).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        let n = u64::try_from(ids.len()).unwrap_or(u64::MAX);
        actions += n;
        if n < BATCH {
            return Ok((reports, actions, more));
        }
    }
    Ok((reports, actions, true))
}

struct ReportsPrune {
    pool: sqlx::PgPool,
    retention_days: u32,
}

impl JobHandler for ReportsPrune {
    fn kind(&self) -> &'static str {
        "reports.prune"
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
            let (reports, actions, more) = prune(&self.pool, self.retention_days)
                .await
                .map_err(|e| JobError::Retryable(format!("pruning reports: {e}")))?;
            tracing::info!(reports, actions, more, "reports pruned");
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
    vec![Arc::new(ReportsPrune {
        pool: pool.clone(),
        retention_days,
    })]
}
