//! The durable job queue and its runner (DESIGN 4.2.4, 4.11).
//!
//! Jobs live in the `jobs` table. A job is enqueued inside the caller's transaction (the outbox),
//! claimed under a lease kept on the database clock, and finished only by the holder of its
//! current lease token, the fencing token. Delivery is at least once: a job whose lease passes
//! is moved back to ready and runs again, until its attempts are spent.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::FutureExt;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};

mod runner;

pub use runner::{
    SHUTDOWN_DRAIN_LIMIT, SHUTDOWN_RELEASE_LIMIT, spawn_runner, spawn_runner_with_drain_limit,
};

pub struct NewJob {
    pub kind: &'static str,
    pub dedup_key: String,
    pub payload: serde_json::Value,
    pub delay: std::time::Duration,
    pub owner_id: Option<sn_core::Id>,
    pub max_attempts: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Inserted(sn_core::Id),
    Duplicate,
}

#[derive(Debug, Clone)]
pub struct ClaimedJob {
    pub id: sn_core::Id,
    pub kind: String,
    pub payload: serde_json::Value,
    pub attempt: i32,
    pub max_attempts: i32,
    pub lease_token: i64,
    pub owner_id: Option<sn_core::Id>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LeaseStatus {
    Held,
    Lost,
}

/// Retryable: back off and run again until max_attempts. Permanent: deterministic, never retried.
/// RetryOnce (timeouts and kills): retried only if the job's `timeouts` column is 0, which fail() then sets to 1;
/// a second RetryOnce makes the job dead whatever its attempts. The same definition is used in section 4.11.
#[derive(Debug)]
pub enum JobError {
    Retryable(String),
    RetryOnce(String),
    Permanent(String),
}

impl JobError {
    fn message(&self) -> &str {
        match self {
            JobError::Retryable(m) | JobError::RetryOnce(m) | JobError::Permanent(m) => m,
        }
    }
}

const READY: i16 = 0;
const DEAD: i16 = 3;

/// The first retry waits about this long; each later one doubles it, up to `BACKOFF_CAP`.
const BACKOFF_BASE: Duration = Duration::from_secs(10);
const BACKOFF_CAP: Duration = Duration::from_secs(3600);

/// The class (first key) of the transaction level advisory locks a capped claim takes on each
/// owner it counts, `pg_try_advisory_xact_lock(7002, owner)` with the owner id folded to 31 bits
/// (`owner_lock`). Two int4 keys are a key space apart from sn_db's single bigint keys (7001,
/// 727001, 727100 + cli_node_id).
const OWNER_LOCK_CLASS: i32 = 7002;

/// A capped claim first reads this many of the oldest ready jobs of its kind per place it fills.
const WINDOW_PER_PLACE: i64 = 4;
/// ...and at least this many, at most `WINDOW_MAX`.
const WINDOW_MIN: i64 = 32;
const WINDOW_MAX: i64 = 512;
/// When the window does not fill the batch, a capped claim visits at most this many more owners,
/// in owner id order, continuing where the queue's previous claim of the kind stopped.
const OWNER_HOPS: i64 = 32;

/// A job whose on_dead fails this many times is marked dead without it.
const DEAD_HOOK_TRIES: i32 = 3;

/// `purge_finished` deletes at most this many rows per statement.
const PURGE_BATCH: i64 = 10_000;

/// Connections kept for heartbeats alone, so handlers holding the main pool cannot starve them.
const HEARTBEAT_POOL_SIZE: u32 = 2;

/// Claims ready jobs of one kind with no owner cap: the oldest first through
/// `jobs_ready (kind, run_at)`, which returns them in order and stops at the limit, skipping rows
/// another claim holds.
const CLAIM_UNCAPPED: &str = "\
UPDATE jobs SET state = 1, attempts = attempts + 1, lease_token = nextval('job_lease_seq'), \
    locked_until = now() + $2 * interval '1 microsecond' \
WHERE id IN ( \
    SELECT id FROM jobs \
    WHERE kind = $1 AND state = 0 AND run_at <= now() \
    ORDER BY run_at LIMIT @LIMIT@ FOR UPDATE SKIP LOCKED) \
RETURNING id, kind, payload::text AS payload, attempts, max_attempts, lease_token, owner_id";

/// Deletes one batch of finished jobs older than $1 microseconds, oldest first. The batch is
/// found through `jobs_finished` and deleted by row address (a TID scan), so no plan joins the
/// batch back to the whole table; with `id IN (...)` a generic plan hashed the batch and scanned
/// the table sequentially. A row that moved since it was found keeps its new address and is left
/// for the next batch.
const PURGE_SQL: &str = "\
DELETE FROM jobs WHERE id = ANY(ARRAY( \
    SELECT id FROM jobs WHERE ctid = ANY(ARRAY( \
        SELECT ctid FROM jobs WHERE state IN (2, 3) \
        AND finished_at < now() - $1 * interval '1 microsecond' \
        ORDER BY finished_at LIMIT @LIMIT@)) \
    ORDER BY id FOR UPDATE))";

/// The oldest ready jobs of a kind, the window a capped claim starts from.
const CAPPED_WINDOW: &str = "\
SELECT id, owner_id FROM jobs WHERE kind = $1 AND state = 0 AND run_at <= now() \
ORDER BY run_at LIMIT @LIMIT@";

/// Up to $3 owners with ready jobs of a kind whose id is above $2, in id order: a loose scan over
/// `jobs_ready_owner (kind, owner_id, run_at)`, one index probe per owner.
const CAPPED_OWNER_HOPS: &str = "\
WITH RECURSIVE hop(owner_id, n) AS ( \
    SELECT (SELECT owner_id FROM jobs WHERE kind = $1 AND state = 0 AND owner_id > $2 \
            ORDER BY owner_id LIMIT 1), 1 \
  UNION ALL \
    SELECT (SELECT j.owner_id FROM jobs j WHERE j.kind = $1 AND j.state = 0 AND j.owner_id > hop.owner_id \
            ORDER BY j.owner_id LIMIT 1), hop.n + 1 \
    FROM hop WHERE hop.owner_id IS NOT NULL AND hop.n < $3) \
SELECT owner_id FROM hop WHERE owner_id IS NOT NULL";

/// Locks the owners of $1 that no other capped claim is counting, keeping their order; an owner
/// held elsewhere is skipped, never waited for.
const CAPPED_LOCK_OWNERS: &str = "\
SELECT o FROM unnest($1::bigint[]) WITH ORDINALITY AS t(o, i) \
WHERE pg_try_advisory_xact_lock($2, ((o # (o >> 32)) & 2147483647)::int) ORDER BY i";

/// Running jobs of any kind per owner, read after the owners are locked, so the count includes
/// every claim that committed before.
const CAPPED_RUNNING: &str = "\
SELECT owner_id, count(*) FROM jobs WHERE state = 1 AND owner_id = ANY($1) GROUP BY owner_id";

/// Claims each owner's oldest $4[i] ready jobs ($3[i] the owner) and the unowned jobs $5, skipping
/// rows another transaction holds and rechecking that each is still ready.
const CAPPED_TAKE: &str = "\
UPDATE jobs SET state = 1, attempts = attempts + 1, lease_token = nextval('job_lease_seq'), \
    locked_until = now() + $2 * interval '1 microsecond' \
WHERE id IN ( \
    SELECT l.id FROM unnest($3::bigint[], $4::bigint[]) AS t(owner_id, take) \
    CROSS JOIN LATERAL ( \
        SELECT j.id FROM jobs j \
        WHERE j.kind = $1 AND j.state = 0 AND j.owner_id = t.owner_id AND j.run_at <= now() \
        ORDER BY j.run_at LIMIT t.take FOR UPDATE SKIP LOCKED) l \
    UNION ALL \
    SELECT s.id FROM (SELECT u.id FROM jobs u WHERE u.id = ANY($5) AND u.state = 0 \
                      FOR UPDATE SKIP LOCKED) s) \
  AND state = 0 \
RETURNING id, kind, payload::text AS payload, attempts, max_attempts, lease_token, owner_id";

/// Renews a lease that has not passed.
const HEARTBEAT_SQL: &str = "UPDATE jobs SET locked_until = now() + $3 * interval '1 microsecond' \
             WHERE id = $1 AND lease_token = $2 AND state = 1 AND locked_until > now()";

/// Marks a running job done, fenced by its lease token.
const COMPLETE_SQL: &str = "UPDATE jobs SET state = 2, finished_at = now(), locked_until = NULL \
             WHERE id = $1 AND lease_token = $2 AND state = 1";

/// Gives a running job back to ready without spending its attempt, fenced by its lease token.
const RELEASE_SQL: &str = "UPDATE jobs SET state = 0, attempts = GREATEST(attempts - 1, 0), \
             locked_until = NULL, run_at = now(), last_error = $3 \
             WHERE id = $1 AND lease_token = $2 AND state = 1";

/// Counts a failed on_dead; the third marks the job dead.
const DEAD_HOOK_SQL: &str = "UPDATE jobs SET dead_hook_failures = dead_hook_failures + 1, \
             state = CASE WHEN dead_hook_failures + 1 >= $3 THEN $4 ELSE state END, \
             finished_at = CASE WHEN dead_hook_failures + 1 >= $3 THEN now() ELSE finished_at END, \
             locked_until = CASE WHEN dead_hook_failures + 1 >= $3 THEN NULL ELSE locked_until END, \
             last_error = CASE WHEN dead_hook_failures + 1 >= $3 THEN $5 ELSE last_error END \
             WHERE id = $1 AND lease_token = $2 AND state = 1 RETURNING state";

/// Moves running jobs whose lease passed back to ready.
const REAP_SQL: &str =
    "UPDATE jobs SET state = 0, locked_until = NULL WHERE state = 1 AND locked_until < now()";

/// Ready jobs per kind, for the queue depth gauge.
const DEPTH_SQL: &str =
    "SELECT kind, count(*) FROM jobs WHERE state = 0 AND kind = ANY($1) GROUP BY kind";

/// Locks a running job for fail(), fenced by its lease token.
const FAIL_LOCK_SQL: &str = "SELECT attempts, max_attempts, timeouts FROM jobs \
         WHERE id = $1 AND lease_token = $2 AND state = 1 FOR UPDATE";

/// Readies a failed job again after its delay.
const FAIL_RETRY_SQL: &str = "UPDATE jobs SET state = $2, run_at = now() + $3 * interval '1 microsecond', \
             locked_until = NULL, last_error = $4, \
             timeouts = timeouts + CASE WHEN $5 THEN 1 ELSE 0 END WHERE id = $1";

/// Marks a failed job dead.
const FAIL_DEAD_SQL: &str = "UPDATE jobs SET state = $2, finished_at = now(), locked_until = NULL, last_error = $3 \
         WHERE id = $1";

#[derive(Clone)]
pub struct JobQueue {
    pool: PgPool,
    /// Built from the main pool's connection options on first use, inside the runtime.
    heartbeat_pool: Arc<OnceLock<PgPool>>,
    ids: Arc<sn_core::IdGen>,
    metrics: sn_core::Metrics,
    /// Every kind this queue has claimed or run, so a metric label can be a `&'static str`.
    kinds: Arc<Mutex<Vec<&'static str>>>,
    /// Per capped kind, the last owner the owner hops visited.
    cursors: Arc<Mutex<HashMap<&'static str, i64>>>,
    /// Woken when a job with an owner ends, which may free a place under a cap.
    freed: Arc<tokio::sync::Notify>,
}

impl JobQueue {
    pub fn new(
        pool: sqlx::PgPool,
        ids: std::sync::Arc<sn_core::IdGen>,
        metrics: sn_core::Metrics,
    ) -> JobQueue {
        JobQueue {
            pool,
            heartbeat_pool: Arc::default(),
            ids,
            metrics,
            kinds: Arc::default(),
            cursors: Arc::default(),
            freed: Arc::default(),
        }
    }

