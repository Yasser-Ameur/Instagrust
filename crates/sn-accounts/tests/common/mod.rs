#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::net::SocketAddr;
use std::process::{Command, Output};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{
    AuthConfig, Config, IdGen, RateAction, RateKeyKind, RateLimiter, RateRule, SignupMode,
};
use sn_db::testing::TestDb;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

/// The body cap sn-api mounts in front of every route (DESIGN 4.4.1, `http.max_json_body_bytes`).
pub const BODY_LIMIT: usize = 65_536;

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

pub struct App {
    pub db: TestDb,
    pub accounts: Accounts,
    pub router: Router,
    pub metrics: sn_core::Metrics,
}

/// The production auth settings of `deploy/config.example.toml`, with sign up open.
pub fn auth_cfg() -> AuthConfig {
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    cfg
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
            per_hour: 1_000_000,
            burst: 100_000,
            ..r
        })
        .collect()
}

pub fn ids() -> Arc<IdGen> {
    Arc::new(IdGen::new(1000).unwrap())
}

/// The accounts router mounted as sn-api mounts it: under /api/v1, behind the body limit and the
/// session middleware, with the database pool of the application role.
pub fn mount(accounts: &Accounts, limiter: RateLimiter, extra: Router<State>) -> Router {
    Router::new()
        .nest("/api/v1", sn_accounts::router::<State>().merge(extra))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts: accounts.clone(),
            limiter,
        })
}

pub fn app_with(db: TestDb, cfg: &AuthConfig, rules: &[RateRule]) -> App {
    let limiter = RateLimiter::new(rules);
    let metrics = sn_core::Metrics::new();
    let accounts = Accounts::new(
        db.app.clone(),
        ids(),
        cfg,
        limiter.clone(),
        "http://localhost/m/",
        metrics.clone(),
    )
    .unwrap();
    let router = mount(&accounts, limiter, Router::new());
    App {
        db,
        accounts,
        router,
        metrics,
    }
}

pub fn app(db: TestDb) -> App {
    app_with(db, &auth_cfg(), &open_rules())
}

