//! The runner: one claim loop per handler, a task per running job with a heartbeat task beside
//! it, the periodic enqueuers, and the maintenance that reaps passed leases, purges finished
//! jobs and records queue depth.
//!
//! Every task is held in a `JoinSet`, so dropping or aborting the runner's task cancels every
//! job it runs; those jobs keep their leases until they pass and are then reaped. A shutdown past
//! the drain limit releases the lease of each job it drops once that job's cleanup has finished
//! (`abandon_after`).

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::{ClaimedJob, JobError, JobHandler, JobQueue, LeaseStatus, NewJob, Periodic};

/// How long a claim loop waits before asking again when its last claim found nothing to do.
const IDLE_POLL: Duration = Duration::from_millis(200);
/// After a database error a claim loop waits this long, doubling up to `ERROR_BACKOFF_MAX`
/// (DESIGN 4.15).
const ERROR_BACKOFF_MIN: Duration = Duration::from_secs(1);
const ERROR_BACKOFF_MAX: Duration = Duration::from_secs(30);
const REAP_EVERY: Duration = Duration::from_secs(30);
const PURGE_EVERY: Duration = Duration::from_secs(24 * 3600);
const PURGE_OLDER_THAN: Duration = Duration::from_secs(7 * 24 * 3600);
/// A periodic enqueuer looks at the clock at least this often, so it never misses a period.
const PERIODIC_TICK_MAX: Duration = Duration::from_secs(30);
/// After shutdown the runner waits at most this long for jobs in flight, then drops them.
pub const SHUTDOWN_DRAIN_LIMIT: Duration = Duration::from_secs(30);
/// After the drain limit, the runner spends at most this long dropping the jobs still running,
/// running their handlers' `stopped` side by side and releasing the leases of those whose cleanup
/// finished.
pub const SHUTDOWN_RELEASE_LIMIT: Duration = Duration::from_secs(2);
/// The error recorded for a job claimed again after its last attempt's lease passed.
const SPENT: &str = "lease expired at max attempts";
/// The error recorded for a job released at shutdown past the drain limit.
const STOPPED: &str = "stopped at shutdown past the drain limit";

/// Besides the handlers, the runner itself calls reap_expired every 30 s and purge_finished(7 days) every 24 h.
///
/// When `shutdown` turns true, or its sender is dropped, the runner stops claiming and
/// enqueuing, waits up to SHUTDOWN_DRAIN_LIMIT for jobs in flight (their leases still
/// renewed), then within SHUTDOWN_RELEASE_LIMIT drops the rest and releases each whose cleanup
/// finished, and returns.
pub fn spawn_runner(
    queue: JobQueue,
    handlers: Vec<std::sync::Arc<dyn JobHandler>>,
    periodic: Vec<Periodic>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    spawn_runner_with_drain_limit(queue, handlers, periodic, shutdown, SHUTDOWN_DRAIN_LIMIT)
}

/// `spawn_runner` with the time it waits for jobs in flight after shutdown given explicitly.
pub fn spawn_runner_with_drain_limit(
    queue: JobQueue,
    handlers: Vec<std::sync::Arc<dyn JobHandler>>,
    periodic: Vec<Periodic>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    drain_limit: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let kinds: Vec<&'static str> = handlers.iter().map(|h| h.kind()).collect();
        queue.register(&kinds);
        let mut tasks = JoinSet::new();
        for handler in handlers {
            tasks.spawn(claim_loop(
                queue.clone(),
                handler,
                shutdown.clone(),
                drain_limit,
            ));
        }
        for p in periodic {
            tasks.spawn(periodic_loop(queue.clone(), p, shutdown.clone()));
        }
        tasks.spawn(maintenance_loop(queue, kinds, shutdown));
        while let Some(joined) = tasks.join_next().await {
            if let Err(e) = joined {
                tracing::error!(error = %e, "job runner task ended abnormally");
            }
        }
    })
}