    /// Inserts the job on `conn`, inside whatever transaction the caller has open there, or
    /// reports a duplicate when a row with the same (kind, dedup_key) exists.
    pub async fn enqueue(
        &self,
        conn: &mut sqlx::PgConnection,
        job: NewJob,
    ) -> Result<EnqueueOutcome, sqlx::Error> {
        let id = self
            .ids
            .next_id()
            .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let payload =
            serde_json::to_string(&job.payload).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let inserted: Option<i64> = sqlx::query_scalar(
            "INSERT INTO jobs (id, kind, dedup_key, payload, owner_id, run_at, max_attempts) \
             VALUES ($1, $2, $3, $4::jsonb, $5, now() + $6 * interval '1 microsecond', $7) \
             ON CONFLICT (kind, dedup_key) DO NOTHING RETURNING id",
        )
        .bind(id.as_i64())
        .bind(job.kind)
        .bind(&job.dedup_key)
        .bind(payload)
        .bind(job.owner_id.map(sn_core::Id::as_i64))
        .bind(micros(job.delay))
        .bind(job.max_attempts)
        .fetch_optional(conn)
        .await?;
        Ok(match inserted {
            Some(id) => EnqueueOutcome::Inserted(sn_core::Id::from_i64(id)),
            None => EnqueueOutcome::Duplicate,
        })
    }

