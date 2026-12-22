#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::future::Future;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sn_core::{BoxFut, Id, IdGen};
use sn_jobs::{ClaimedJob, EnqueueOutcome, JobError, JobHandler, JobQueue, NewJob};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool};

/// A queue on the test database's application role, so every test also proves the grants suffice.
pub fn queue(db: &sn_db::testing::TestDb) -> JobQueue {
    queue_on(db.app.clone(), sn_core::Metrics::new())
}

pub fn queue_on(pool: PgPool, metrics: sn_core::Metrics) -> JobQueue {
    JobQueue::new(pool, Arc::new(IdGen::new(7).unwrap()), metrics)
}

/// The value of one rendered series line, such as `sn_jobs_dead_total{kind="test.a"}`, or 0
/// when the series is absent.
pub fn metric(metrics: &sn_core::Metrics, series: &str) -> i64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(series)?.strip_prefix(' ')?.parse().ok())
        .unwrap_or(0)
}

/// Starts this test binary again running only the ignored test `name`, with `env` set.
pub fn child(name: &str, env: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        name,
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

/// A pool of `size` connections as the application test role on the test database, for tests
/// that run several runners, each with a pool of its own.
pub async fn app_pool(db: &sn_db::testing::TestDb, size: u32) -> PgPool {
    app_pool_named(&db.name, size).await
}

/// The same for a database known by name, as in a child process.
pub async fn app_pool_named(name: &str, size: u32) -> PgPool {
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

pub fn job(kind: &'static str, key: &str) -> NewJob {
    NewJob {
        kind,
        dedup_key: key.to_owned(),
        payload: serde_json::json!({ "key": key }),
        delay: Duration::ZERO,
        owner_id: None,
        max_attempts: 8,
    }
}

pub fn owned(kind: &'static str, key: &str, owner: i64) -> NewJob {
    NewJob {
        owner_id: Some(Id::from_i64(owner)),
        ..job(kind, key)
    }
}

/// Enqueues on a connection of its own and returns the new id.
pub async fn enqueue(q: &JobQueue, pool: &PgPool, new: NewJob) -> Id {
    let mut conn = pool.acquire().await.unwrap();
    match q.enqueue(&mut conn, new).await.unwrap() {
        EnqueueOutcome::Inserted(id) => id,
        EnqueueOutcome::Duplicate => panic!("unexpected duplicate"),
    }
}

/// A job row as the tests read it.
#[derive(Debug, sqlx::FromRow)]
pub struct Row {
    pub state: i16,
    pub attempts: i32,
    pub timeouts: i32,
    pub lease_token: i64,
    pub last_error: Option<String>,
    pub finished: bool,
    pub locked: bool,
    /// run_at minus now(), in seconds.
    pub run_in_s: f64,
    /// locked_until minus now(), in seconds, or 0 when not locked.
    pub lease_left_s: f64,
    /// run_at in seconds since the Unix epoch, on the database clock.
    pub run_at_s: f64,
    /// locked_until in seconds since the Unix epoch, or 0 when not locked.
    pub lease_until_s: f64,
}

pub async fn row(pool: &PgPool, id: Id) -> Row {
    sqlx::query_as(
        "SELECT state, attempts, timeouts, lease_token, last_error, finished_at IS NOT NULL AS finished, \
         locked_until IS NOT NULL AS locked, extract(epoch FROM run_at - now())::float8 AS run_in_s, \
         coalesce(extract(epoch FROM locked_until - now())::float8, 0) AS lease_left_s, \
         extract(epoch FROM run_at)::float8 AS run_at_s, \
         coalesce(extract(epoch FROM locked_until)::float8, 0) AS lease_until_s \
         FROM jobs WHERE id = $1",
    )
    .bind(id.as_i64())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The database clock in seconds since the Unix epoch. A statement that sets `now() + d` and runs
/// between two readings a and b sets a value in [a + d, b + d], whenever the row is read later.
pub async fn db_now(pool: &PgPool) -> f64 {
    sqlx::query_scalar("SELECT extract(epoch FROM clock_timestamp())::float8")
        .fetch_one(pool)
        .await
        .unwrap()
}

pub async fn count(pool: &PgPool, sql_where: &'static str) -> i64 {
    let sql = match sql_where {
        "" => "SELECT count(*) FROM jobs".to_owned(),
        w => format!("SELECT count(*) FROM jobs WHERE {w}"),
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Moves the job's lease into the past, as if the database clock had passed it.
pub async fn expire(owner: &PgPool, id: Id) {
    sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(id.as_i64())
        .execute(owner)
        .await
        .unwrap();
}

/// Makes a job that is waiting out its backoff claimable now.
pub async fn make_ready(owner: &PgPool, id: Id) {
    sqlx::query("UPDATE jobs SET run_at = now() WHERE id = $1")
        .bind(id.as_i64())
        .execute(owner)
        .await
        .unwrap();
}

/// Polls `check` every 25 ms until it holds, failing the test after `limit`.
pub async fn wait_until<F, Fut>(limit: Duration, what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let start = Instant::now();
    loop {
        if check().await {
            return;
        }
        assert!(start.elapsed() < limit, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub type RunFn = Arc<dyn Fn(ClaimedJob) -> BoxFut<'static, Result<(), JobError>> + Send + Sync>;

/// A handler whose run is a closure, recording every on_dead call.
pub struct TestHandler {
    pub kind: &'static str,
    pub lease: Duration,
    pub concurrency: usize,
    pub per_owner: i64,
    /// The handler's least retry delay; zero, the trait's default, unless a test sets it.
    pub min_retry_delay: Duration,
    pub run: RunFn,
    /// (job id, last error, the job's state as on_dead's connection sees it)
    pub dead: Mutex<Vec<(Id, String, i16)>>,
    /// When set, on_dead enqueues `test.settled` with the dead job's id as its key.
    pub follow_up: Option<JobQueue>,
    /// When true, on_dead fails after its writes.
    pub dead_fails: bool,
    /// When true, on_dead panics after its writes.
    pub dead_panics: bool,
    /// The jobs the runner handed to `stopped` at shutdown, with the job's state as the database
    /// held it at that moment.
    pub stopped: Arc<Mutex<Vec<(Id, i16)>>>,
    /// Set for `stopped` to read the job's state.
    pub pool: Option<PgPool>,
    /// `stopped` never returns for the job whose payload key is this.
    pub stop_hangs_for: Option<&'static str>,
}

impl TestHandler {
    pub fn new(kind: &'static str, run: RunFn) -> TestHandler {
        TestHandler {
            kind,
            lease: Duration::from_secs(60),
            concurrency: 4,
            per_owner: i64::MAX,
            min_retry_delay: Duration::ZERO,
            run,
            dead: Mutex::new(Vec::new()),
            follow_up: None,
            dead_fails: false,
            dead_panics: false,
            stopped: Arc::new(Mutex::new(Vec::new())),
            pool: None,
            stop_hangs_for: None,
        }
    }

    /// A handler for tests that call the queue directly and never run it.
    pub fn idle(kind: &'static str) -> TestHandler {
        TestHandler::new(kind, Arc::new(|_| Box::pin(async { Ok(()) })))
    }

    pub fn dead(&self) -> Vec<(Id, String, i16)> {
        self.dead.lock().unwrap().clone()
    }
}

impl JobHandler for TestHandler {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn lease(&self) -> Duration {
        self.lease
    }
    fn concurrency(&self) -> usize {
        self.concurrency
    }
    fn per_owner(&self) -> i64 {
        self.per_owner
    }
    fn min_retry_delay(&self) -> Duration {
        self.min_retry_delay
    }
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        (self.run)(job.clone())
    }
    fn stopped<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, ()> {
        Box::pin(async move {
            if self.stop_hangs_for.is_some() && job.payload["key"].as_str() == self.stop_hangs_for {
                std::future::pending::<()>().await;
            }
            let state = match &self.pool {
                Some(pool) => sqlx::query_scalar("SELECT state FROM jobs WHERE id = $1")
                    .bind(job.id.as_i64())
                    .fetch_one(pool)
                    .await
                    .unwrap_or(-1),
                None => -1,
            };
            self.stopped.lock().unwrap().push((job.id, state));
        })
    }
    fn on_dead<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            let state: i16 = sqlx::query_scalar("SELECT state FROM jobs WHERE id = $1")
                .bind(job.id.as_i64())
                .fetch_one(&mut *conn)
                .await?;
            if let Some(q) = &self.follow_up {
                let key = job.id.to_string();
                q.enqueue(&mut *conn, job_settled(&key)).await?;
            }
            self.dead
                .lock()
                .unwrap()
                .push((job.id, last_error.to_owned(), state));
            if self.dead_panics {
                panic!("on_dead bug");
            }
            if self.dead_fails {
                return Err(sqlx::Error::InvalidArgument("on_dead refused".to_owned()));
            }
            Ok(())
        })
    }
}

fn job_settled(key: &str) -> NewJob {
    job("test.settled", key)
}
