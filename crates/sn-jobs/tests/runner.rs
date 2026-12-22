#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The runner: periodic jobs, maintenance, many runners at once, crashes, panics, lost leases
//! and shutdown.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{
    TestHandler, app_pool, app_pool_named, child, count, db_now, enqueue, expire, job, make_ready,
    metric, owned, queue, queue_on, row, wait_until,
};
use sn_core::{Id, IdGen, Metrics};
use sn_jobs::{
    ClaimedJob, JobError, JobHandler, JobQueue, LeaseStatus, NewJob, Periodic, spawn_runner,
    spawn_runner_with_drain_limit,
};
use tokio::sync::{mpsc, watch};

const MIN: Duration = Duration::from_secs(60);
const WAIT: Duration = Duration::from_secs(10);

/// Sets `flag` when dropped, so a test can see that a handler's future was cancelled.
struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A handler that reports each job it starts and then never finishes, until cancelled.
fn hanging(
    kind: &'static str,
) -> (
    TestHandler,
    mpsc::UnboundedReceiver<ClaimedJob>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = dropped.clone();
    let handler = TestHandler::new(
        kind,
        Arc::new(move |job| {
            let tx = tx.clone();
            let guard = DropFlag(flag.clone());
            Box::pin(async move {
                let _guard = guard;
                let _ = tx.send(job);
                std::future::pending::<()>().await;
                Ok(())
            })
        }),
    );
    (handler, rx, dropped)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn periodic_once_per_period() {
    let db = sn_db::db_or_skip!();
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let handler: Arc<dyn JobHandler> = Arc::new(TestHandler::new(
        "test.tick",
        Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }),
    ));
    let (stop, rx) = watch::channel(false);
    let hour = Duration::from_secs(3600);
    let runners: Vec<_> = (0..2)
        .map(|_| {
            spawn_runner(
                queue(&db),
                vec![handler.clone()],
                vec![Periodic {
                    kind: "test.tick",
                    every: hour,
                }],
                rx.clone(),
            )
        })
        .collect();

    wait_until(WAIT, "the periodic job to run", || async {
        count(&db.app, "kind = 'test.tick' AND state = 2").await == 1
    })
    .await;
    // Each runner's first periodic tick runs as it starts, so 2 s is far beyond the time both
    // need to have tried; still one job for this hour.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(count(&db.app, "kind = 'test.tick'").await, 1);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // The key names the hour the period started in, on the database clock. It is read a moment
    // before the row's created_at, so the hour of created_at, or of one second earlier when
    // the insert crossed the hour, is the expected one.
    let (key, now_hour, before_hour): (String, String, String) = sqlx::query_as(
        "SELECT dedup_key, \
         'test.tick:' || to_char(date_trunc('hour', created_at AT TIME ZONE 'UTC'), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
         'test.tick:' || to_char(date_trunc('hour', (created_at - interval '1 second') AT TIME ZONE 'UTC'), \
         'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM jobs WHERE kind = 'test.tick'",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert!(key == now_hour || key == before_hour, "{key} vs {now_hour}");

    stop.send(true).unwrap();
    for r in runners {
        tokio::time::timeout(WAIT, r).await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runner_purges_finished() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let old_done = enqueue(&q, &db.app, job("test.a", "old-done")).await;
    let old_dead = enqueue(&q, &db.app, job("test.a", "old-dead")).await;
    let recent = enqueue(&q, &db.app, job("test.a", "recent")).await;
    let ready = enqueue(&q, &db.app, job("test.a", "ready")).await;
    for (id, state, age_days) in [(old_done, 2, 8), (old_dead, 3, 8), (recent, 2, 6)] {
        sqlx::query(
            "UPDATE jobs SET state = $2, finished_at = now() - make_interval(days => $3) WHERE id = $1",
        )
        .bind(id.as_i64())
        .bind(state as i16)
        .bind(age_days)
        .execute(&db.owner)
        .await
        .unwrap();
    }

    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(q, Vec::new(), Vec::new(), rx);
    wait_until(WAIT, "the purge", || async {
        count(&db.app, "").await == 2
    })
    .await;
    assert_eq!(row(&db.app, recent).await.state, 2);
    assert_eq!(row(&db.app, ready).await.state, 0);
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
}

/// Eight runners with a pool each share 2,000 jobs: every job runs exactly once, to completion,
/// and no job ever runs in two places at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_runners_run_each_job_once() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut conn = db.app.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    for n in 0..2000 {
        q.enqueue(&mut tx, job("test.many", &n.to_string()))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    drop(conn);

    #[derive(Default)]
    struct Seen {
        runs: HashMap<Id, u32>,
        running: HashMap<Id, u32>,
        overlaps: u32,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let seen_run = seen.clone();
    let mut handler = TestHandler::new(
        "test.many",
        Arc::new(move |job| {
            let seen = seen_run.clone();
            Box::pin(async move {
                {
                    let mut s = seen.lock().unwrap();
                    *s.runs.entry(job.id).or_default() += 1;
                    let running = s.running.entry(job.id).or_default();
                    *running += 1;
                    if *running > 1 {
                        s.overlaps += 1;
                    }
                }
                tokio::task::yield_now().await;
                *seen.lock().unwrap().running.entry(job.id).or_default() -= 1;
                Ok(())
            })
        }),
    );
    handler.concurrency = 8;
    let handler: Arc<dyn JobHandler> = Arc::new(handler);

    let (stop, rx) = watch::channel(false);
    let ids = Arc::new(IdGen::new(8).unwrap());
    let mut runners = Vec::new();
    for _ in 0..8 {
        let pool = app_pool(&db, 3).await;
        runners.push(spawn_runner(
            JobQueue::new(pool, ids.clone(), sn_core::Metrics::new()),
            vec![handler.clone()],
            Vec::new(),
            rx.clone(),
        ));
    }
    wait_until(Duration::from_secs(180), "every job to finish", || async {
        count(&db.app, "state = 2").await == 2000
    })
    .await;
    stop.send(true).unwrap();
    for r in runners {
        tokio::time::timeout(WAIT, r).await.unwrap().unwrap();
    }

    assert_eq!(count(&db.app, "attempts <> 1 OR state <> 2").await, 0);
    let s = seen.lock().unwrap();
    assert_eq!(s.runs.len(), 2000);
    assert!(s.runs.values().all(|&n| n == 1), "a job ran twice");
    assert_eq!(s.overlaps, 0);
}

/// A runner that dies mid job leaves the job to be reclaimed after its lease, and its late
/// completion is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killed_runner_job_reclaimed() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (handler, mut started, dropped) = hanging("test.hang");
    let (_stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![Arc::new(handler)], Vec::new(), rx);
    let id = enqueue(&q, &db.app, job("test.hang", "x")).await;
    let orphan = tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(orphan.id, id);

    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
    wait_until(
        WAIT,
        "the handler to be dropped with its runner",
        || async { dropped.load(Ordering::SeqCst) },
    )
    .await;
    assert_eq!(
        row(&db.app, id).await.state,
        1,
        "still held until the lease passes"
    );
    assert_eq!(q.reap_expired().await.unwrap(), 0);

    expire(&db.owner, id).await;
    assert_eq!(q.reap_expired().await.unwrap(), 1);
    let again = q
        .claim(&["test.hang"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    assert_eq!((again.id, again.attempt), (id, 2));
    assert_eq!(q.complete(&orphan).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(q.heartbeat(&orphan, MIN).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(q.complete(&again).await.unwrap(), LeaseStatus::Held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_panic_counts_as_retry() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let handler = TestHandler::new(
        "test.panic",
        Arc::new(move |_| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    panic!("handler bug");
                }
                Ok(())
            })
        }),
    );
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![Arc::new(handler)], Vec::new(), rx);
    // fail() runs after this reading, so its now(), and run_at less the delay, is no earlier.
    let before = db_now(&db.app).await;
    let id = enqueue(&q, &db.app, job("test.panic", "x")).await;

    wait_until(WAIT, "the panic to be recorded as a retry", || async {
        let r = row(&db.app, id).await;
        r.state == 0 && r.attempts == 1 && r.last_error.is_some()
    })
    .await;
    let r = row(&db.app, id).await;
    assert!(
        r.run_at_s - before >= 5.0,
        "backed off like a retryable failure, at least 5 s: {r:?}"
    );
    assert!(!runner.is_finished(), "the runner survived the panic");

    make_ready(&db.owner, id).await;
    wait_until(WAIT, "the second run to complete", || async {
        row(&db.app, id).await.state == 2
    })
    .await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
}

/// Leases are kept on the database clock. When that clock passes a lease (a step forward, or a
/// runner too slow to renew), the next heartbeat finds it lost, the runner cancels the handler,
/// and the job is reaped; renewals never extend a lease past now() + lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clock_step_does_not_make_lease_immortal() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    // A 6 s lease renewed every 2 s leaves 4 s of scheduling delay before a renewal comes too
    // late, so a slow machine does not lose the lease on its own.
    let (mut handler, mut started, dropped) = hanging("test.block");
    handler.lease = Duration::from_secs(6);
    let (_stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![Arc::new(handler)], Vec::new(), rx);
    let id = enqueue(&q, &db.app, job("test.block", "x")).await;
    tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();

    // Heartbeats renew at a third of the lease, never beyond the lease.
    let before = row(&db.app, id).await.lease_token;
    let mut renewed = false;
    let mut last = f64::MAX;
    for _ in 0..14 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let r = row(&db.app, id).await;
        assert!(r.lease_left_s > 0.0 && r.lease_left_s <= 6.1, "{r:?}");
        assert_eq!(r.lease_token, before);
        renewed |= r.lease_left_s > last;
        last = r.lease_left_s;
    }
    assert!(renewed, "the lease was renewed within 3.5 s");
    assert!(!dropped.load(Ordering::SeqCst));

    sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 hour' WHERE id = $1")
        .bind(id.as_i64())
        .execute(&db.owner)
        .await
        .unwrap();
    wait_until(WAIT, "the handler to be cancelled", || async {
        dropped.load(Ordering::SeqCst)
    })
    .await;
    let r = row(&db.app, id).await;
    assert!(r.lease_left_s < 0.0, "not renewed after it passed: {r:?}");
    assert_eq!(q.reap_expired().await.unwrap(), 1);
    runner.abort();
    let _ = runner.await;
}