/// True once the runner must stop: shutdown was signalled or its sender is gone.
fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// Waits until the runner must stop.
async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    // An error means the sender is gone, which also stops the runner.
    let _ = shutdown.wait_for(|stop| *stop).await;
}

async fn claim_loop(
    queue: JobQueue,
    handler: Arc<dyn JobHandler>,
    mut shutdown: watch::Receiver<bool>,
    drain_limit: Duration,
) {
    let kinds = [handler.kind()];
    let lease = handler.lease();
    let capped = handler.per_owner() != i64::MAX;
    let mut running = JoinSet::new();
    // Set at the drain limit: every job still running hands its handler over to be dropped.
    let (drop_now, drop_signal) = watch::channel(false);
    let mut error_backoff = Duration::ZERO;
    loop {
        while running.try_join_next().is_some() {}
        if stopping(&shutdown) {
            break;
        }
        let free = handler.concurrency().saturating_sub(running.len());
        let mut wait = IDLE_POLL;
        if free > 0 {
            let max = i64::try_from(free).unwrap_or(i64::MAX);
            match queue.claim(&kinds, lease, max, handler.per_owner()).await {
                Ok(jobs) => {
                    error_backoff = Duration::ZERO;
                    let claimed_some = !jobs.is_empty();
                    for job in jobs {
                        running.spawn(run_job(
                            queue.clone(),
                            handler.clone(),
                            job,
                            drop_signal.clone(),
                        ));
                    }
                    // While claims return jobs and places are free, claim again at once.
                    if claimed_some && running.len() < handler.concurrency() {
                        continue;
                    }
                }
                Err(e) => {
                    error_backoff = (error_backoff * 2).clamp(ERROR_BACKOFF_MIN, ERROR_BACKOFF_MAX);
                    wait = error_backoff;
                    tracing::warn!(kind = kinds[0], error = %e, "claiming jobs failed");
                }
            }
        }
        // A finished job frees a place, so the loop claims again at once; so does a job of any
        // capped kind of this queue that ends, which may free a place for an owner at its cap.
        // Otherwise it waits.
        tokio::select! {
            Some(_) = running.join_next(), if !running.is_empty() => {}
            () = queue.wait_place_freed(), if capped => {}
            () = tokio::time::sleep(wait) => {}
            () = stopped(&mut shutdown) => {}
        }
    }
    let drained = tokio::time::timeout(drain_limit, async {
        while running.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        let dropped = running.len();
        tracing::warn!(
            kind = kinds[0],
            jobs = dropped,
            "jobs still running at the shutdown drain limit were dropped"
        );
        queue.count_n("sn_jobs_shutdown_dropped_total", kinds[0], len_u64(dropped));
        abandon_after(&queue, &handler, running, &drop_now).await;
    }
}

/// Drops the jobs still running at the drain limit and cleans each up, all within one
/// `SHUTDOWN_RELEASE_LIMIT`. Each job hands its handler's future to the blocking pool to be
/// dropped there (a destructor that blocks then holds a blocking thread, not a runtime worker,
/// which would also stop every timer of the runtime). Side by side for every job, the runner waits
/// for that drop to finish, runs the handler's `stopped`, and then releases the lease without
/// spending the attempt (`JobQueue::release`), so a job on its last attempt is queued again. A job
/// whose drop or `stopped` has not finished when the limit ends keeps its lease until it passes:
/// its old attempt may still be working, so it must not start again yet. A process killed
/// outright releases nothing: its leases pass and its jobs are reaped.
async fn abandon_after(
    queue: &JobQueue,
    handler: &Arc<dyn JobHandler>,
    mut running: JoinSet<Option<(tokio::task::JoinHandle<()>, ClaimedJob)>>,
    drop_now: &watch::Sender<bool>,
) {
    let kind = handler.kind();
    let _ = drop_now.send(true);
    let mut cleanups: JoinSet<bool> = JoinSet::new();
    let mut released = 0usize;
    let finished = tokio::time::timeout(SHUTDOWN_RELEASE_LIMIT, async {
        loop {
            tokio::select! {
                Some(joined) = running.join_next(), if !running.is_empty() => {
                    if let Ok(Some((dropping, job))) = joined {
                        let (queue, handler) = (queue.clone(), handler.clone());
                        cleanups.spawn(async move {
                            if dropping.await.is_err() {
                                return false;
                            }
                            handler.stopped(&job).await;
                            match queue.release(&job, STOPPED).await {
                                Ok(LeaseStatus::Held) => true,
                                Ok(LeaseStatus::Lost) => false,
                                Err(e) => {
                                    tracing::warn!(kind = %job.kind, id = %job.id, error = %e, "releasing a stopped job failed");
                                    false
                                }
                            }
                        });
                    }
                }
                Some(cleaned) = cleanups.join_next(), if !cleanups.is_empty() => {
                    if matches!(cleaned, Ok(true)) {
                        released += 1;
                    }
                }
                else => break,
            }
        }
    })
    .await;
    // A job past its handler (recording its outcome) does not watch the signal; it is aborted with
    // every cleanup still running, and those jobs keep their leases.
    let kept = running.len() + cleanups.len();
    running.abort_all();
    cleanups.abort_all();
    if finished.is_err() {
        tracing::warn!(
            kind,
            released,
            kept,
            "jobs whose cleanup did not finish within the release limit keep their leases"
        );
        queue.count_n("sn_jobs_shutdown_abandoned_total", kind, len_u64(kept));
    }
}

/// A count as u64; counts here are far below u64::MAX.
fn len_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Runs one claimed job to its end: a heartbeat future renews the lease at a third of its
/// length while the handler runs, the handler is cancelled when the lease is lost, and the
/// outcome is recorded. A panicking handler counts as a retryable failure. A job claimed past
/// its max_attempts (its last attempt's lease passed) is failed permanently without running.
///
/// When `drop_signal` turns true (the drain limit passed), the handler's future is handed to the
/// blocking pool to be dropped, and the handle of that drop is returned with the job for the
/// runner to wait on, clean up and release.
async fn run_job(
    queue: JobQueue,
    handler: Arc<dyn JobHandler>,
    job: ClaimedJob,
    mut drop_signal: watch::Receiver<bool>,
) -> Option<(tokio::task::JoinHandle<()>, ClaimedJob)> {
    if job.attempt > job.max_attempts {
        let err = JobError::Permanent(SPENT.to_owned());
        record(&queue, &job, queue.fail(&job, &err, handler.as_ref()).await);
        return None;
    }
    let lease = handler.lease();
    let outcome = {
        // `run` is called inside the guarded future, so a panic before its first await is
        // caught too. The future owns its handler and job, so at the drain limit it can move to
        // the blocking pool to be dropped. The heartbeat is a branch of the same select, polled
        // beside the handler, so neither waits for the other.
        let owned_handler = handler.clone();
        let owned_job = job.clone();
        let mut run = Box::pin(
            AssertUnwindSafe(async move { owned_handler.run(&owned_job).await }).catch_unwind(),
        );
        tokio::select! {
            outcome = &mut run => outcome,
            () = heartbeat_until_lost(&queue, &job, lease) => {
                tracing::warn!(kind = %job.kind, id = %job.id, "job lease lost; cancelling it");
                return None;
            }
            _ = drop_signal.wait_for(|drop| *drop) => {
                return Some((tokio::task::spawn_blocking(move || drop(run)), job));
            }
        }
    };
    let recorded = match outcome {
        Ok(Ok(())) => queue.complete(&job).await,
        Ok(Err(err)) => queue.fail(&job, &err, handler.as_ref()).await,
        Err(_) => {
            tracing::error!(kind = %job.kind, id = %job.id, "job handler panicked");
            let err = JobError::Retryable("handler panicked".to_owned());
            queue.fail(&job, &err, handler.as_ref()).await
        }
    };
    record(&queue, &job, recorded);
    None
}

/// Renews the lease every third of it; returns when the lease is lost.
async fn heartbeat_until_lost(queue: &JobQueue, job: &ClaimedJob, lease: Duration) {
    let period = (lease / 3).max(Duration::from_millis(1));
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        beat.tick().await;
        match queue.heartbeat(job, lease).await {
            Ok(LeaseStatus::Held) => {}
            Ok(LeaseStatus::Lost) => return,
            // The lease may still be held; the next beat tries again.
            Err(e) => {
                tracing::warn!(kind = %job.kind, id = %job.id, error = %e, "renewing a job lease failed");
            }
        }
    }
}

