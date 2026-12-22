#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{Bus, Config, Id, IdGen, Metrics, RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_graph::Graph;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

pub const BODY_LIMIT: usize = 65_536;

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub graph: Graph,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for Graph {
    fn from_ref(s: &State) -> Graph {
        s.graph.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

pub struct App {
    pub metrics: Metrics,
    pub db: TestDb,
    pub accounts: Accounts,
    pub graph: Graph,
    pub bus: Bus,
    pub router: Router,
    pub seeds: Arc<IdGen>,
}

/// The production rate table.
pub fn real_rules() -> Vec<RateRule> {
    Config::for_tests().limits
}

/// Every rule of the production table, raised so that no test meets it by accident.
pub fn open_rules() -> Vec<RateRule> {
    real_rules()
        .into_iter()
        .map(|r| RateRule {
            per_hour: 10_000_000,
            burst: 1_000_000,
            ..r
        })
        .collect()
}

/// The graph router mounted as sn-api mounts it: under /api/v1, behind the body limit and the
/// session middleware.
pub fn mount(accounts: &Accounts, graph: &Graph, limiter: RateLimiter) -> Router {
    Router::new()
        .nest("/api/v1", sn_graph::router::<State>())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts: accounts.clone(),
            graph: graph.clone(),
            limiter,
        })
}

pub fn build(pool: sqlx::PgPool, rules: &[RateRule]) -> (Accounts, Graph, Bus, Router) {
    build_with(pool, rules, Metrics::new())
}

/// `build` with the metrics registry given, so a test can read the graph's counters.
pub fn build_with(
    pool: sqlx::PgPool,
    rules: &[RateRule],
    metrics: Metrics,
) -> (Accounts, Graph, Bus, Router) {
    let limiter = RateLimiter::new(rules);
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &Config::for_tests().auth,
        limiter.clone(),
        "http://localhost/m/",
        Metrics::new(),
    )
    .unwrap();
    let bus = Bus::new(1024);
    let graph = Graph::new(
        pool,
        ids,
        accounts.clone(),
        bus.clone(),
        &Config::for_tests().safety,
        metrics,
    );
    let router = mount(&accounts, &graph, limiter);
    (accounts, graph, bus, router)
}

pub fn app_with(db: TestDb, rules: &[RateRule]) -> App {
    let metrics = Metrics::new();
    let (accounts, graph, bus, router) = build_with(db.app.clone(), rules, metrics.clone());
    App {
        metrics,
        db,
        accounts,
        graph,
        bus,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
    }
}

pub fn app(db: TestDb) -> App {
    app_with(db, &open_rules())
}

/// A seeded user and the cookie token of a live session of theirs.
#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub sid: String,
    pub name: String,
}

impl User {
    pub fn id(&self) -> Id {
        Id::from_i64(self.id)
    }
}

#[derive(Clone, Copy)]
pub struct Opts {
    pub private: bool,
    pub minor: bool,
    /// 0 active, 1 suspended, 2 pending deletion.
    pub state: i16,
    pub restricted: bool,
    pub age_hours: i32,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            private: false,
            minor: false,
            state: 0,
            restricted: false,
            age_hours: 24 * 30,
        }
    }
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

/// A session token of the shape the session layer accepts: 43 characters of base64url.
fn token() -> String {
    format!("tok{:040}", TOKENS.fetch_add(1, Ordering::Relaxed))
}

pub async fn seed(app: &App, name: &str) -> User {
    seed_with(app, name, Opts::default()).await
}

/// Inserts a user and a live session straight into the database, which skips the cost of
/// password hashing that sign up would add to every test.
pub async fn seed_with(app: &App, name: &str, o: Opts) -> User {
    seed_in(&app.db.owner, &app.seeds, name, o).await
}

pub async fn seed_in(pool: &sqlx::PgPool, ids: &IdGen, name: &str, o: Opts) -> User {
    let id = ids.next_id().unwrap().as_i64();
    let adult_from = if o.minor {
        "(current_date + 365)"
    } else {
        "(current_date - 3650)"
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, restricted, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, $3, true, {adult_from}, $4, $5, 1, 2, 1, \
         now() - make_interval(hours => $6))"
    )))
    .bind(id)
    .bind(name)
    .bind(o.private)
    .bind(o.state)
    .bind(o.restricted)
    .bind(o.age_hours)
    .execute(pool)
    .await
    .unwrap();
    let sid = token();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
         VALUES ($1, $2, $3, now() + interval '30 days')",
    )
    .bind(ids.next_id().unwrap().as_i64())
    .bind(id)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(pool)
    .await
    .unwrap();
    User {
        id,
        sid,
        name: name.to_owned(),
    }
}