/// On shutdown the runner stops claiming, lets the job in flight finish and returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drains_in_flight() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let gate_run = gate.clone();
    let mut handler = TestHandler::new(
        "test.gate",
        Arc::new(move |job| {
            let started_tx = started_tx.clone();
            let gate = gate_run.clone();
            Box::pin(async move {
                let _ = started_tx.send(job.id);
                let _permit = gate.acquire().await;
                Ok(())
            })
        }),
    );
    handler.concurrency = 2;
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![Arc::new(handler)], Vec::new(), rx);
    let first = enqueue(&q, &db.app, job("test.gate", "first")).await;
    let got = tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, first);

    stop.send(true).unwrap();
    // A claim already past its stop check when the signal came could still see a job committed
    // right after; that window is the few microseconds before its statement starts, so 500 ms
    // is far beyond it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let second = enqueue(&q, &db.app, job("test.gate", "second")).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!runner.is_finished(), "waits for the job in flight");
    assert_eq!(
        row(&db.app, second).await.state,
        0,
        "no claim after shutdown"
    );

    gate.add_permits(10);
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
    assert_eq!(row(&db.app, first).await.state, 2);
    let r = row(&db.app, second).await;
    assert_eq!((r.state, r.attempts), (0, 0));
}

/// A job reaped at its last attempt is not run again: the runner fails it permanently, so it
/// dies and on_dead runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reaped_at_max_attempts_goes_dead() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let mut handler = TestHandler::new(
        "test.poison",
        Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }),
    );
    handler.follow_up = Some(q.clone());
    let handler = Arc::new(handler);
    let id = enqueue(
        &q,
        &db.app,
        NewJob {
            max_attempts: 2,
            ..job("test.poison", "x")
        },
    )
    .await;
    // As if its second run had been killed and reaped.
    sqlx::query("UPDATE jobs SET attempts = 2 WHERE id = $1")
        .bind(id.as_i64())
        .execute(&db.owner)
        .await
        .unwrap();
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![handler.clone()], Vec::new(), rx);
    wait_until(WAIT, "the job to finish", || async {
        row(&db.app, id).await.state >= 2
    })
    .await;
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.attempts), (3, 3), "{r:?}");
    assert_eq!(
        r.last_error.as_deref(),
        Some("lease expired at max attempts")
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0, "the handler never ran");
    assert_eq!(handler.dead().len(), 1);
    assert_eq!(count(&db.app, "kind = 'test.settled'").await, 1);
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
}