    /// Skips a job with an owner_id when that owner already has `per_owner` running jobs of any kind. Only media jobs set
    /// owner_id, so for them this is a cap on all of a user's running media jobs together.
    ///
    /// Each kind of `kinds` is claimed by statements on that kind alone, in the order given,
    /// until `max` jobs are claimed; the runner always passes one kind.
    ///
    /// With `per_owner` i64::MAX the claim ignores owners and reads only the jobs it takes. With
    /// a finite `per_owner` the cap is exact: a claim counts an owner's running jobs only while
    /// holding that owner's advisory lock, in a statement that starts after the lock is taken,
    /// so no two claims (of any kinds) fill the same places. Its cost is bounded by the batch:
    /// it reads the oldest `4 * max` (32 to 512) ready jobs, serves their owners first, and,
    /// when they do not fill the batch, visits at most 32 more owners in owner id order,
    /// continuing where the previous claim of the kind stopped and wrapping at the end. So an
    /// owner below its cap with a ready job is offered a place within ceil(D / 32) consecutive
    /// claims that reach the owner hops, D being the number of owners with ready jobs of the
    /// kind, however many jobs other owners have ahead of it.
    pub async fn claim(
        &self,
        kinds: &[&'static str],
        lease: std::time::Duration,
        max: i64,
        per_owner: i64,
    ) -> Result<Vec<ClaimedJob>, sqlx::Error> {
        self.register(kinds);
        let mut conn = self.pool.acquire().await?;
        let rows = if per_owner == i64::MAX {
            // Each statement claims on its own; no transaction is needed.
            self.claim_in(&mut conn, kinds, lease, max, per_owner)
                .await?
        } else {
            let mut tx = conn.begin().await?;
            // The owner locks are held until the transaction ends, so it ends explicitly on
            // every path. The count must see claims committed after the transaction began.
            let claimed = async {
                sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
                    .execute(&mut *tx)
                    .await?;
                self.claim_in(&mut tx, kinds, lease, max, per_owner).await
            }
            .await;
            match claimed {
                Ok(rows) => {
                    tx.commit().await?;
                    rows
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e);
                }
            }
        };
        let jobs = rows
            .into_iter()
            .map(ClaimRow::into_job)
            .collect::<Result<Vec<_>, _>>()?;
        for job in &jobs {
            self.count("sn_jobs_claimed_total", self.label(&job.kind));
        }
        Ok(jobs)
    }

    /// The claim's statements on `conn`; a capped claim needs a READ COMMITTED transaction the
    /// caller ends.
    pub(crate) async fn claim_in(
        &self,
        conn: &mut PgConnection,
        kinds: &[&'static str],
        lease: Duration,
        max: i64,
        per_owner: i64,
    ) -> Result<Vec<ClaimRow>, sqlx::Error> {
        let mut rows: Vec<ClaimRow> = Vec::new();
        for &kind in kinds {
            let left = max.max(0).saturating_sub(len_i64(rows.len()));
            if left == 0 {
                break;
            }
            let got = if per_owner == i64::MAX {
                sqlx::query_as(sqlx::AssertSqlSafe(with_limit(CLAIM_UNCAPPED, left)))
                    .bind(kind)
                    .bind(micros(lease))
                    .fetch_all(&mut *conn)
                    .await?
            } else {
                self.claim_capped(conn, kind, lease, left, per_owner)
                    .await?
            };
            rows.extend(got);
        }
        Ok(rows)
    }

    /// One capped kind: owners of the window first, then owner hops; each owner gets at most
    /// `per_owner` minus its running jobs, counted under its lock.
    async fn claim_capped(
        &self,
        conn: &mut PgConnection,
        kind: &'static str,
        lease: Duration,
        max: i64,
        per_owner: i64,
    ) -> Result<Vec<ClaimRow>, sqlx::Error> {
        let window_len = max
            .saturating_mul(WINDOW_PER_PLACE)
            .clamp(WINDOW_MIN, WINDOW_MAX);
        let window: Vec<(i64, Option<i64>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(with_limit(CAPPED_WINDOW, window_len)))
                .bind(kind)
                .fetch_all(&mut *conn)
                .await?;
        let mut unowned = Vec::new();
        let mut owners: Vec<i64> = Vec::new();
        for (id, owner) in window {
            match owner {
                None if len_i64(unowned.len()) < max => unowned.push(id),
                None => {}
                Some(o) if !owners.contains(&o) => owners.push(o),
                Some(_) => {}
            }
        }
        let mut plan = Places {
            left: max - len_i64(unowned.len()),
            owners: Vec::new(),
            takes: Vec::new(),
        };
        self.allot(conn, &owners, per_owner, &mut plan).await?;
        if plan.left > 0 {
            let mut more = self.owner_hops(conn, kind).await?;
            more.retain(|o| !owners.contains(o));
            self.allot(conn, &more, per_owner, &mut plan).await?;
        }
        if plan.owners.is_empty() && unowned.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as(CAPPED_TAKE)
            .bind(kind)
            .bind(micros(lease))
            .bind(&plan.owners)
            .bind(&plan.takes)
            .bind(&unowned)
            .fetch_all(&mut *conn)
            .await
    }

    /// Locks candidate owners a batch at a time, counts their running jobs, and gives each its
    /// free places until the batch is full.
    async fn allot(
        &self,
        conn: &mut PgConnection,
        candidates: &[i64],
        per_owner: i64,
        plan: &mut Places,
    ) -> Result<(), sqlx::Error> {
        let mut rest = candidates;
        while plan.left > 0 && !rest.is_empty() {
            // Each owner takes at least one place if it takes any, so `left` owners can fill
            // the batch; locking more would only turn other claims away from them.
            let n = usize::try_from(plan.left)
                .unwrap_or(usize::MAX)
                .min(rest.len());
            let (chunk, tail) = rest.split_at(n);
            rest = tail;
            let locked: Vec<i64> = sqlx::query_scalar(CAPPED_LOCK_OWNERS)
                .bind(chunk)
                .bind(OWNER_LOCK_CLASS)
                .fetch_all(&mut *conn)
                .await?;
            if locked.is_empty() {
                continue;
            }
            let running: Vec<(i64, i64)> = sqlx::query_as(CAPPED_RUNNING)
                .bind(&locked)
                .fetch_all(&mut *conn)
                .await?;
            for owner in locked {
                let busy = running
                    .iter()
                    .find(|(o, _)| *o == owner)
                    .map_or(0, |(_, c)| *c);
                let take = per_owner.saturating_sub(busy).min(plan.left);
                if take > 0 {
                    plan.owners.push(owner);
                    plan.takes.push(take);
                    plan.left -= take;
                }
            }
        }
        Ok(())
    }

    /// Up to OWNER_HOPS owners with ready jobs of `kind`, continuing after the last owner the
    /// previous call visited and wrapping to the lowest id at the end.
    async fn owner_hops(
        &self,
        conn: &mut PgConnection,
        kind: &'static str,
    ) -> Result<Vec<i64>, sqlx::Error> {
        let start = self.cursor(kind);
        let mut found: Vec<i64> = sqlx::query_scalar(CAPPED_OWNER_HOPS)
            .bind(kind)
            .bind(start)
            .bind(OWNER_HOPS)
            .fetch_all(&mut *conn)
            .await?;
        if len_i64(found.len()) < OWNER_HOPS && start != i64::MIN {
            let wrapped: Vec<i64> = sqlx::query_scalar(CAPPED_OWNER_HOPS)
                .bind(kind)
                .bind(i64::MIN)
                .bind(OWNER_HOPS - len_i64(found.len()))
                .fetch_all(&mut *conn)
                .await?;
            found.extend(
                wrapped
                    .into_iter()
                    .filter(|o| *o <= start && !found.contains(o))
                    .collect::<Vec<_>>(),
            );
        }
        let next = found.last().copied().unwrap_or(i64::MIN);
        self.cursors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind, next);
        Ok(found)
    }