pub struct Resp {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Resp {
    /// The value of the `sid` cookie this response sets, if any.
    pub fn sid(&self) -> Option<String> {
        self.set_cookies().into_iter().find_map(|c| {
            c.strip_prefix("sid=")
                .map(|v| v.split(';').next().unwrap_or("").to_owned())
        })
    }
    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

pub fn peer(n: u32) -> SocketAddr {
    let [a, b, c, d] = (0x0a00_0000u32 + n).to_be_bytes();
    SocketAddr::from(([a, b, c, d], 40_000))
}

/// A request from `peer(1)` unless the caller sets another address with `from`.
pub fn request(method: &str, path: &str, body: Option<&Value>, sid: Option<&str>) -> Request<Body> {
    from(method, path, body, sid, peer(1))
}

pub fn from(
    method: &str,
    path: &str,
    body: Option<&Value>,
    sid: Option<&str>,
    addr: SocketAddr,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("theme=dark; sid={sid}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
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

pub fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn identity() -> Value {
    json!({
        "identity_key": b64(&[7u8; 32]),
        "escrow": b64(&[9u8; 48]),
        "escrow_salt": b64(&[5u8; 16]),
    })
}

pub const PASSWORD: &str = "correct horse battery staple";

pub fn signup_body(username: &str, birth_month: &str) -> Value {
    json!({
        "username": username,
        "password": PASSWORD,
        "birth_month": birth_month,
        "terms_version": 1,
        "invite_code": null,
        "identity": identity(),
    })
}

pub const ADULT_MONTH: &str = "1990-05";

/// Signs up `username` as an adult and returns the session token.
pub async fn signup(app: &App, username: &str) -> String {
    signup_born(app, username, ADULT_MONTH).await
}

pub async fn signup_born(app: &App, username: &str, birth_month: &str) -> String {
    let resp = send(
        &app.router,
        request(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&signup_body(username, birth_month)),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    resp.sid().unwrap()
}

pub fn today() -> time::Date {
    time::OffsetDateTime::now_utc().date()
}

/// The birth month `years` years and `months` months before this month, as YYYY-MM.
pub fn month_ago(years: i32, months: i32) -> String {
    let t = today();
    let total = t.year() * 12 + (i32::from(u8::from(t.month())) - 1) - years * 12 - months;
    format!(
        "{:04}-{:02}",
        total.div_euclid(12),
        total.rem_euclid(12) + 1
    )
}

pub fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

/// A recovery code as stored: SHA-256 over the domain tag, the user id (8 bytes big endian) and
/// the code without separators, uppercased.
pub fn recovery_hash(uid: i64, code: &str) -> Vec<u8> {
    let mut input = b"sn-recovery-code-v1".to_vec();
    input.extend_from_slice(&uid.to_be_bytes());
    input.extend_from_slice(code.replace(['-', ' '], "").to_uppercase().as_bytes());
    sha256(&input)
}

pub async fn count(app: &App, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// Rows in every table sign up writes.
pub async fn written(app: &App) -> i64 {
    let mut total = 0;
    for t in [
        "users",
        "password_credentials",
        "identities",
        "recovery_codes",
        "sessions",
        "audit_log",
    ] {
        total += count(app, t).await;
    }
    total
}

pub async fn user_id(app: &App, username: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM users WHERE username_lower = lower($1)")
        .bind(username)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

pub fn rate_rule(action: RateAction, key: RateKeyKind, per_hour: u32, burst: u32) -> RateRule {
    RateRule {
        action,
        key,
        per_hour,
        burst,
    }
}

// Child processes, for tests that capture every log line of a process.

/// Runs this test binary again with only the ignored helper `test` selected.
pub fn child(test: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        test,
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("SN_ACCOUNTS_CHILD", test);
    cmd
}

pub fn is_child(test: &str) -> bool {
    std::env::var("SN_ACCOUNTS_CHILD").as_deref() == Ok(test)
}

pub fn describe(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[derive(Clone, Default)]
pub struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

/// Captures every event at TRACE and above for the rest of the process.
pub fn capture_logs() -> Captured {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    captured
}

// Measurements.

/// The password every test login role has (sn-db's test procedure).
pub const TEST_ROLE_PASSWORD: &str = "snd_test";

pub fn summary(name: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let n = samples.len();
    let at = |q: usize| samples[(n * q / 100).min(n - 1)];
    println!(
        "{name}: n={n} p50={:.2} ms p99={:.2} ms max={:.2} ms",
        at(50).as_secs_f64() * 1e3,
        at(99).as_secs_f64() * 1e3,
        samples[n - 1].as_secs_f64() * 1e3
    );
}

/// The accounts router on an application role pool of `connections` connections.
pub async fn router_with_pool(db_name: &str, connections: u32) -> Router {
    router_with_plan_mode(db_name, connections, None).await
}

/// The same, with every connection set to `SET plan_cache_mode = <mode>` (`force_custom_plan`
/// or `force_generic_plan`) when given.
pub async fn router_with_plan_mode(
    db_name: &str,
    connections: u32,
    plan_mode: Option<&'static str>,
) -> Router {
    let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    let options = PgConnectOptions::from_str(&url)
        .unwrap()
        .username("snd_app_test")
        .password(TEST_ROLE_PASSWORD)
        .database(db_name);
    let set_mode: Option<&'static str> = plan_mode.map(|mode| match mode {
        "force_generic_plan" => "SET plan_cache_mode = force_generic_plan",
        _ => "SET plan_cache_mode = force_custom_plan",
    });
    let pool = PgPoolOptions::new()
        .max_connections(connections)
        .min_connections(connections)
        .after_connect(move |conn, _| {
            Box::pin(async move {
                if let Some(sql) = set_mode {
                    sqlx::query(sql).execute(conn).await?;
                }
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .unwrap();
    let limiter = RateLimiter::new(&open_rules());
    let accounts = Accounts::new(
        pool,
        ids(),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    mount(&accounts, limiter, Router::new())
}