/// The runner of a child process whose handler aborts the process. Run only by
/// `process_abort_restarts_end_dead`, which names the database in SN_JOBS_CHILD_DB.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a child process of process_abort_restarts_end_dead"]
async fn abort_child() {
    let Ok(name) = std::env::var("SN_JOBS_CHILD_DB") else {
        return;
    };
    let pool = app_pool_named(&name, 4).await;
    let q = queue_on(pool.clone(), Metrics::new());
    let mut handler = TestHandler::new(
        "test.abort",
        Arc::new(|_| {
            Box::pin(async {
                // Always true; the condition only gives the block a Result type.
                if std::process::id() != 0 {
                    std::process::abort();
                }
                Ok(())
            })
        }),
    );
    handler.follow_up = Some(q.clone());
    let (_stop, rx) = watch::channel(false);
    let _runner = spawn_runner(q, vec![Arc::new(handler)], Vec::new(), rx);
    wait_until(Duration::from_secs(30), "the job to die", || async {
        count(&pool, "kind = 'test.abort' AND state = 3").await == 1
    })
    .await;
}

/// A handler that aborts the whole process every time: each restart reaps the job and runs it
/// again until its attempts are spent, then it dies and on_dead runs once.
#[tokio::test]
async fn process_abort_restarts_end_dead() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let id = enqueue(
        &q,
        &db.app,
        NewJob {
            max_attempts: 3,
            ..job("test.abort", "x")
        },
    )
    .await;
    let mut restarts = 0;
    let mut outcomes = Vec::new();
    while row(&db.app, id).await.state != 3 {
        assert!(
            restarts < 5,
            "not dead after 5 restarts: {:?} {outcomes:?}",
            row(&db.app, id).await
        );
        // A killed process leaves its lease in place; the database clock passing it is simulated.
        expire(&db.owner, id).await;
        let out = child("abort_child", &[("SN_JOBS_CHILD_DB", db.name.as_str())]);
        outcomes.push(out.status.code());
        restarts += 1;
    }
    let r = row(&db.app, id).await;
    assert_eq!(
        r.attempts, 4,
        "three aborted runs, then the fourth claim is failed: {r:?}"
    );
    assert_eq!(restarts, 4, "{outcomes:?}");
    assert_eq!(
        count(&db.app, "kind = 'test.settled'").await,
        1,
        "on_dead ran once"
    );
}