fn record(queue: &JobQueue, job: &ClaimedJob, recorded: Result<LeaseStatus, sqlx::Error>) {
    match recorded {
        Ok(LeaseStatus::Held) => {
            if job.owner_id.is_some() {
                queue.place_freed();
            }
        }
        Ok(LeaseStatus::Lost) => {
            tracing::warn!(kind = %job.kind, id = %job.id, "job lease lost before its outcome was recorded");
        }
        // The lease passes and the job is reaped and run again.
        Err(e) => {
            tracing::warn!(kind = %job.kind, id = %job.id, error = %e, "recording a job outcome failed");
        }
    }
}

/// Enqueues the periodic kind once per period, with dedup key
/// `<kind>:<period start as YYYY-MM-DDTHH:MM:SSZ>` on the database clock, so any number of
/// runners enqueue it once.
async fn periodic_loop(queue: JobQueue, periodic: Periodic, mut shutdown: watch::Receiver<bool>) {
    let every_s = periodic.every.as_secs().max(1);
    let tick = (periodic.every / 2).clamp(Duration::from_secs(1), PERIODIC_TICK_MAX);
    let mut ticks = tokio::time::interval(tick);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticks.tick() => {}
            () = stopped(&mut shutdown) => return,
        }
        if let Err(e) = enqueue_period(&queue, periodic.kind, every_s).await {
            tracing::warn!(kind = periodic.kind, error = %e, "enqueuing a periodic job failed");
        }
    }
}