    fn cursor(&self, kind: &str) -> i64 {
        self.cursors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(kind)
            .copied()
            .unwrap_or(i64::MIN)
    }

    /// Wakes claim loops waiting for a place under a cap.
    pub(crate) fn place_freed(&self) {
        self.freed.notify_waiters();
    }

    /// Resolves when a job with an owner ends after this call.
    pub(crate) async fn wait_place_freed(&self) {
        self.freed.notified().await;
    }

    /// Renews the lease to now() + `lease` on the database clock. A lease that has already
    /// passed is lost even before it is reaped, so a runner that fell behind its heartbeats, or
    /// a database clock that stepped forward, cannot keep a job another runner may be given.
    /// Heartbeats use a small pool of their own.
    pub async fn heartbeat(
        &self,
        job: &ClaimedJob,
        lease: std::time::Duration,
    ) -> Result<LeaseStatus, sqlx::Error> {
        let pool = self.heartbeat_pool.get_or_init(|| {
            PgPoolOptions::new()
                .max_connections(HEARTBEAT_POOL_SIZE)
                .connect_lazy_with((*self.pool.connect_options()).clone())
        });
        let done = sqlx::query(HEARTBEAT_SQL)
            .bind(job.id.as_i64())
            .bind(job.lease_token)
            .bind(micros(lease))
            .execute(pool)
            .await?;
        Ok(self.status(done.rows_affected(), &job.kind))
    }

    pub async fn complete(&self, job: &ClaimedJob) -> Result<LeaseStatus, sqlx::Error> {
        let done = sqlx::query(COMPLETE_SQL)
            .bind(job.id.as_i64())
            .bind(job.lease_token)
            .execute(&self.pool)
            .await?;
        let status = self.status(done.rows_affected(), &job.kind);
        if status == LeaseStatus::Held {
            self.count("sn_jobs_completed_total", self.label(&job.kind));
        }
        Ok(status)
    }

    /// Gives a running job back to ready at once with its attempt not spent, recording `reason`:
    /// for an attempt stopped from outside (a shutdown), not one that failed. Fenced by the lease
    /// token, so after a lost lease it changes nothing.
    pub async fn release(
        &self,
        job: &ClaimedJob,
        reason: &str,
    ) -> Result<LeaseStatus, sqlx::Error> {
        let done = sqlx::query(RELEASE_SQL)
            .bind(job.id.as_i64())
            .bind(job.lease_token)
            .bind(reason)
            .execute(&self.pool)
            .await?;
        let status = self.status(done.rows_affected(), &job.kind);
        if status == LeaseStatus::Held {
            self.count("sn_jobs_released_total", self.label(&job.kind));
            if job.owner_id.is_some() {
                self.place_freed();
            }
        }
        Ok(status)
    }

    /// Marks the job ready again or dead; when it becomes dead, runs handler.on_dead in the same transaction.
    ///
    /// When on_dead fails or panics, nothing of the failure is kept except a count of hook
    /// failures, and the error is returned; the job stays running until its lease passes. The
    /// third such failure marks the job dead without on_dead, logged at error level.
    pub async fn fail(
        &self,
        job: &ClaimedJob,
        err: &JobError,
        handler: &dyn JobHandler,
    ) -> Result<LeaseStatus, sqlx::Error> {
        let kind = handler.kind();
        self.register(&[kind]);
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        // The row stays locked until the transaction ends, so it is ended explicitly on every
        // path: dropping a transaction only queues its rollback.
        match fail_in(&mut tx, job, err, handler).await {
            Ok(Failed::Lost) => {
                tx.rollback().await?;
                self.count("sn_jobs_lease_lost_total", kind);
                Ok(LeaseStatus::Lost)
            }
            Ok(outcome) => {
                tx.commit().await?;
                self.count("sn_jobs_failed_total", kind);
                match outcome {
                    Failed::Dead => self.count("sn_jobs_dead_total", kind),
                    _ => self.count("sn_jobs_retried_total", kind),
                }
                Ok(LeaseStatus::Held)
            }
            Err(FailError::Db(e)) => {
                // The first error is the one worth reporting.
                let _ = tx.rollback().await;
                Err(e)
            }
            Err(FailError::Hook(e)) => {
                let _ = tx.rollback().await;
                drop(conn);
                self.dead_hook_failed(job, kind, err, e).await
            }
        }
    }