/// Heartbeats do not need a connection of the runner's pool: handlers holding every one of
/// them for longer than a lease lose no lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn heartbeat_survives_pool_starvation() {
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db, 2).await;
    let q = queue_on(pool.clone(), Metrics::new());
    let held = pool.clone();
    let mut handler = TestHandler::new(
        "test.hog",
        Arc::new(move |_| {
            let pool = held.clone();
            Box::pin(async move {
                let _conn = pool.acquire().await.unwrap();
                tokio::time::sleep(Duration::from_secs(4)).await;
                Ok(())
            })
        }),
    );
    handler.concurrency = 2;
    handler.lease = Duration::from_secs(3);
    let a = enqueue(&q, &db.app, job("test.hog", "a")).await;
    let b = enqueue(&q, &db.app, job("test.hog", "b")).await;
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(q.clone(), vec![Arc::new(handler)], Vec::new(), rx);

    let start = Instant::now();
    let mut lowest = f64::MAX;
    loop {
        let (running, least): (i64, Option<f64>) = sqlx::query_as(
            "SELECT count(*), min(extract(epoch FROM locked_until - now())::float8) \
             FROM jobs WHERE state = 1",
        )
        .fetch_one(&db.owner)
        .await
        .unwrap();
        if let Some(least) = least {
            lowest = lowest.min(least);
        }
        let done = count(&db.owner, "state = 2").await;
        if done == 2 && running == 0 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "jobs never finished"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        lowest > 0.0,
        "a lease passed while the pool was busy: {lowest}"
    );
    assert_eq!(row(&db.app, a).await.attempts, 1);
    assert_eq!(row(&db.app, b).await.attempts, 1);
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
}