async fn enqueue_period(
    queue: &JobQueue,
    kind: &'static str,
    every_s: u64,
) -> Result<(), sqlx::Error> {
    let mut conn = queue.pool().acquire().await?;
    // A period in seconds is far below 2^53, so the f64 is exact.
    let every = every_s as f64;
    let start: String = sqlx::query_scalar(
        "SELECT to_char(to_timestamp(floor(extract(epoch FROM now())::float8 / $1) * $1) \
         AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(every)
    .fetch_one(&mut *conn)
    .await?;
    let job = NewJob {
        kind,
        dedup_key: format!("{kind}:{start}"),
        payload: serde_json::json!({}),
        delay: Duration::ZERO,
        owner_id: None,
        max_attempts: 8,
    };
    queue.enqueue(&mut conn, job).await.map(|_| ())
}

async fn maintenance_loop(
    queue: JobQueue,
    kinds: Vec<&'static str>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut reap = tokio::time::interval(REAP_EVERY);
    let mut purge = tokio::time::interval(PURGE_EVERY);
    reap.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    purge.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // Biased, so the first reap and depth reading run as the runner starts even when a
        // shutdown is already waiting.
        tokio::select! {
            biased;
            _ = reap.tick() => {
                match queue.reap_expired().await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(jobs = n, "reaped jobs whose lease passed"),
                    Err(e) => tracing::warn!(error = %e, "reaping expired jobs failed"),
                }
                if let Err(e) = queue.record_depth(&kinds).await {
                    tracing::warn!(error = %e, "reading the queue depth failed");
                }
            }
            _ = purge.tick() => match queue.purge_finished(PURGE_OLDER_THAN).await {
                Ok(n) => tracing::info!(jobs = n, "purged finished jobs"),
                Err(e) => tracing::warn!(error = %e, "purging finished jobs failed"),
            },
            () = stopped(&mut shutdown) => return,
        }
    }
}