    /// Counts a failed on_dead; at the DEAD_HOOK_TRIES-th the job is marked dead without it.
    async fn dead_hook_failed(
        &self,
        job: &ClaimedJob,
        kind: &'static str,
        err: &JobError,
        hook_error: sqlx::Error,
    ) -> Result<LeaseStatus, sqlx::Error> {
        self.count("sn_jobs_dead_hook_failures_total", kind);
        let last_error = format!(
            "dead hook failed {DEAD_HOOK_TRIES} times: {hook_error}; job error: {}",
            err.message()
        );
        let state: Option<i16> = sqlx::query_scalar(DEAD_HOOK_SQL)
            .bind(job.id.as_i64())
            .bind(job.lease_token)
            .bind(DEAD_HOOK_TRIES)
            .bind(DEAD)
            .bind(&last_error)
            .fetch_optional(&self.pool)
            .await?;
        match state {
            None => {
                self.count("sn_jobs_lease_lost_total", kind);
                Ok(LeaseStatus::Lost)
            }
            Some(DEAD) => {
                tracing::error!(kind, id = %job.id, error = %hook_error,
                    "on_dead failed {DEAD_HOOK_TRIES} times; the job is dead without it");
                self.count("sn_jobs_failed_total", kind);
                self.count("sn_jobs_dead_total", kind);
                Ok(LeaseStatus::Held)
            }
            Some(_) => {
                tracing::warn!(kind, id = %job.id, error = %hook_error, "on_dead failed");
                Err(hook_error)
            }
        }
    }

    /// Moves running jobs whose lease has passed back to ready. Their outcome is unknown, so
    /// the next attempt must be safe to repeat; the runner fails a job claimed past its
    /// max_attempts without running it.
    pub async fn reap_expired(&self) -> Result<u64, sqlx::Error> {
        let done = sqlx::query(REAP_SQL).execute(&self.pool).await?;
        Ok(done.rows_affected())
    }

    /// Deletes done and dead jobs that finished more than `older_than` ago, which frees their
    /// dedup keys. It deletes PURGE_BATCH rows per statement, oldest first, until a statement
    /// deletes fewer, so no single statement holds a large set of row locks.
    pub async fn purge_finished(
        &self,
        older_than: std::time::Duration,
    ) -> Result<u64, sqlx::Error> {
        let purge = with_limit(PURGE_SQL, PURGE_BATCH);
        let mut total = 0;
        loop {
            let done = sqlx::query(sqlx::AssertSqlSafe(purge.clone()))
                .bind(micros(older_than))
                .execute(&self.pool)
                .await?;
            total += done.rows_affected();
            if done.rows_affected() < PURGE_BATCH.unsigned_abs() {
                return Ok(total);
            }
        }
    }

