#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, and each test file uses some of them"
)]

//! The assembled application on one test database, called in process with the address of a
//! peer: what the wiring tests share.

pub mod chat;
pub mod logs;
pub mod ws;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, header};
use base64::Engine as _;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_api::{App, Built};
use sn_core::{Config, RateRule, SignupMode};
use sn_db::testing::TestDb;
use tower::ServiceExt;

pub const ORIGIN: &str = "https://app.test";
pub const PASSWORD: &str = "correct horse battery staple";

/// One database at a time in a test binary, so a run stays far under the server's connections.
static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub struct Env {
    pub db: TestDb,
    pub built: Built,
    pub root: PathBuf,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

pub fn config(root: &Path) -> Config {
    let mut cfg = Config::for_tests();
    cfg.http.public_origin = ORIGIN.to_owned();
    cfg.storage.root = root.to_path_buf();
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

impl Env {
    pub async fn new(label: &str) -> Option<Env> {
        Env::with(label, |_| {}).await
    }

    pub async fn with(label: &str, change: impl FnOnce(&mut Config)) -> Option<Env> {
        let slot = SLOT.acquire().await.unwrap();
        let db = sn_db::testing::test_db(&format!("sn-server/mounted/{label}")).await?;
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("sn-server")
            .join(format!("{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut cfg = config(&root);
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

    pub async fn finish(self) {
        let _ = self.built.shutdown.send(true);
        for task in self.built.background {
            task.await.unwrap();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }

    pub async fn scalar(&self, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.db.owner)
            .await
            .unwrap()
    }

    pub async fn exec(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.db.owner)
            .await
            .unwrap();
    }
}

pub struct Resp {
    pub status: u16,
    pub body: Value,
    pub raw: Vec<u8>,
    pub sid: Option<String>,
}

pub const LOOPBACK: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 40_000);

/// One request as the browser on ORIGIN sends it, from `peer`.
pub async fn call_from(
    app: &App,
    peer: SocketAddr,
    method: &str,
    path: &str,
    sid: Option<&str>,
    headers: &[(&str, &str)],
    body: Body,
) -> Resp {
    let mut builder = Request::builder().method(method).uri(path);
    if method != "GET" {
        builder = builder.header(header::ORIGIN, ORIGIN);
    }
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("sid={sid}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut req = builder.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    let resp = app.clone().into_service().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let sid = resp
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .find_map(|c| {
            c.to_str()
                .unwrap()
                .strip_prefix("sid=")
                .map(|v| v.split(';').next().unwrap_or("").to_owned())
        });
    let raw = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    Resp {
        status,
        body,
        raw,
        sid,
    }
}

/// A request with a JSON body (when given) from the loopback peer.
pub async fn call(
    app: &App,
    method: &str,
    path: &str,
    sid: Option<&str>,
    body: Option<Value>,
) -> Resp {
    let (headers, body): (&[(&str, &str)], Body) = match body {
        Some(v) => (
            &[("content-type", "application/json")],
            Body::from(v.to_string()),
        ),
        None => (&[], Body::empty()),
    };
    call_from(app, LOOPBACK, method, path, sid, headers, body).await
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Signs up `username`; the session token.
pub async fn signup(app: &App, username: &str) -> String {
    let body = json!({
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
    });
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(body),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    resp.sid.unwrap()
}

impl Env {
    /// The id of `username`.
    pub async fn id_of(&self, username: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
            .bind(username)
            .fetch_one(&self.db.owner)
            .await
            .unwrap()
    }
}

/// Signs `username` in again, a new session.
pub async fn login(app: &App, username: &str) -> Resp {
    call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(json!({"username": username, "password": PASSWORD})),
    )
    .await
}