/// The shape of the attack: 8 runners, 500 jobs of 2 kinds for one owner, per_owner 2,
/// sampled every 5 ms: the owner never has more than 2 running jobs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_owner_cap_holds_with_eight_runners() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut conn = db.app.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    for n in 0..500_i64 {
        let kind = if n % 2 == 0 { "test.img" } else { "test.vid" };
        q.enqueue(&mut tx, owned(kind, &n.to_string(), 7))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    drop(conn);

    let make = |kind: &'static str| -> Arc<dyn JobHandler> {
        let mut h = TestHandler::new(
            kind,
            Arc::new(|_| {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    Ok(())
                })
            }),
        );
        h.per_owner = 2;
        h.concurrency = 4;
        Arc::new(h)
    };
    let handlers = vec![make("test.img"), make("test.vid")];
    let (stop, rx) = watch::channel(false);
    let ids = Arc::new(IdGen::new(8).unwrap());
    let mut runners = Vec::new();
    for _ in 0..8 {
        let pool = app_pool(&db, 3).await;
        runners.push(spawn_runner(
            JobQueue::new(pool, ids.clone(), Metrics::new()),
            handlers.clone(),
            Vec::new(),
            rx.clone(),
        ));
    }
    let start = Instant::now();
    let mut worst = 0_i64;
    let mut samples = 0;
    loop {
        let most: i64 = sqlx::query_scalar(
            "SELECT coalesce(max(c), 0) FROM \
             (SELECT count(*) AS c FROM jobs WHERE state = 1 GROUP BY owner_id) o",
        )
        .fetch_one(&db.owner)
        .await
        .unwrap();
        worst = worst.max(most);
        samples += 1;
        if count(&db.owner, "state = 2").await == 500 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "jobs never finished"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.send(true).unwrap();
    for r in runners {
        tokio::time::timeout(WAIT, r).await.unwrap().unwrap();
    }
    assert!(
        worst <= 2,
        "an owner had {worst} running jobs ({samples} samples)"
    );
}