    /// Sets `sn_jobs_queue_depth{kind}` to the number of ready jobs of each kind.
    pub(crate) async fn record_depth(&self, kinds: &[&'static str]) -> Result<(), sqlx::Error> {
        let depths: Vec<(String, i64)> = sqlx::query_as(DEPTH_SQL)
            .bind(kinds)
            .fetch_all(&self.pool)
            .await?;
        for &kind in kinds {
            let depth = depths
                .iter()
                .find(|(k, _)| k == kind)
                .map_or(0, |(_, n)| *n);
            self.metrics
                .gauge("sn_jobs_queue_depth", &[("kind", kind)])
                .set(depth);
        }
        Ok(())
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Remembers `kinds` as metric labels.
    pub(crate) fn register(&self, kinds: &[&'static str]) {
        let mut known = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        for &kind in kinds {
            if !known.contains(&kind) {
                known.push(kind);
            }
        }
    }

    /// The registered label for `kind`; a kind this queue never claimed shows as "unknown".
    fn label(&self, kind: &str) -> &'static str {
        let known = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        known
            .iter()
            .find(|k| **k == kind)
            .copied()
            .unwrap_or("unknown")
    }

    fn count(&self, name: &'static str, kind: &'static str) {
        self.metrics.counter(name, &[("kind", kind)]).inc();
    }

    /// Adds `n` to the counter `name{kind}`.
    pub(crate) fn count_n(&self, name: &'static str, kind: &'static str, n: u64) {
        self.metrics.counter(name, &[("kind", kind)]).add(n);
    }

    fn status(&self, rows: u64, kind: &str) -> LeaseStatus {
        if rows == 1 {
            LeaseStatus::Held
        } else {
            self.count("sn_jobs_lease_lost_total", self.label(kind));
            LeaseStatus::Lost
        }
    }
}

/// The places a capped claim gives out: owners in order, how many each takes, how many are left.
struct Places {
    left: i64,
    owners: Vec<i64>,
    takes: Vec<i64>,
}

/// A length as i64; lengths here are far below i64::MAX.
fn len_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

enum Failed {
    Lost,
    Retried,
    Dead,
}

enum FailError {
    /// The queue's own statements failed.
    Db(sqlx::Error),
    /// on_dead returned an error or panicked.
    Hook(sqlx::Error),
}

impl From<sqlx::Error> for FailError {
    fn from(e: sqlx::Error) -> FailError {
        FailError::Db(e)
    }
}

/// The body of `fail`, inside its transaction.
async fn fail_in(
    tx: &mut PgConnection,
    job: &ClaimedJob,
    err: &JobError,
    handler: &dyn JobHandler,
) -> Result<Failed, FailError> {
    let held: Option<(i32, i32, i32)> = sqlx::query_as(FAIL_LOCK_SQL)
        .bind(job.id.as_i64())
        .bind(job.lease_token)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((attempts, max_attempts, timeouts)) = held else {
        return Ok(Failed::Lost);
    };
    let message = err.message();
    let retry_in = match err {
        JobError::Retryable(_) if attempts < max_attempts => Some(jittered(backoff(attempts))),
        JobError::RetryOnce(_) if timeouts == 0 => Some(Duration::ZERO),
        _ => None,
    }
    .map(|delay| delay.max(handler.min_retry_delay()));
    if let Some(delay) = retry_in {
        sqlx::query(FAIL_RETRY_SQL)
            .bind(job.id.as_i64())
            .bind(READY)
            .bind(micros(delay))
            .bind(message)
            .bind(matches!(err, JobError::RetryOnce(_)))
            .execute(&mut *tx)
            .await?;
        return Ok(Failed::Retried);
    }
    sqlx::query(FAIL_DEAD_SQL)
        .bind(job.id.as_i64())
        .bind(DEAD)
        .bind(message)
        .execute(&mut *tx)
        .await?;
    tracing::warn!(kind = %job.kind, id = %job.id, "job is dead");
    // on_dead is called inside the guarded future, so a panic before its first await is caught
    // too, and counts as a failure of the hook.
    let hook = AssertUnwindSafe(async { handler.on_dead(&mut *tx, job, message).await })
        .catch_unwind()
        .await;
    match hook {
        Ok(Ok(())) => Ok(Failed::Dead),
        Ok(Err(e)) => Err(FailError::Hook(e)),
        Err(_) => Err(FailError::Hook(sqlx::Error::InvalidArgument(
            "on_dead panicked".to_owned(),
        ))),
    }
}

/// The largest LIMIT a statement is built with.
const MAX_LIMIT: i64 = 10_000;

/// `sql` with its `@LIMIT@` marker replaced by `limit`, clamped to 0 to MAX_LIMIT. The LIMIT is a
/// literal, not a parameter, so even a generic plan (plan_cache_mode = force_generic_plan, as a
/// pooler or a server setting may force) knows the statement reads few rows and keeps the ordered
/// index scan; a parameter there made it plan a hash join over a sequential scan of the table.
/// The text comes only from an integer, never from input. Each distinct limit is one more
/// prepared statement; the runner uses at most its handlers' concurrencies, the window size and
/// the purge batch.
fn with_limit(sql: &str, limit: i64) -> String {
    sql.replace("@LIMIT@", &limit.clamp(0, MAX_LIMIT).to_string())
}

/// 10 s * 2^(attempts - 1), capped at one hour.
fn backoff(attempts: i32) -> Duration {
    let doublings = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(16);
    BACKOFF_BASE.saturating_mul(1 << doublings).min(BACKOFF_CAP)
}

/// A delay drawn uniformly from [b / 2, b], so retries after an outage spread out. Without a
/// random source the delay is b.
fn jittered(b: Duration) -> Duration {
    let half = micros(b) / 2;
    let Ok(r) = getrandom::u64() else {
        return b;
    };
    // half is non negative and below i64::MAX, so half + 1 is a positive modulus.
    let extra = r % (half.unsigned_abs() + 1);
    Duration::from_micros(half.unsigned_abs() + extra)
}

/// A duration in whole microseconds, saturating, for `$n * interval '1 microsecond'`.
fn micros(d: Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}

#[derive(sqlx::FromRow)]
struct ClaimRow {
    id: i64,
    kind: String,
    payload: String,
    attempts: i32,
    max_attempts: i32,
    lease_token: i64,
    owner_id: Option<i64>,
}

impl ClaimRow {
    fn into_job(self) -> Result<ClaimedJob, sqlx::Error> {
        let payload =
            serde_json::from_str(&self.payload).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
        Ok(ClaimedJob {
            id: sn_core::Id::from_i64(self.id),
            kind: self.kind,
            payload,
            attempt: self.attempts,
            max_attempts: self.max_attempts,
            lease_token: self.lease_token,
            owner_id: self.owner_id.map(sn_core::Id::from_i64),
        })
    }
}

pub trait JobHandler: Send + Sync + 'static {
    fn kind(&self) -> &'static str;
    fn lease(&self) -> std::time::Duration;
    fn concurrency(&self) -> usize;
    fn per_owner(&self) -> i64; // i64::MAX when the kind has no owner cap
    /// The least time a failed job of this kind waits before it runs again, whatever the
    /// backoff says, so other owners' waiting jobs go first. None by default.
    fn min_retry_delay(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>>;
    /// Called by the runner at shutdown for a job it dropped past the drain limit, after it has
    /// released the job's lease, so the handler removes what the attempt left behind (media
    /// removes the job's work folder). Bounded by `SHUTDOWN_RELEASE_LIMIT` with the release.
    /// Nothing by default.
    fn stopped<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, ()> {
        let _ = job;
        Box::pin(async {})
    }
    /// Runs inside the transaction that marks the job dead. Media marks its asset failed and enqueues media.settled here.
    fn on_dead<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>>;
}

pub struct Periodic {
    pub kind: &'static str,
    pub every: std::time::Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_one_hour() {
        let secs: Vec<u64> = (1..=11).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(
            secs,
            [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600]
        );
        assert_eq!(backoff(i32::MAX).as_secs(), 3600);
        assert_eq!(backoff(0).as_secs(), 10);
        assert_eq!(backoff(i32::MIN).as_secs(), 10);
    }

    /// Every index the plan node or its children scan.
    fn indexes(plan: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(name) = plan.get("Index Name").and_then(|v| v.as_str()) {
            out.push(name.to_owned());
        }
        for child in plan
            .get("Plans")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            indexes(child, out);
        }
    }

    /// With 100,000 ready jobs of another kind, a claim of kind X goes straight to X's jobs
    /// and touches a bounded number of pages.
    #[tokio::test]
    async fn claim_reads_only_its_kind() {
        let db = sn_db::db_or_skip!();
        sqlx::query(
            "INSERT INTO jobs (id, kind, dedup_key, payload, run_at)              SELECT g, 'test.y', g::text, '{}'::jsonb, now() - interval '1 hour' + g * interval '1 millisecond'              FROM generate_series(1, 100000) g              UNION ALL SELECT 200000 + g, 'test.x', g::text, '{}'::jsonb, now() FROM generate_series(1, 5) g",
        )
        .execute(&db.owner)
        .await
        .unwrap();
        // No ANALYZE: right after a bulk insert the planner has no statistics for the new rows,
        // the state in which an index without kind invites a walk over the other kind.

        let mut conn = db.app.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        let explain = format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
            with_limit(CLAIM_UNCAPPED, 16)
        );
        let plan: serde_json::Value = {
            let row = sqlx::query(sqlx::AssertSqlSafe(explain))
                .bind("test.x")
                .bind(micros(Duration::from_secs(60)))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            // EXPLAIN returns type json, whose wire form is its text.
            let text: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
            serde_json::from_str(&text).unwrap()
        };
        tx.rollback().await.unwrap();
        let top = &plan[0]["Plan"];
        let mut used = Vec::new();
        indexes(top, &mut used);
        let pages = top["Shared Hit Blocks"].as_i64().unwrap()
            + top["Shared Read Blocks"].as_i64().unwrap();
        // The plan may reach X's rows through jobs_ready or through the unique (kind, dedup_key)
        // index; either is bounded, which the page count checks.
        assert!(!used.is_empty(), "no index used: {plan}");
        // Four claimed rows and their index pages need a few dozen pages; walking the other
        // kind's 100,000 rows would need thousands.
        assert!(pages < 200, "{pages} pages; plan {plan}");
    }

    /// Pages of the jobs table and its indexes this transaction has read so far.
    async fn pages_read(tx: &mut PgConnection) -> i64 {
        sqlx::query_scalar(
            "SELECT sum(pg_stat_get_xact_blocks_fetched(c.oid))::bigint FROM pg_class c              WHERE c.oid = 'jobs'::regclass                 OR c.oid IN (SELECT indexrelid FROM pg_index WHERE indrelid = 'jobs'::regclass)",
        )
        .fetch_one(tx)
        .await
        .unwrap()
    }

