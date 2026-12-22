#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a benchmark fails by panicking, like a test"
)]

//! Measures the queue, each scenario on a test database of its own:
//! - enqueue throughput with 1 and 8 producers;
//! - claim plus complete with 8 runners on a no-op handler, and single claim latency from a
//!   probe claiming one job every 10 ms beside them, at ready backlogs of 1,000, 100,000 and
//!   1,000,000, uncapped and with per_owner 2 in three owner shapes;
//! - the time from enqueue to start with 8 runners at a steady 200 jobs/s.
//!
//! `SN_TEST_DATABASE_URL=... cargo run --release -p sn-jobs --example jobs_bench`

use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sn_core::{BoxFut, IdGen, Metrics};
use sn_jobs::{ClaimedJob, JobError, JobHandler, JobQueue, NewJob, spawn_runner};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::watch;

const ENQUEUE_JOBS: usize = 8000;
const RATE: u64 = 200;
const RATE_SECONDS: u64 = 30;
/// How long throughput and probe latency are measured at the large backlogs.
const WINDOW: Duration = Duration::from_secs(10);
/// The flooding owner of the hostile shape.
const FLOODER: i64 = 3_000_000;

struct Noop {
    kind: &'static str,
    base: Instant,
    /// Microseconds from enqueue to start, for jobs whose payload carries `t`.
    starts: Arc<Mutex<Vec<u64>>>,
    per_owner: i64,
}

impl JobHandler for Noop {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn lease(&self) -> Duration {
        Duration::from_secs(60)
    }
    fn concurrency(&self) -> usize {
        16
    }
    fn per_owner(&self) -> i64 {
        self.per_owner
    }
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        if let Some(t) = job.payload.get("t").and_then(serde_json::Value::as_u64) {
            let now = u64::try_from(self.base.elapsed().as_micros()).unwrap();
            self.starts.lock().unwrap().push(now.saturating_sub(t));
        }
        Box::pin(async { Ok(()) })
    }
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

fn noop(kind: &'static str, per_owner: i64) -> Arc<dyn JobHandler> {
    Arc::new(Noop {
        kind,
        base: Instant::now(),
        starts: Arc::default(),
        per_owner,
    })
}

async fn app_pool(name: &str, size: u32) -> PgPool {
    let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    let opts = PgConnectOptions::from_str(&url)
        .unwrap()
        .username("snd_app_test")
        .password("snd_test")
        .database(name);
    PgPoolOptions::new()
        .max_connections(size)
        .connect_with(opts)
        .await
        .unwrap()
}

fn queue(pool: PgPool, ids: &Arc<IdGen>) -> JobQueue {
    JobQueue::new(pool, ids.clone(), Metrics::new())
}

fn new_job(kind: &'static str, key: String, payload: serde_json::Value) -> NewJob {
    NewJob {
        kind,
        dedup_key: key,
        payload,
        delay: Duration::ZERO,
        owner_id: None,
        max_attempts: 8,
    }
}

