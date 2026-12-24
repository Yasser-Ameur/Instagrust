//! The `users.adult_date` job (below) and the `sessions.prune` job (DESIGN 4.11): deletes sessions ended or expired more than 30 days
//! ago, and sessions last seen more than the idle limit plus 30 days ago, in batches, so no
//! statement holds a large set of row locks.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// Rows one statement deletes at most. The statements carry the same number as a literal.
pub(crate) const BATCH: u64 = 10_000;

/// One batch of sessions ended or expired more than 30 days ago: the ids through the
/// `sessions_prune` index on `coalesce(ended_at, expires_at)`, then the rows through the primary
/// key. The ids are collected into an array first, because with `id IN (subquery)` the planner
/// joined against a sequential scan of the whole table. The statement has no parameter and its
/// LIMIT is a literal, so a generic plan is the same as a custom one and keeps both indexes. A
/// row another transaction holds (the session's own user writing it) is skipped and left for the
/// next run, so the prune never waits and cannot close a cycle.
pub(crate) const PRUNE_SQL: &str = "DELETE FROM sessions WHERE id = ANY(ARRAY( \
     SELECT id FROM sessions WHERE coalesce(ended_at, expires_at) < now() - interval '30 days' \
     ORDER BY coalesce(ended_at, expires_at) LIMIT 10000 FOR UPDATE SKIP LOCKED))";

/// One batch of sessions last seen more than `idle_days` + 30 days ago. A session idle that long
/// can no longer sign anyone in, and nothing else would end it before its absolute expiry.
///
/// No index on `last_seen_at` exists, because the session layer touches that column once a
/// minute and an index on it would make every touch a non HOT update. The candidates come
/// through `sessions_prune` instead: a session is created no later than it was last seen and
/// expires `absolute_days` after creation, so one idle past the limit expires before now +
/// (`absolute_days` - `idle_days` - 30) days, and an ended one has an even earlier key. The scan
/// therefore covers only sessions that expire within that span (30 days by default) and filters
/// them on `last_seen_at`. A session created under a longer absolute lifetime than the current
/// one may fall outside the span; the expiry rule still removes it 30 days after it expires.
///
/// $1 is the largest key the previous batch deleted (the Unix epoch for the first), so each
/// batch scans on from where the last one stopped instead of reading every live session before
/// it again; live sessions sharing that exact key are read twice at most. The statement returns
/// the keys it deleted. The day counts are clamped configuration values written as literals,
/// like the LIMIT.
pub(crate) fn idle_sql(idle_days: u32, absolute_days: u32) -> String {
    let idle = i64::from(idle_days.min(36_500)) + 30;
    let ahead = i64::from(absolute_days.min(36_500)) - idle;
    format!(
        "DELETE FROM sessions WHERE id = ANY(ARRAY( \
         SELECT id FROM sessions \
         WHERE coalesce(ended_at, expires_at) >= $1 \
           AND coalesce(ended_at, expires_at) < now() + interval '{ahead} days' \
           AND last_seen_at < now() - interval '{idle} days' \
         ORDER BY coalesce(ended_at, expires_at) LIMIT {BATCH} FOR UPDATE SKIP LOCKED)) \
         RETURNING coalesce(ended_at, expires_at)"
    )
}

/// The lower bound of the first idle batch.
pub(crate) const IDLE_START: sn_core::Timestamp = sn_core::Timestamp::UNIX_EPOCH;

/// Runs one idle batch from `after`: the rows deleted and the largest key among them, the next
/// batch's lower bound.
pub(crate) async fn idle_batch<'c>(
    executor: impl sqlx::PgExecutor<'c>,
    sql: &str,
    after: sn_core::Timestamp,
) -> Result<(u64, Option<sn_core::Timestamp>), sqlx::Error> {
    let keys: Vec<sn_core::Timestamp> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(after)
        .fetch_all(executor)
        .await?;
    let deleted = u64::try_from(keys.len()).unwrap_or(u64::MAX);
    Ok((deleted, keys.into_iter().max()))
}

