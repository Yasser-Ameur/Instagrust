#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_api::{App, Built};
use sn_core::{Config, RateRule, SignupMode};
use sn_db::testing::TestDb;
use tower::ServiceExt;

/// The application's origin in the tests' configuration.
pub const ORIGIN: &str = "https://app.test";
pub const FOREIGN: &str = "https://evil.test";

/// One database environment alive at a time in a test process: its test database holds two
/// pools of at most 4 connections and the job queue a heartbeat pool of 2, so a run stays far
/// under the shared server's connection budget.
static ENV_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// A fresh, empty directory under Cargo's scratch directory for integration tests.
pub fn scratch(label: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-api")
        .join(format!("{label}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The example configuration as the tests run it: the test node, every rate rule raised so no
/// test meets one by accident, sign up open, video off so no test starts ffmpeg, the weak
/// sandbox allowed and media served by the server itself from `root`.
pub fn test_config(root: &Path) -> Config {
    let mut cfg = Config::for_tests();
    cfg.http.public_origin = ORIGIN.to_owned();
    cfg.http.dev_serve_media = true;
    cfg.storage.root = root.to_path_buf();
    cfg.storage.public_media_prefix = "http://localhost:8080/m/".to_owned();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.auth.signup_mode = SignupMode::Open;
    cfg.limits = cfg
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 1_000_000,
            burst: 100_000,
            ..r
        })
        .collect();
    cfg
}

/// A pool that never reaches a database: nothing listens on port 1.
pub fn dead_pool() -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap()
}

/// The assembled server on a database of its own.
pub struct Env {
    pub db: TestDb,
    pub built: Built,
    pub root: PathBuf,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

impl Env {
    pub async fn new(label: &str) -> Option<Env> {
        Env::with(label, |_| {}).await
    }

    pub async fn with(label: &str, change: impl FnOnce(&mut Config)) -> Option<Env> {
        let slot = ENV_SLOTS.acquire().await.unwrap();
        let db = sn_db::testing::test_db(label).await?;
        let root = scratch(label);
        let mut cfg = test_config(&root);
        change(&mut cfg);
        let built = sn_api::build(cfg, db.app.clone()).await.unwrap();
        Some(Env {
            db,
            built,
            root,
            _slot: slot,
        })
    }

    pub fn app(&self) -> &App {
        &self.built.app
    }

    /// Stops the background tasks and waits for them.
    pub async fn finish(self) {
        let _ = self.built.shutdown.send(true);
        for task in self.built.background {
            task.await.unwrap();
        }
    }
}

/// The server built on a pool that reaches no database, for the routes that need none.
pub async fn offline(label: &str, change: impl FnOnce(&mut Config)) -> (Built, PathBuf) {
    let root = scratch(label);
    let mut cfg = test_config(&root);
    change(&mut cfg);
    let built = sn_api::build(cfg, dead_pool()).await.unwrap();
    (built, root)
}

pub async fn stop(built: Built) {
    let _ = built.shutdown.send(true);
    for task in built.background {
        task.await.unwrap();
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
    pub fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    }
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    }
    /// The value of the `sid` cookie this response sets, if any.
    pub fn sid(&self) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .find_map(|c| {
                c.to_str()
                    .unwrap()
                    .strip_prefix("sid=")
                    .map(|v| v.split(';').next().unwrap_or("").to_owned())
            })
    }
}

/// A request as a browser on `origin` sends it (None: no Origin header), from a loopback peer
/// that no proxy stands in front of.
pub struct Call<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub origin: Option<&'a str>,
    pub sid: Option<&'a str>,
    pub body: Option<Value>,
    pub headers: Vec<(&'a str, String)>,
}

impl<'a> Call<'a> {
    pub fn new(method: &'a str, path: &'a str) -> Call<'a> {
        Call {
            method,
            path,
            origin: Some(ORIGIN),
            sid: None,
            body: None,
            headers: Vec::new(),
        }
    }
    pub fn origin(mut self, origin: Option<&'a str>) -> Call<'a> {
        self.origin = origin;
        self
    }
    pub fn sid(mut self, sid: &'a str) -> Call<'a> {
        self.sid = Some(sid);
        self
    }
    pub fn json(mut self, body: Value) -> Call<'a> {
        self.body = Some(body);
        self
    }
    pub fn header(mut self, name: &'a str, value: &str) -> Call<'a> {
        self.headers.push((name, value.to_owned()));
        self
    }
    pub async fn send(self, app: &App) -> Resp {
        self.send_to(app.clone().into_service()).await
    }
    /// Sends the call to a service: the application's or the metrics router's.
    pub async fn send_to(self, app: sn_api::AppService) -> Resp {
        let mut builder = Request::builder().method(self.method).uri(self.path);
        if let Some(origin) = self.origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        if let Some(sid) = self.sid {
            builder = builder.header(header::COOKIE, format!("sid={sid}"));
        }
        for (name, value) in &self.headers {
            builder = builder.header(*name, value.as_str());
        }
        let body = match self.body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(body).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 40_000))));
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        Resp {
            status,
            headers,
            bytes,
        }
    }
}

pub const PASSWORD: &str = "correct horse battery staple";

pub fn signup_body(username: &str) -> Value {
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({
        "username": username,
        "password": PASSWORD,
        "birth_month": "1990-05",
        "terms_version": 1,
        "invite_code": null,
        "identity": {
            "identity_key": b64(&[7u8; 32]),
            "escrow": b64(&[9u8; 48]),
            "escrow_salt": b64(&[5u8; 16]),
        },
    })
}

/// Signs up `username` and returns the session token.
pub async fn signup(app: &App, username: &str) -> String {
    let resp = Call::new("POST", "/api/v1/auth/signup/password")
        .json(signup_body(username))
        .send(app)
        .await;
    assert_eq!(resp.status, 201, "{}", resp.text());
    resp.sid().unwrap()
}

/// The session row of a token, as `(token_hash, rotated_at, last_seen_at, ended_at)` rendered
/// as text, so two readings compare whole.
pub async fn session_row(db: &TestDb, sid: &str) -> (Vec<u8>, String, String, Option<String>) {
    use sha2::Digest as _;
    let hash = sha2::Sha256::digest(sid.as_bytes()).to_vec();
    sqlx::query_as(
        "SELECT token_hash, rotated_at::text, last_seen_at::text, ended_at::text \
         FROM sessions WHERE token_hash = $1 OR prev_token_hash = $1",
    )
    .bind(hash)
    .fetch_one(&db.owner)
    .await
    .unwrap()
}

/// Moves the session of `sid` back so the next request through the session layer rotates its
/// token and records the visit.
pub async fn age_session(db: &TestDb, sid: &str) {
    use sha2::Digest as _;
    let hash = sha2::Sha256::digest(sid.as_bytes()).to_vec();
    let n = sqlx::query(
        "UPDATE sessions SET rotated_at = now() - interval '25 hours', \
         last_seen_at = now() - interval '10 minutes', created_at = now() - interval '2 days' \
         WHERE token_hash = $1",
    )
    .bind(hash)
    .execute(&db.owner)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(n, 1);
}