async fn done(pool: &PgPool, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = $1 AND state = 2")
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Enqueues `total` jobs of `kind` from `producers` tasks, each on its own connection, one
/// transaction per job. Returns jobs per second.
async fn enqueue_rate(name: &str, ids: &Arc<IdGen>, kind: &'static str, producers: usize) -> f64 {
    let pool = app_pool(name, u32::try_from(producers).unwrap()).await;
    let q = queue(pool.clone(), ids);
    let per = ENQUEUE_JOBS / producers;
    let start = Instant::now();
    let mut tasks = Vec::new();
    for p in 0..producers {
        let q = q.clone();
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            let mut conn = pool.acquire().await.unwrap();
            for n in 0..per {
                let job = new_job(kind, format!("{p}-{n}"), serde_json::json!({}));
                q.enqueue(&mut conn, job).await.unwrap();
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let rate = (per * producers) as f64 / start.elapsed().as_secs_f64();
    pool.close().await;
    rate
}

/// Inserts `n` ready jobs of `kind`, owners from the SQL expression `owner` of g (1 to n, oldest
/// first). The ids are base + g, base a freshly minted id; the next id this process mints is
/// 2 ms later, so 4,194,304 ids above base (one millisecond of ids) are free. The rows go in
/// statements of 10,000, each its own transaction, so the server never holds much of the
/// backlog in memory. `owner` may use $5, the backlog size.
async fn backlog(pool: &PgPool, ids: &IdGen, kind: &str, owner: &'static str, n: i64) {
    let base = ids.next_id().unwrap().as_i64();
    std::thread::sleep(Duration::from_millis(2));
    let sql = format!(
        "INSERT INTO jobs (id, kind, dedup_key, payload, owner_id, run_at) \
         SELECT $4 + g, $1, g::text, '{{}}'::jsonb, {owner}, \
                now() - interval '1 day' + g * interval '1 microsecond' \
         FROM generate_series($2, $3) g"
    );
    let mut from = 0;
    while from < n {
        let to = (from + 10_000).min(n);
        sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(kind)
            .bind(from + 1)
            .bind(to)
            .bind(base)
            .bind(n)
            .execute(pool)
            .await
            .unwrap();
        from = to;
    }
    sqlx::query("ANALYZE jobs").execute(pool).await.unwrap();
}

struct Drain {
    quiet_p50_ms: f64,
    quiet_p99_ms: f64,
    rate: f64,
    p50_ms: f64,
    p99_ms: f64,
    others_first_s: Option<f64>,
}

/// 8 runners on a no-op handler with `per_owner`, plus a probe claiming one job every 10 ms,
/// over a ready backlog of `n` jobs owned by `owner`. Runs until the backlog is done or for
/// WINDOW, whichever is first.
async fn drain(per_owner: i64, owner: &'static str, n: i64, hostile: bool) -> Drain {
    let db = sn_db::testing::test_db("jobs_bench").await.unwrap();
    let ids = Arc::new(IdGen::new(9).unwrap());
    let kind = "bench.drain";
    let setup = app_pool(&db.name, 2).await;
    backlog(&setup, &ids, kind, owner, n).await;

    // The claim alone: 200 claims of one job, each completed, with nothing else running.
    let probe = queue(app_pool(&db.name, 2).await, &ids);
    let mut quiet = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        let got = probe
            .claim(&[kind], Duration::from_secs(60), 1, per_owner)
            .await
            .unwrap();
        quiet.push(t.elapsed().as_secs_f64() * 1000.0);
        for j in &got {
            probe.complete(j).await.unwrap();
        }
    }
    quiet.sort_by(f64::total_cmp);
    let quiet_p50_ms = quiet[100];
    let quiet_p99_ms = quiet[198];

    let (stop, rx) = watch::channel(false);
    let mut handles = Vec::new();
    let start = Instant::now();
    for _ in 0..8 {
        let q = queue(app_pool(&db.name, 4).await, &ids);
        handles.push(spawn_runner(
            q,
            vec![noop(kind, per_owner)],
            Vec::new(),
            rx.clone(),
        ));
    }
    let mut latencies = Vec::new();
    let mut others_first = None;
    let mut last_check = Instant::now();
    loop {
        let t = Instant::now();
        let got = probe
            .claim(&[kind], Duration::from_secs(60), 1, per_owner)
            .await
            .unwrap();
        latencies.push(t.elapsed().as_secs_f64() * 1000.0);
        for j in &got {
            probe.complete(j).await.unwrap();
        }
        if last_check.elapsed() >= Duration::from_millis(50) {
            last_check = Instant::now();
            if hostile && others_first.is_none() {
                let served: i64 = sqlx::query_scalar(
                    "SELECT count(DISTINCT owner_id) FROM jobs \
                     WHERE kind = $1 AND owner_id <> $2 AND state IN (1, 2)",
                )
                .bind(kind)
                .bind(FLOODER)
                .fetch_one(&setup)
                .await
                .unwrap();
                if served == 100 {
                    others_first = Some(start.elapsed().as_secs_f64());
                }
            }
            if done(&setup, kind).await >= n || start.elapsed() >= WINDOW {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let finished = done(&setup, kind).await;
    let rate = finished as f64 / start.elapsed().as_secs_f64();
    stop.send(true).unwrap();
    for h in handles {
        h.await.unwrap();
    }
    latencies.sort_by(f64::total_cmp);
    let pct = |p: f64| latencies[((latencies.len() as f64 * p) as usize).min(latencies.len() - 1)];
    Drain {
        quiet_p50_ms,
        quiet_p99_ms,
        rate,
        p50_ms: pct(0.50),
        p99_ms: pct(0.99),
        others_first_s: others_first,
    }
}

fn report(label: &str, d: &Drain) {
    let others = d
        .others_first_s
        .map(|s| format!(", other owners' first jobs all started after {s:.2} s"))
        .unwrap_or_default();
    println!(
        "{label}: claim alone p50 {:.2} ms, p99 {:.2} ms; with 8 runners: claim + complete {:.0} jobs/s, probe claim p50 {:.2} ms, p99 {:.2} ms{others}",
        d.quiet_p50_ms, d.quiet_p99_ms, d.rate, d.p50_ms, d.p99_ms
    );
}

#[tokio::main]
async fn main() {
    let Some(db) = sn_db::testing::test_db("jobs_bench").await else {
        return;
    };
    let ids = Arc::new(IdGen::new(9).unwrap());
    let one = enqueue_rate(&db.name, &ids, "bench.enqueue1", 1).await;
    println!("enqueue, 1 producer:   {one:.0} jobs/s ({ENQUEUE_JOBS} jobs)");
    let eight = enqueue_rate(&db.name, &ids, "bench.enqueue8", 8).await;
    println!("enqueue, 8 producers:  {eight:.0} jobs/s ({ENQUEUE_JOBS} jobs)");

    // Backlog sizes from the arguments, 100,000 and 300,000 when none are given.
    let sizes: Vec<i64> = std::env::args()
        .skip(1)
        .map(|a| a.parse().unwrap())
        .collect();
    let sizes = if sizes.is_empty() {
        vec![100_000, 300_000]
    } else {
        sizes
    };
    for &n in &sizes {
        report(
            &format!("uncapped, {n} ready"),
            &drain(i64::MAX, "NULL", n, false).await,
        );
        let d = drain(2, "1000000 + g % 1000", n, false).await;
        report(
            &format!("per_owner 2, (a) 1,000 owners evenly, {n} ready"),
            &d,
        );
        let d = drain(2, "2000000 + g % 10", n, false).await;
        report(&format!("per_owner 2, (b) 10 owners evenly, {n} ready"), &d);
        let d = drain(
            2,
            "CASE WHEN g <= $5 - 1000 THEN 3000000 ELSE 3000001 + g % 100 END",
            n,
            true,
        )
        .await;
        report(
            &format!(
                "per_owner 2, (c) one owner {} at the head, 1,000 jobs of 100 owners behind",
                n - 1000
            ),
            &d,
        );
    }
    // Two more runs of shape (a) at the largest size, to show the run to run spread.
    let largest = sizes.iter().copied().max().unwrap_or(0);
    for run in 2..=3 {
        let d = drain(2, "1000000 + g % 1000", largest, false).await;
        report(
            &format!("per_owner 2, (a) repeat {run}, {largest} ready"),
            &d,
        );
    }

    // Steady 200 jobs/s for 30 s against 8 runners; each job carries its enqueue time.
    let base = Instant::now();
    let starts = Arc::new(Mutex::new(Vec::new()));
    let handler: Arc<dyn JobHandler> = Arc::new(Noop {
        kind: "bench.steady",
        base,
        starts: starts.clone(),
        per_owner: i64::MAX,
    });
    let (stop, rx) = watch::channel(false);
    let mut handles = Vec::new();
    for _ in 0..8 {
        let q = queue(app_pool(&db.name, 4).await, &ids);
        handles.push(spawn_runner(
            q,
            vec![handler.clone()],
            Vec::new(),
            rx.clone(),
        ));
    }
    let producer_pool = app_pool(&db.name, 1).await;
    let q = queue(producer_pool.clone(), &ids);
    let mut conn = producer_pool.acquire().await.unwrap();
    let total = RATE * RATE_SECONDS;
    let mut tick = tokio::time::interval(Duration::from_micros(1_000_000 / RATE));
    for n in 0..total {
        tick.tick().await;
        let t = u64::try_from(base.elapsed().as_micros()).unwrap();
        let job = new_job("bench.steady", n.to_string(), serde_json::json!({ "t": t }));
        q.enqueue(&mut conn, job).await.unwrap();
    }
    drop(conn);
    while done(&producer_pool, "bench.steady").await < i64::try_from(total).unwrap() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.send(true).unwrap();
    for h in handles {
        h.await.unwrap();
    }
    let mut s = starts.lock().unwrap().clone();
    s.sort_unstable();
    let pct = |p: f64| s[((s.len() as f64 * p) as usize).min(s.len() - 1)] as f64 / 1000.0;
    println!(
        "enqueue to start, 8 runners at {RATE} jobs/s for {RATE_SECONDS} s ({} jobs): p50 {:.1} ms, p99 {:.1} ms, max {:.1} ms",
        s.len(),
        pct(0.50),
        pct(0.99),
        pct(1.0)
    );
}