    /// Inserts `n` ready jobs of `kind`, job g (1 to n) owned by `owner` (an SQL expression of g,
    /// or NULL), older g first, with ids from `base`.
    async fn fill(pool: &PgPool, kind: &str, owner: &'static str, n: i64, base: i64) {
        let sql = format!(
            "INSERT INTO jobs (id, kind, dedup_key, payload, owner_id, run_at)              SELECT $3 + g, $1, ($3 + g)::text, '{{}}'::jsonb, {owner},                     now() - interval '1 day' + g * interval '1 millisecond'              FROM generate_series(1, $2) g"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(n)
            .bind(base)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Claims in a transaction of its own and returns the jobs claimed and the pages read.
    async fn measured_claim(
        q: &JobQueue,
        pool: &PgPool,
        kind: &'static str,
        max: i64,
        per_owner: i64,
        generic: bool,
    ) -> (Vec<ClaimRow>, i64) {
        let mut conn = pool.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        if generic {
            // As a pooler or a server setting might force it: every prepared statement then
            // runs on its generic plan, planned without the parameter values.
            sqlx::query("SET LOCAL plan_cache_mode = force_generic_plan")
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let before = pages_read(&mut tx).await;
        let rows = q
            .claim_in(&mut tx, &[kind], Duration::from_secs(60), max, per_owner)
            .await
            .unwrap();
        let pages = pages_read(&mut tx).await - before;
        tx.rollback().await.unwrap();
        (rows, pages)
    }

    fn test_queue(pool: &PgPool) -> JobQueue {
        JobQueue::new(
            pool.clone(),
            Arc::new(sn_core::IdGen::new(5).unwrap()),
            sn_core::Metrics::new(),
        )
    }

    /// Node types anywhere in a plan.
    fn node_types(plan: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(t) = plan.get("Node Type").and_then(|v| v.as_str()) {
            out.push(t.to_owned());
        }
        for child in plan
            .get("Plans")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            node_types(child, out);
        }
    }

    /// Pages read by a claim of 16 at 2,000 and at 100,000 ready jobs of the same shape. Pages
    /// include the index entries the claimed rows' updates write (six indexes), so the test
    /// compares the two sizes: a claim whose cost follows the batch reads about the same at both.
    async fn small_and_big(
        db: &sn_db::testing::TestDb,
        kind_small: &'static str,
        kind_big: &'static str,
        owner: &'static str,
        per_owner: i64,
        generic: bool,
    ) -> (i64, i64) {
        let q = test_queue(&db.app);
        let (rows, small) = measured_claim(&q, &db.app, kind_small, 16, per_owner, generic).await;
        assert_eq!(rows.len(), 16, "{kind_small} {owner}");
        let (rows, big) = measured_claim(&q, &db.app, kind_big, 16, per_owner, generic).await;
        assert_eq!(rows.len(), 16, "{kind_big} {owner}");
        let mode = if generic {
            "generic plans"
        } else {
            "default plans"
        };
        eprintln!("claim of 16, owners {owner}, {mode}: {small} pages at 2,000, {big} at 100,000");
        (small, big)
    }

    /// An uncapped claim reads the claimed kind's jobs in run_at order from `jobs_ready` and
    /// stops at its limit: no sort, and the same cost at 100,000 ready jobs as at 2,000.
    #[tokio::test]
    async fn uncapped_claim_cost_is_bounded() {
        let db = sn_db::db_or_skip!();
        fill(&db.owner, "test.us", "NULL", 2_000, 0).await;
        fill(&db.owner, "test.ub", "NULL", 100_000, 10_000).await;
        sqlx::query("ANALYZE jobs")
            .execute(&db.owner)
            .await
            .unwrap();
        for generic in [false, true] {
            let (small, big) =
                small_and_big(&db, "test.us", "test.ub", "none", i64::MAX, generic).await;
            assert!(
                big <= small * 3 / 2 + 40,
                "generic {generic}: {small} pages at 2,000, {big} at 100,000"
            );
        }

        let mut conn = db.app.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        let explain = format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
            with_limit(CLAIM_UNCAPPED, 16)
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(explain))
            .bind("test.ub")
            .bind(micros(Duration::from_secs(60)))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let text: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
        tx.rollback().await.unwrap();
        let plan: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut nodes = Vec::new();
        node_types(&plan[0]["Plan"], &mut nodes);
        assert!(!nodes.iter().any(|n| n.contains("Sort")), "{nodes:?}");
    }

    /// The same for capped claims, in three shapes: owners evenly over 1,000, evenly over 10,
    /// and one owner holding the head of the queue with 1,000 jobs of 100 owners behind it.
    #[tokio::test]
    async fn capped_claim_cost_is_bounded() {
        let db = sn_db::db_or_skip!();
        let shapes: [(&'static str, &'static str, &'static str, i64); 3] = [
            ("test.as", "test.ab", "1000000 + g % 1000", 0),
            ("test.bs", "test.bb", "2000000 + g % 10", 1_000_000),
            (
                "test.cs",
                "test.cb",
                "CASE WHEN g <= $2 - 1000 THEN 3000000 ELSE 3000001 + g % 100 END",
                2_000_000,
            ),
        ];
        for (small, big, owner, base) in shapes {
            fill(&db.owner, small, owner, 2_000, base).await;
            fill(&db.owner, big, owner, 100_000, base + 100_000).await;
        }
        sqlx::query("ANALYZE jobs")
            .execute(&db.owner)
            .await
            .unwrap();
        for (small_kind, big_kind, owner, _) in shapes {
            for generic in [false, true] {
                let (small, big) =
                    small_and_big(&db, small_kind, big_kind, owner, 2, generic).await;
                assert!(
                    big <= small * 3 / 2 + 40,
                    "{owner}, generic {generic}: {small} pages at 2,000, {big} at 100,000"
                );
            }
        }
    }

    /// Prints EXPLAIN (ANALYZE, BUFFERS) of every claim statement over JOBS_EXPLAIN_ROWS ready
    /// jobs (default 300,000) uncapped, and of the hostile owner shape capped. Run by hand:
    /// `cargo test -p sn-jobs --lib -- explain_claims --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "prints plans for the report; run by hand"]
    async fn explain_claims() {
        let db = sn_db::db_or_skip!();
        let n: i64 = std::env::var("JOBS_EXPLAIN_ROWS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300_000);
        let mut from = 0;
        while from < n {
            let step = (n - from).min(10_000);
            fill(&db.owner, "test.u", "NULL", step, from).await;
            fill(&db.owner, "test.c", "3000000", step, 2_000_000_000 + from).await;
            from += step;
        }
        // The last 1,000 capped jobs belong to 100 owners behind the flooding owner.
        sqlx::query(
            "UPDATE jobs SET owner_id = 3000001 + id % 100 WHERE kind = 'test.c' AND id > $1",
        )
        .bind(2_000_000_000 + n - 1000)
        .execute(&db.owner)
        .await
        .unwrap();
        sqlx::query("ANALYZE jobs")
            .execute(&db.owner)
            .await
            .unwrap();
        let lease = micros(Duration::from_secs(60));
        let owners: Vec<i64> = (3_000_001..3_000_017).collect();
        let takes: Vec<i64> = vec![1; owners.len()];
        let none: Vec<i64> = Vec::new();
        let mut conn = db.app.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        for (name, sql) in [
            ("uncapped claim", with_limit(CLAIM_UNCAPPED, 16)),
            ("capped window", with_limit(CAPPED_WINDOW, 64)),
            ("capped owner hops", CAPPED_OWNER_HOPS.to_owned()),
            ("capped running count", CAPPED_RUNNING.to_owned()),
            ("capped take", CAPPED_TAKE.to_owned()),
        ] {
            let explain = format!("EXPLAIN (ANALYZE, BUFFERS) {sql}");
            let q = sqlx::query(sqlx::AssertSqlSafe(explain));
            let q = match name {
                "uncapped claim" => q.bind("test.u").bind(lease),
                "capped window" => q.bind("test.c"),
                "capped owner hops" => q.bind("test.c").bind(3_000_000_i64).bind(OWNER_HOPS),
                "capped running count" => q.bind(&owners),
                _ => q
                    .bind("test.c")
                    .bind(lease)
                    .bind(&owners)
                    .bind(&takes)
                    .bind(&none),
            };
            let rows = q.fetch_all(&mut *tx).await.unwrap();
            println!("== {name}, {n} ready jobs of the kind");
            for row in rows {
                let line: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
                println!("{line}");
            }
        }
        tx.rollback().await.unwrap();
    }

    /// With every prepared statement on its generic plan (plan_cache_mode =
    /// force_generic_plan), no statement of the claim or the runner's hot path scans the table
    /// or sorts: 100,000 ready jobs of one kind, 100,000 finished ones and 100 running ones.
    /// The queue depth count, run every 30 s, is reported, not asserted.
    #[tokio::test]
    async fn hot_statements_keep_index_plans_when_generic() {
        let db = sn_db::db_or_skip!();
        fill(&db.owner, "test.g", "NULL", 100_000, 0).await;
        fill(&db.owner, "test.g", "4000000 + g % 1000", 100_000, 200_000).await;
        sqlx::query("UPDATE jobs SET state = 2, finished_at = now() - interval '8 days' WHERE id > 200000 AND id <= 300000 - 100")
            .execute(&db.owner)
            .await
            .unwrap();
        sqlx::query("UPDATE jobs SET state = 1, locked_until = now() + interval '1 hour' WHERE id > 300000 - 100")
            .execute(&db.owner)
            .await
            .unwrap();
        sqlx::query("ANALYZE jobs")
            .execute(&db.owner)
            .await
            .unwrap();
        let statements: [(&str, String); 14] = [
            ("uncapped claim", with_limit(CLAIM_UNCAPPED, 16)),
            ("capped window", with_limit(CAPPED_WINDOW, 64)),
            ("capped owner hops", CAPPED_OWNER_HOPS.to_owned()),
            ("capped running count", CAPPED_RUNNING.to_owned()),
            ("capped take", CAPPED_TAKE.to_owned()),
            ("heartbeat", HEARTBEAT_SQL.to_owned()),
            ("complete", COMPLETE_SQL.to_owned()),
            ("fail lock", FAIL_LOCK_SQL.to_owned()),
            ("fail retry", FAIL_RETRY_SQL.to_owned()),
            ("fail dead", FAIL_DEAD_SQL.to_owned()),
            ("dead hook", DEAD_HOOK_SQL.to_owned()),
            ("reap", REAP_SQL.to_owned()),
            ("purge batch", with_limit(PURGE_SQL, PURGE_BATCH)),
            ("queue depth", DEPTH_SQL.to_owned()),
        ];
        let mut conn = db.app.acquire().await.unwrap();
        let mut bad = Vec::new();
        for (name, sql) in statements {
            // The simple protocol: EXPLAIN (GENERIC_PLAN) plans the $n placeholders unbound.
            let explain = format!("EXPLAIN (GENERIC_PLAN, FORMAT JSON) {sql}");
            let row = sqlx::raw_sql(sqlx::AssertSqlSafe(explain))
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            let text: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
            let plan: serde_json::Value = serde_json::from_str(&text).unwrap();
            let mut nodes = Vec::new();
            node_types(&plan[0]["Plan"], &mut nodes);
            // The purge batch sorts its at most PURGE_BATCH ids to lock them in ascending id
            // order, the order a user's purge takes them in; no statement may read the table.
            let sorts_allowed = name == "purge batch";
            let scans_or_sorts = nodes
                .iter()
                .any(|n| n == "Seq Scan" || (n.contains("Sort") && !sorts_allowed));
            eprintln!("generic plan, {name}: {nodes:?}");
            if scans_or_sorts && name != "queue depth" {
                bad.push(format!("{name}: {nodes:?}"));
            }
        }
        assert!(bad.is_empty(), "generic plans that scan or sort: {bad:#?}");
    }

    #[test]
    fn with_limit_writes_a_clamped_integer() {
        assert_eq!(with_limit("LIMIT @LIMIT@", 16), "LIMIT 16");
        assert_eq!(with_limit("LIMIT @LIMIT@", -5), "LIMIT 0");
        assert_eq!(with_limit("LIMIT @LIMIT@", i64::MAX), "LIMIT 10000");
        for sql in [CLAIM_UNCAPPED, CAPPED_WINDOW, PURGE_SQL] {
            assert!(!with_limit(sql, 1).contains('@'), "{sql}");
        }
    }

    #[test]
    fn jitter_stays_in_upper_half() {
        for b in [Duration::ZERO, Duration::from_secs(10), BACKOFF_CAP] {
            for _ in 0..200 {
                let d = jittered(b);
                assert!(d >= b / 2 && d <= b, "{d:?} for {b:?}");
            }
        }
    }
}