/// After shutdown the runner waits for jobs in flight at most its drain limit, then drops
/// them, hands each to its handler's `stopped` while it still holds the lease, and then releases
/// the lease without spending the attempt, so nothing waits for the lease to pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drops_jobs_after_drain_limit() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (mut handler, mut started, dropped) = hanging("test.stuck");
    handler.pool = Some(db.app.clone());
    let stopped = handler.stopped.clone();
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner_with_drain_limit(
        q.clone(),
        vec![Arc::new(handler)],
        Vec::new(),
        rx,
        Duration::from_millis(300),
    );
    let id = enqueue(&q, &db.app, job("test.stuck", "x")).await;
    tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();
    let asked = Instant::now();
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner)
        .await
        .expect("the runner returns after its drain limit")
        .unwrap();
    let took = asked.elapsed();
    assert!(took >= Duration::from_millis(300), "{took:?}");
    assert!(dropped.load(Ordering::SeqCst), "the handler was dropped");
    assert!(
        took < Duration::from_millis(300) + sn_jobs::SHUTDOWN_RELEASE_LIMIT,
        "{took:?}"
    );
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.attempts, r.locked), (0, 0, false), "{r:?}");
    assert_eq!(*stopped.lock().unwrap(), vec![(id, 1)]);
    assert_eq!(q.reap_expired().await.unwrap(), 0);
}

/// Shuts a runner of `handler` down 300 ms after it started every one of `jobs`, and returns how
/// long the shutdown took.
async fn shut_down_running(
    db: &sn_db::testing::TestDb,
    q: &JobQueue,
    handler: TestHandler,
    started: &mut mpsc::UnboundedReceiver<ClaimedJob>,
    jobs: usize,
) -> Duration {
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner_with_drain_limit(
        q.clone(),
        vec![Arc::new(handler)],
        Vec::new(),
        rx,
        Duration::from_millis(300),
    );
    for _ in 0..jobs {
        tokio::time::timeout(WAIT, started.recv())
            .await
            .unwrap()
            .unwrap();
    }
    let _ = db;
    let asked = Instant::now();
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner)
        .await
        .expect("the runner returns")
        .unwrap();
    asked.elapsed()
}

/// The handlers' `stopped` calls run side by side inside the one release limit: with three jobs
/// dropped at shutdown and `stopped` never returning for one of them, the runner returns within
/// the drain limit and the release limit, the other two are released, and the one whose cleanup
/// never finished keeps its lease until it passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_releases_the_others_when_one_stopped_hangs() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (mut handler, mut started, _) = hanging("test.hangstop");
    handler.stop_hangs_for = Some("b");
    let mut ids = Vec::new();
    for key in ["a", "b", "c"] {
        ids.push(enqueue(&q, &db.app, job("test.hangstop", key)).await);
    }
    let took = shut_down_running(&db, &q, handler, &mut started, 3).await;
    // The 300 ms drain limit, the 2 s release limit and a second of slack.
    assert!(took < Duration::from_millis(3_300), "{took:?}");
    let states: Vec<(i16, i32, bool)> =
        futures_util::future::join_all(ids.iter().map(|id| async { row(&db.app, *id).await }))
            .await
            .into_iter()
            .map(|r| (r.state, r.attempts, r.locked))
            .collect();
    assert_eq!(states, vec![(0, 0, false), (1, 1, true), (0, 0, false)]);
}

/// A dropped attempt whose destructor is still running when the release limit ends keeps its
/// lease, so no other runner can start the job while the old attempt still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_keeps_the_lease_of_an_attempt_still_dropping() {
    struct SlowDrop;
    impl Drop for SlowDrop {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_secs(3));
        }
    }
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (tx, mut started) = mpsc::unbounded_channel();
    let handler = TestHandler::new(
        "test.slowdrop",
        Arc::new(move |job| {
            let tx = tx.clone();
            Box::pin(async move {
                let _slow = SlowDrop;
                let _ = tx.send(job);
                std::future::pending::<()>().await;
                Ok(())
            })
        }),
    );
    let stopped = handler.stopped.clone();
    let id = enqueue(&q, &db.app, job("test.slowdrop", "x")).await;
    shut_down_running(&db, &q, handler, &mut started, 1).await;
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.attempts, r.locked), (1, 1, true), "{r:?}");
    assert!(r.lease_left_s > 50.0, "{r:?}");
    assert!(stopped.lock().unwrap().is_empty());
}