/// What one run did: rows deleted, statements run and the longest of them.
pub(crate) struct PruneReport {
    pub(crate) deleted: u64,
    pub(crate) statements: u32,
    pub(crate) longest: Duration,
}

impl PruneReport {
    fn record(&mut self, began: Instant, deleted: u64) {
        self.longest = self.longest.max(began.elapsed());
        self.statements += 1;
        self.deleted += deleted;
    }
}

/// Runs each rule's statement until it deletes fewer than a batch.
pub(crate) async fn prune_sessions(
    pool: &sqlx::PgPool,
    idle_days: u32,
    absolute_days: u32,
) -> Result<PruneReport, sqlx::Error> {
    let mut report = PruneReport {
        deleted: 0,
        statements: 0,
        longest: Duration::ZERO,
    };
    loop {
        let began = Instant::now();
        let done = sqlx::query(PRUNE_SQL).execute(pool).await?;
        report.record(began, done.rows_affected());
        if done.rows_affected() < BATCH {
            break;
        }
    }
    let sql = idle_sql(idle_days, absolute_days);
    let mut after = IDLE_START;
    loop {
        let began = Instant::now();
        let (deleted, last) = idle_batch(pool, &sql, after).await?;
        report.record(began, deleted);
        match last {
            Some(key) if deleted >= BATCH => after = key,
            _ => break,
        }
    }
    Ok(report)
}

/// One batch of people whose day to turn 18 has come and whose row still holds it, the ids through
/// the `users_minor_until` index, which holds only rows with a real date. The statement has no
/// parameter and its LIMIT is a literal, like the others here.
pub(crate) const COARSEN_SQL: &str = "UPDATE users SET adult_from = DATE '1970-01-01' \
     WHERE id = ANY(ARRAY( \
       SELECT id FROM users WHERE adult_from > DATE '1970-01-01' \
         AND adult_from <= (now() AT TIME ZONE 'UTC')::date LIMIT 10000))";

/// Replaces, batch by batch, the date of everyone who is an adult now with the one date that
/// says so (`age::adult_sentinel`), so a birth month is kept only until the day it stops
/// mattering. Returns the rows changed.
pub(crate) async fn coarsen_adult_dates(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    let mut changed = 0;
    loop {
        let done = sqlx::query(COARSEN_SQL).execute(pool).await?;
        changed += done.rows_affected();
        if done.rows_affected() < BATCH {
            return Ok(changed);
        }
    }
}

struct AdultDates {
    pool: sqlx::PgPool,
}

impl JobHandler for AdultDates {
    fn kind(&self) -> &'static str {
        "users.adult_date"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(5 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it changes only dates that have passed.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let changed = coarsen_adult_dates(&self.pool)
                .await
                .map_err(|e| JobError::Retryable(format!("coarsening adult dates: {e}")))?;
            tracing::info!(changed, "adult dates coarsened");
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

struct SessionsPrune {
    pool: sqlx::PgPool,
    idle_days: u32,
    absolute_days: u32,
}

impl JobHandler for SessionsPrune {
    fn kind(&self) -> &'static str {
        "sessions.prune"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(5 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it deletes only what is still past the limits.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let report = prune_sessions(&self.pool, self.idle_days, self.absolute_days)
                .await
                .map_err(|e| JobError::Retryable(format!("pruning sessions: {e}")))?;
            tracing::info!(
                deleted = report.deleted,
                statements = report.statements,
                longest_ms = u64::try_from(report.longest.as_millis()).unwrap_or(u64::MAX),
                "sessions pruned"
            );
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

pub(crate) fn handlers(
    pool: &sqlx::PgPool,
    idle_days: u32,
    absolute_days: u32,
) -> Vec<Arc<dyn JobHandler>> {
    vec![
        Arc::new(SessionsPrune {
            pool: pool.clone(),
            idle_days,
            absolute_days,
        }),
        Arc::new(AdultDates { pool: pool.clone() }),
    ]
}