/// Runs one or more statements as the owner role.
pub async fn exec(app: &App, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn block(app: &App, blocker: &User, blocked: &User) {
    sqlx::query("INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)")
        .bind(blocker.id)
        .bind(blocked.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn mute(app: &App, muter: &User, muted: &User) {
    sqlx::query("INSERT INTO mutes (muter_id, muted_id) VALUES ($1, $2)")
        .bind(muter.id)
        .bind(muted.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

/// A follow row written straight into the database, with the counters left alone.
pub async fn follow_row(app: &App, follower: &User, followee: &User) {
    sqlx::query("INSERT INTO follows (follower_id, followee_id) VALUES ($1, $2)")
        .bind(follower.id)
        .bind(followee.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn scalar_i64(app: &App, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

pub async fn counters(app: &App, user: i64) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT coalesce(max(post_count), 0), coalesce(max(follower_count), 0), \
         coalesce(max(following_count), 0) FROM user_counters WHERE user_id = $1",
    )
    .bind(user)
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

pub struct Resp {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Resp {
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    /// The usernames of a list of UserBrief values, or of a Page of them.
    pub fn names(&self) -> Vec<String> {
        let list = if self.body.is_array() {
            &self.body
        } else {
            &self.body["items"]
        };
        list.as_array()
            .unwrap_or_else(|| panic!("not a list: {}", self.body))
            .iter()
            .map(|b| b["username"].as_str().unwrap().to_owned())
            .collect()
    }
}

pub fn request(method: &str, path: &str, body: Option<&Value>, sid: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("sid={sid}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(body).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 40_000))));
    req
}

pub async fn send(router: &Router, req: Request<Body>) -> Resp {
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Resp {
        status,
        headers,
        body,
    }
}

pub async fn get(app: &App, path: &str, who: &User) -> Resp {
    send(&app.router, request("GET", path, None, Some(&who.sid))).await
}

pub async fn follow(app: &App, who: &User, target: &User) -> Resp {
    put_follow(&app.router, who, target.id).await
}

pub async fn put_follow(router: &Router, who: &User, target: i64) -> Resp {
    send(
        router,
        request(
            "PUT",
            &format!("/api/v1/users/{target}/follow"),
            Some(&serde_json::json!({})),
            Some(&who.sid),
        ),
    )
    .await
}

pub async fn unfollow(app: &App, who: &User, target: &User) -> Resp {
    delete_follow(&app.router, who, target.id).await
}

pub async fn delete_follow(router: &Router, who: &User, target: i64) -> Resp {
    send(
        router,
        request(
            "DELETE",
            &format!("/api/v1/users/{target}/follow"),
            None,
            Some(&who.sid),
        ),
    )
    .await
}

/// Every event published since the last call.
pub fn drain(
    rx: &mut tokio::sync::broadcast::Receiver<sn_core::SocialEvent>,
) -> Vec<sn_core::SocialEvent> {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(ev) => out.push(ev),
            Err(TryRecvError::Empty | TryRecvError::Closed) => return out,
            Err(TryRecvError::Lagged(n)) => panic!("lagged by {n}"),
        }
    }
}

/// A request of `who` to `path` with `{}` as its body for PUT and POST and none otherwise.
pub async fn call(router: &Router, method: &str, path: &str, who: &User) -> Resp {
    let body = serde_json::json!({});
    let body = matches!(method, "PUT" | "POST").then_some(&body);
    send(router, request(method, path, body, Some(&who.sid))).await
}

pub async fn deadlocks(app: &App) -> i64 {
    sqlx::query_scalar("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// A pool on the test database as the application role, with `connections` connections and,
/// when given, every connection set to `SET plan_cache_mode = force_generic_plan`.
pub async fn app_pool(db_name: &str, connections: u32, generic: bool) -> sqlx::PgPool {
    let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    let options = PgConnectOptions::from_str(&url)
        .unwrap()
        .username("snd_app_test")
        .password("snd_test")
        .database(db_name);
    PgPoolOptions::new()
        .max_connections(connections)
        .acquire_timeout(Duration::from_secs(60))
        .after_connect(move |conn, _| {
            Box::pin(async move {
                if generic {
                    sqlx::query("SET plan_cache_mode = force_generic_plan")
                        .execute(conn)
                        .await?;
                }
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .unwrap()
}

pub fn summary(name: &str, mut samples: Vec<Duration>) -> String {
    samples.sort_unstable();
    let n = samples.len();
    let at = |q: usize| samples[(n * q / 100).min(n - 1)];
    let line = format!(
        "{name}: n={n} p50={:.3} ms p99={:.3} ms max={:.3} ms",
        at(50).as_secs_f64() * 1e3,
        at(99).as_secs_f64() * 1e3,
        samples[n - 1].as_secs_f64() * 1e3
    );
    println!("{line}");
    line
}

/// The value of a counter series in the registry's rendering, 0 when absent.
pub fn counter(metrics: &Metrics, series: &str) -> u64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(series).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

/// The dense ids of the author's followers in the table, ascending.
pub async fn table_followers(pool: &sqlx::PgPool, author: i64) -> Vec<u32> {
    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT u.dense_id FROM follows f JOIN users u ON u.id = f.follower_id \
         WHERE f.followee_id = $1 ORDER BY 1",
    )
    .bind(author)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|d| u32::try_from(d).unwrap())
        .collect()
}

/// The author's followers as the graph serves them, from its cache when it holds them.
pub async fn served_followers(graph: &Graph, author: i64) -> Vec<u32> {
    graph
        .followers_dense(Id::from_i64(author))
        .await
        .unwrap()
        .iter()
        .collect()
}

/// A seam that, at `point`, notifies `reached` and sleeps `pause` before going on.
pub fn pause_at(
    point: &'static str,
    reached: Arc<tokio::sync::Notify>,
    pause: Duration,
) -> sn_graph::Seam {
    Arc::new(move |p| {
        let reached = reached.clone();
        Box::pin(async move {
            if p == point {
                reached.notify_one();
                tokio::time::sleep(pause).await;
            }
            false
        })
    })
}

/// How many database tests of one test binary run at once, so a suite run holds at most 30
/// connections to the server it shares with other runs.
const DB_TEST_SLOTS: u32 = 3;
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(DB_TEST_SLOTS as usize);

/// A place among the database tests running at once, held for the life of the test.
pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

/// Every place at once, for a test that opens a pool of its own: it runs alone.
pub async fn db_slot_alone() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire_many(DB_TEST_SLOTS).await.unwrap()
}

/// A seam that, the first time it reaches `point`, notifies `reached` and waits for `release`.
pub fn hold_at(
    point: &'static str,
    reached: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> sn_graph::Seam {
    let armed = Arc::new(AtomicBool::new(true));
    Arc::new(move |p| {
        let (reached, release, armed) = (reached.clone(), release.clone(), armed.clone());
        Box::pin(async move {
            if p == point && armed.swap(false, Ordering::SeqCst) {
                reached.notify_one();
                release.notified().await;
            }
            false
        })
    })
}

/// Inserts `n` users with ids from `first`, named `prefix` and the id, each with a live session
/// whose token is `prefix` and the id padded to 43 characters (`bulk_token`).
pub async fn bulk_users(app: &App, first: i64, n: i64, prefix: &str) {
    let width = 43 - prefix.len();
    exec(
        app,
        &format!(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
               feed_mode_default, reels_mode_default, terms_version) \
             SELECT g, '{prefix}' || g, false, true, current_date - 7000, 3, 3, 1 \
             FROM generate_series({first}, {last}) g; \
             INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             SELECT g, g, sha256(convert_to('{prefix}' || lpad(g::text, {width}, '0'), 'UTF8')), \
               now() + interval '1 day' FROM generate_series({first}, {last}) g;",
            last = first + n - 1
        ),
    )
    .await;
}

/// The user `bulk_users` made with id `id`.
pub fn bulk_user(id: i64, prefix: &str) -> User {
    let width = 43 - prefix.len();
    User {
        id,
        sid: format!("{prefix}{id:0width$}"),
        name: format!("{prefix}{id}"),
    }
}