/// A release at shutdown spends no attempt: a job on its last attempt is queued again, not dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_release_spends_no_attempt() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let (handler, mut started, _) = hanging("test.last");
    let id = enqueue(
        &q,
        &db.app,
        NewJob {
            max_attempts: 1,
            ..job("test.last", "x")
        },
    )
    .await;
    shut_down_running(&db, &q, handler, &mut started, 1).await;
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.attempts, r.locked), (0, 0, false), "{r:?}");
    assert_eq!(
        r.last_error.as_deref(),
        Some("stopped at shutdown past the drain limit")
    );
}

/// The job metrics of DESIGN 4.14, read through Metrics::render.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn job_metrics_counted() {
    let db = sn_db::db_or_skip!();
    let metrics = Metrics::new();
    let q = queue_on(db.app.clone(), metrics.clone());
    let handler = TestHandler::new(
        "test.m",
        Arc::new(|job| {
            let key = job.payload["key"].as_str().unwrap_or_default().to_owned();
            Box::pin(async move {
                match key.as_str() {
                    "retry" => Err(JobError::Retryable("busy".into())),
                    "dead" => Err(JobError::Permanent("bad".into())),
                    _ => Ok(()),
                }
            })
        }),
    );
    let mut idle = TestHandler::idle("test.depth");
    idle.concurrency = 0;
    for key in ["ok", "retry", "dead"] {
        enqueue(&q, &db.app, job("test.m", key)).await;
    }
    enqueue(&q, &db.app, job("test.depth", "1")).await;
    enqueue(&q, &db.app, job("test.depth", "2")).await;

    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner(
        q.clone(),
        vec![Arc::new(handler), Arc::new(idle)],
        Vec::new(),
        rx,
    );
    wait_until(WAIT, "the three outcomes", || async {
        count(
            &db.app,
            "kind = 'test.m' AND (state IN (2, 3) OR attempts = 1 AND state = 0)",
        )
        .await
            == 3
    })
    .await;
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();

    let m = |series: &str| metric(&metrics, series);
    assert_eq!(m("sn_jobs_claimed_total{kind=\"test.m\"}"), 3);
    assert_eq!(m("sn_jobs_completed_total{kind=\"test.m\"}"), 1);
    assert_eq!(m("sn_jobs_failed_total{kind=\"test.m\"}"), 2);
    assert_eq!(m("sn_jobs_retried_total{kind=\"test.m\"}"), 1);
    assert_eq!(m("sn_jobs_dead_total{kind=\"test.m\"}"), 1);
    assert_eq!(m("sn_jobs_queue_depth{kind=\"test.depth\"}"), 2);

    // A lost lease, and an on_dead that fails.
    let lost = enqueue(&q, &db.app, job("test.q", "lost")).await;
    let j = q
        .claim(&["test.q"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    expire(&db.owner, lost).await;
    assert_eq!(q.heartbeat(&j, MIN).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(m("sn_jobs_lease_lost_total{kind=\"test.q\"}"), 1);
    let mut failing = TestHandler::idle("test.q");
    failing.dead_fails = true;
    enqueue(&q, &db.app, job("test.q", "hook")).await;
    let j = q
        .claim(&["test.q"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    assert!(
        q.fail(&j, &JobError::Permanent("x".into()), &failing)
            .await
            .is_err()
    );
    assert_eq!(m("sn_jobs_dead_hook_failures_total{kind=\"test.q\"}"), 1);
}

/// Sets its flag at the end of a slow drop, as a handler releasing resources would.
struct SlowDrop(Arc<std::sync::atomic::AtomicBool>);
impl Drop for SlowDrop {
    fn drop(&mut self) {
        std::thread::sleep(Duration::from_millis(300));
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The runner returns only after the jobs it dropped at the drain limit are gone: a handler
/// whose drop takes 300 ms, less than the release limit it is given after the abort, has
/// finished dropping when the runner's handle resolves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drain_limit_waits_for_dropped_jobs() {
    let db = sn_db::db_or_skip!();
    let metrics = Metrics::new();
    let q = queue_on(db.app.clone(), metrics.clone());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = dropped.clone();
    let handler = TestHandler::new(
        "test.slowdrop",
        Arc::new(move |job| {
            let started_tx = started_tx.clone();
            let guard = SlowDrop(flag.clone());
            Box::pin(async move {
                let _guard = guard;
                let _ = started_tx.send(job.id);
                std::future::pending::<()>().await;
                Ok(())
            })
        }),
    );
    let (stop, rx) = watch::channel(false);
    let runner = spawn_runner_with_drain_limit(
        q.clone(),
        vec![Arc::new(handler)],
        Vec::new(),
        rx,
        Duration::from_millis(500),
    );
    enqueue(&q, &db.app, job("test.slowdrop", "x")).await;
    tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();
    stop.send(true).unwrap();
    tokio::time::timeout(WAIT, runner).await.unwrap().unwrap();
    assert!(
        dropped.load(Ordering::SeqCst),
        "the runner returned while a dropped job was still being dropped"
    );
    let m = |series: &str| metric(&metrics, series);
    assert_eq!(
        m("sn_jobs_shutdown_dropped_total{kind=\"test.slowdrop\"}"),
        1
    );
    assert_eq!(
        m("sn_jobs_shutdown_abandoned_total{kind=\"test.slowdrop\"}"),
        0
    );
}

/// Blocks in its drop until the test opens the gate, as a destructor stuck on I/O would.
struct StuckDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
impl Drop for StuckDrop {
    fn drop(&mut self) {
        let (open, wake) = &*self.0;
        let mut open = open.lock().unwrap();
        while !*open {
            open = wake.wait(open).unwrap();
        }
    }
}

/// A dropped job whose destructor never returns cannot hold shutdown: the runner waits a drain
/// limit for the jobs in flight, drops them, waits at most the release limit for them to go, then
/// returns and counts the job it abandoned.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn shutdown_abandons_a_stuck_destructor() {
    let db = sn_db::db_or_skip!();
    let metrics = Metrics::new();
    let q = queue_on(db.app.clone(), metrics.clone());
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let held = gate.clone();
    let handler = TestHandler::new(
        "test.stuckdrop",
        Arc::new(move |job| {
            let started_tx = started_tx.clone();
            let guard = StuckDrop(held.clone());
            Box::pin(async move {
                let _guard = guard;
                let _ = started_tx.send(job.id);
                std::future::pending::<()>().await;
                Ok(())
            })
        }),
    );
    let limit = Duration::from_millis(300);
    let (stop, rx) = watch::channel(false);
    let runner =
        spawn_runner_with_drain_limit(q.clone(), vec![Arc::new(handler)], Vec::new(), rx, limit);
    enqueue(&q, &db.app, job("test.stuckdrop", "x")).await;
    tokio::time::timeout(WAIT, started.recv())
        .await
        .unwrap()
        .unwrap();
    let asked = Instant::now();
    stop.send(true).unwrap();
    let returned = tokio::time::timeout(WAIT, runner).await;
    let took = asked.elapsed();
    // Open the gate whatever happened, so the stuck thread ends and the runtime can stop.
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    returned
        .expect("the runner returns although a destructor never does")
        .unwrap();
    assert!(took >= limit + sn_jobs::SHUTDOWN_RELEASE_LIMIT, "{took:?}");
    assert!(
        took < limit + sn_jobs::SHUTDOWN_RELEASE_LIMIT + Duration::from_secs(1),
        "{took:?}"
    );
    let m = |series: &str| metric(&metrics, series);
    assert_eq!(
        m("sn_jobs_shutdown_dropped_total{kind=\"test.stuckdrop\"}"),
        1
    );
    assert_eq!(
        m("sn_jobs_shutdown_abandoned_total{kind=\"test.stuckdrop\"}"),
        1
    );
}
