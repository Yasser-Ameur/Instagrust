#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

//! The devices router mounted as sn-api mounts it, users seeded straight into the database with
//! an identity made by the native sn-mls, and a client that signs with sn-mls.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{Bus, Config, Id, IdGen, Metrics, RateAction, RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_devices::{DeviceChange, Devices};
use sn_graph::Graph;
use sn_hub::Hub;
use tower::ServiceExt;

pub const BODY_LIMIT: usize = 65_536;
pub const ORIGIN: &str = "https://app.example.org";
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub devices: Devices,
    pub limiter: RateLimiter,
    pub hub: Hub,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for Devices {
    fn from_ref(s: &State) -> Devices {
        s.devices.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

impl FromRef<State> for Hub {
    fn from_ref(s: &State) -> Hub {
        s.hub.clone()
    }
}

pub struct App {
    pub db: TestDb,
    pub accounts: Accounts,
    pub devices: Devices,
    pub graph: Graph,
    pub media: sn_media::Media,
    pub hub: Hub,
    pub state: State,
    pub router: Router,
    pub seeds: Arc<IdGen>,
    pub changes: Arc<std::sync::Mutex<Vec<DeviceChange>>>,
    /// The session each device was registered from, which is bound to it.
    pub device_sessions: Arc<std::sync::Mutex<std::collections::HashMap<i64, User>>>,
    _store: TempDir,
}

/// A folder under the system temp directory, removed when dropped.
pub struct TempDir(pub std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static DIRS: AtomicU64 = AtomicU64::new(1);

fn temp_dir() -> TempDir {
    let path = std::env::temp_dir().join(format!(
        "sn-devices-test-{}-{}",
        std::process::id(),
        DIRS.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    TempDir(path)
}

/// Every rule of the production table, raised so that no test meets it by accident.
pub fn open_rules() -> Vec<RateRule> {
    Config::for_tests()
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 10_000_000,
            burst: 1_000_000,
            ..r
        })
        .collect()
}

pub fn app(db: TestDb) -> App {
    app_with_rules(db, &open_rules())
}

/// The open rules with the configured `device` rule, for the rate test.
pub fn device_rule_only() -> Vec<RateRule> {
    configured_rule_only(RateAction::Device)
}

/// The open rules with the configured rule of `action`.
pub fn configured_rule_only(action: RateAction) -> Vec<RateRule> {
    let configured = Config::for_tests().limits;
    open_rules()
        .into_iter()
        .map(|r| {
            if r.action == action {
                configured
                    .iter()
                    .find(|c| c.action == action && c.key == r.key)
                    .cloned()
                    .unwrap()
            } else {
                r
            }
        })
        .collect()
}

/// One run of `devices.gc`.
pub async fn run_gc(app: &App) {
    let handlers = app.devices.handlers();
    let gc = handlers
        .iter()
        .find(|h| h.kind() == "devices.gc")
        .expect("devices.gc");
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: "devices.gc".to_owned(),
        payload: serde_json::json!({}),
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    gc.run(&job).await.unwrap();
}

pub fn app_with_rules(db: TestDb, rules: &[RateRule]) -> App {
    let cfg = Config::for_tests();
    let pool = db.app.clone();
    let limiter = RateLimiter::new(rules);
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let metrics = Metrics::new();
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &cfg.auth,
        limiter.clone(),
        "http://localhost/m/",
        metrics.clone(),
    )
    .unwrap();
    let graph = Graph::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        Bus::new(64),
        &cfg.safety,
        metrics.clone(),
    );
    let dir = temp_dir();
    let store = Arc::new(sn_store::FsStore::open(&dir.0).unwrap());
    let keys = Arc::new(sn_store::KeyDeriver::load_or_create(&dir.0.join("blob.key")).unwrap());
    let jobs = sn_jobs::JobQueue::new(pool.clone(), ids.clone(), metrics.clone());
    let media = sn_media::Media::new(
        pool.clone(),
        store,
        keys,
        jobs,
        ids.clone(),
        &cfg.media,
        "http://localhost/m/",
        metrics.clone(),
    );
    let hub = Hub::new(
        metrics.clone(),
        ORIGIN,
        Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
        sn_hub::HubConfig::default(),
    );
    let devices = Devices::new(
        pool,
        ids,
        accounts.clone(),
        graph.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        metrics,
    );
    let changes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = changes.clone();
    devices.set_on_device_change(Arc::new(move |change| {
        seen.lock().unwrap().push(change);
        Box::pin(async {})
    }));
    let state = State {
        accounts: accounts.clone(),
        devices: devices.clone(),
        limiter,
        hub: hub.clone(),
    };
    let router = mount(&state, Router::new());
    App {
        db,
        accounts,
        devices,
        graph,
        media,
        hub,
        state,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
        changes,
        device_sessions: Arc::default(),
        _store: dir,
    }
}

/// The devices router, and `extra` beside it, as sn-api mounts them: under /api/v1, behind the
/// body limit and the session middleware.
pub fn mount(state: &State, extra: Router<State>) -> Router {
    Router::new()
        .nest("/api/v1", sn_devices::router::<State>().merge(extra))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(state.accounts.clone(), session_layer))
        .with_state(state.clone())
}

/// A seeded user with a live session, and the identity seed only their client knows.
#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub sid: String,
    pub session_id: i64,
    pub seed: Vec<u8>,
    pub key: Vec<u8>,
}

impl User {
    pub fn id(&self) -> Id {
        Id::from_i64(self.id)
    }
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

fn token() -> String {
    format!("dev{:040}", TOKENS.fetch_add(1, Ordering::Relaxed))
}

/// A fresh identity from the native sn-mls: (seed, public key).
pub fn identity() -> (Vec<u8>, Vec<u8>) {
    let v: Value = serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
    (
        STANDARD.decode(v["seed"].as_str().unwrap()).unwrap(),
        STANDARD.decode(v["public"].as_str().unwrap()).unwrap(),
    )
}

pub async fn seed(app: &App, name: &str) -> User {
    seed_aged(app, name, 1).await
}

/// A user whose session was created `session_hours` ago.
pub async fn seed_aged(app: &App, name: &str, session_hours: i32) -> User {
    let pool = &app.db.owner;
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, restricted, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, false, true, current_date - 3650, 0, false, 1, 2, 1, \
         now() - interval '40 days')",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    let (seed, key) = identity();
    sqlx::query(
        "INSERT INTO identities (user_id, identity_key, escrow, escrow_salt) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(&key)
    .bind(vec![7u8; 48])
    .bind(vec![9u8; 16])
    .execute(pool)
    .await
    .unwrap();
    let sid = token();
    let session_id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at, created_at, rotated_at) \
         VALUES ($1, $2, $3, now() + interval '30 days', now() - make_interval(hours => $4), now())",
    )
    .bind(session_id)
    .bind(id)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .bind(session_hours)
    .execute(pool)
    .await
    .unwrap();
    User {
        id,
        sid,
        session_id,
        seed,
        key,
    }
}

/// Another live session of the same user.
pub async fn second_session(app: &App, user: &User) -> User {
    let sid = token();
    let session_id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
         VALUES ($1, $2, $3, now() + interval '30 days')",
    )
    .bind(session_id)
    .bind(user.id)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    User {
        sid,
        session_id,
        ..user.clone()
    }
}

/// A passkey step up on the user's session, as `POST /me/step-up/passkey/finish` records it.
pub async fn step_up(app: &App, user: &User) {
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE id = $1")
        .bind(user.session_id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn exec(app: &App, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn scalar(app: &App, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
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

pub async fn call(app: &App, method: &str, path: &str, body: Option<Value>, who: &User) -> Resp {
    send(
        &app.router,
        request(
            method,
            &format!("/api/v1{path}"),
            body.as_ref(),
            Some(&who.sid),
        ),
    )
    .await
}

/// A device key pair from the native sn-mls: (opaque key pair, 32 byte public key).
pub fn device_key() -> (Vec<u8>, Vec<u8>) {
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let public = sn_mls::signature_public_key(&pair).unwrap();
    (pair, public)
}

pub fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// Registers a device from a new session of `user`, as a device signing in and registering
/// does; that session is bound to the device and kept for it.
pub async fn register(app: &App, user: &User, name: &str, public: &[u8]) -> Resp {
    let session = second_session(app, user).await;
    let r = register_as(app, &session, name, public).await;
    if r.status == 201 {
        let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
        app.device_sessions.lock().unwrap().insert(id, session);
    }
    r
}

/// `POST /devices` from exactly this session.
pub async fn register_as(app: &App, session: &User, name: &str, public: &[u8]) -> Resp {
    call(
        app,
        "POST",
        "/devices",
        Some(json!({ "name": name, "signature_key": STANDARD.encode(public) })),
        session,
    )
    .await
}

/// The session bound to `device` when it is one of `user`'s, else `user`'s own session.
pub fn session_for(app: &App, user: &User, device: i64) -> User {
    app.device_sessions
        .lock()
        .unwrap()
        .get(&device)
        .filter(|s| s.id == user.id)
        .cloned()
        .unwrap_or_else(|| user.clone())
}

/// `DELETE /me/devices/{device}` from the device's own session.
pub async fn revoke(app: &App, user: &User, device: i64) -> Resp {
    let session = session_for(app, user, device);
    call(
        app,
        "DELETE",
        &format!("/me/devices/{device}"),
        None,
        &session,
    )
    .await
}

/// `POST /me/identity/rotate` from the session of `device`, stepped up first.
pub async fn rotate_from(app: &App, user: &User, device: i64, body: Value) -> Resp {
    let session = session_for(app, user, device);
    step_up(app, &session).await;
    call(app, "POST", "/me/identity/rotate", Some(body), &session).await
}

/// A certificate signed by `seed` with sn-mls.
pub fn sign(
    seed: &[u8],
    user: i64,
    device: i64,
    public: &[u8],
    issued: i64,
    expires: i64,
) -> Vec<u8> {
    sn_mls::sign_device_certificate(
        seed,
        &user.to_string(),
        &device.to_string(),
        public,
        issued,
        expires,
    )
    .unwrap()
}

/// `PUT /devices/{device}/certificate` from the device's own session.
pub async fn put_certificate(
    app: &App,
    who: &User,
    device: i64,
    seq: i64,
    issued: i64,
    expires: i64,
    certificate: &[u8],
) -> Resp {
    let session = session_for(app, who, device);
    put_certificate_as(app, &session, device, seq, issued, expires, certificate).await
}

/// `PUT /devices/{device}/certificate` from exactly this session.
pub async fn put_certificate_as(
    app: &App,
    who: &User,
    device: i64,
    seq: i64,
    issued: i64,
    expires: i64,
    certificate: &[u8],
) -> Resp {
    call(
        app,
        "PUT",
        &format!("/devices/{device}/certificate"),
        Some(json!({
            "identity_seq": seq,
            "issued_at_ms": issued,
            "expires_at_ms": expires,
            "certificate": STANDARD.encode(certificate),
        })),
        who,
    )
    .await
}

/// A device of `user`, registered and certified with the user's seed for 14 days: (id, public).
pub async fn active_device(app: &App, user: &User, name: &str) -> (i64, Vec<u8>) {
    let (id, _, public) = active_device_keyed(app, user, name).await;
    (id, public)
}

/// `active_device` with the device's key pair as well: (id, key pair, public).
pub async fn active_device_keyed(app: &App, user: &User, name: &str) -> (i64, Vec<u8>, Vec<u8>) {
    let (pair, public) = device_key();
    let r = register(app, user, name, &public).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let seq = identity_seq(app, user).await;
    let issued = now_ms();
    let cert = sign(
        &user.seed,
        user.id,
        id,
        &public,
        issued,
        issued + 14 * DAY_MS,
    );
    let r = put_certificate(app, user, id, seq, issued, issued + 14 * DAY_MS, &cert).await;
    assert_eq!(r.status, 200, "{}", r.body);
    (id, pair, public)
}

pub async fn identity_seq(app: &App, user: &User) -> i64 {
    scalar(
        app,
        &format!("SELECT seq FROM identities WHERE user_id = {}", user.id),
    )
    .await
}

/// What a rotation request carries, made by the native client: a new identity, the hand-over
/// signed with the old seed, and certificates under the new key for `keep`.
pub struct Rotation {
    pub new_seed: Vec<u8>,
    pub new_key: Vec<u8>,
    pub body: Value,
}

pub fn rotation(
    user: &User,
    old_seed: &[u8],
    new_seq: i64,
    _caller: i64,
    keep: &[(i64, Vec<u8>)],
) -> Rotation {
    let (new_seed, new_key) = identity();
    let signature =
        sn_mls::sign_rotation(old_seed, &user.id.to_string(), new_seq, &new_key).unwrap();
    let recovery = sn_mls::recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let escrow: Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(&new_seed, &recovery).unwrap()).unwrap();
    let issued = now_ms();
    let certificates: Vec<Value> = keep
        .iter()
        .map(|(id, public)| {
            json!({
                "device_id": id.to_string(),
                "issued_at_ms": issued,
                "expires_at_ms": issued + 14 * DAY_MS,
                "certificate": STANDARD.encode(sign(&new_seed, user.id, *id, public, issued, issued + 14 * DAY_MS)),
            })
        })
        .collect();
    let body = json!({
        "new_identity": {
            "identity_key": STANDARD.encode(&new_key),
            "escrow": escrow["escrow"],
            "escrow_salt": escrow["escrow_salt"],
        },
        "new_seq": new_seq,
        "rotation_signature": STANDARD.encode(signature),
        "certificates": certificates,
        "password": null,
    });
    Rotation {
        new_seed,
        new_key,
        body,
    }
}

/// A fresh identity upload for a reset: (seed, body field).
pub fn new_identity_upload() -> (Vec<u8>, Value) {
    let (seed, key) = identity();
    let recovery = sn_mls::recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let escrow: Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(&seed, &recovery).unwrap()).unwrap();
    (
        seed,
        json!({
            "identity_key": STANDARD.encode(&key),
            "escrow": escrow["escrow"],
            "escrow_salt": escrow["escrow_salt"],
        }),
    )
}

/// Everything about a user's identity and devices, to show a refusal changed nothing.
pub async fn snapshot(app: &App, user: &User) -> String {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT row_to_json(x)::text FROM ( \
           SELECT 'identity' AS t, encode(identity_key, 'hex') AS k, seq, rotation_due, \
                  reset_at::text AS r, encode(coalesce(rotation_signature, ''), 'hex') AS s, \
                  NULL::bigint AS id, NULL::text AS c FROM identities WHERE user_id = $1 \
           UNION ALL \
           SELECT 'device', encode(signature_key, 'hex'), identity_seq, revoked_at IS NOT NULL, \
                  certified_at::text, encode(coalesce(certificate, ''), 'hex'), id, \
                  issued_at_ms::text || '/' || expires_at_ms::text \
           FROM devices WHERE user_id = $1 \
           UNION ALL \
           SELECT 'audit', action, NULL, NULL, NULL, NULL, id, NULL FROM audit_log \
           WHERE object_id = $1 ORDER BY 1, 7) x",
    )
    .bind(user.id)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    rows.into_iter().map(|r| r.0).collect::<Vec<_>>().join("\n")
}

pub async fn deadlocks(app: &App) -> i64 {
    sqlx::query_scalar("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// How many database tests of one test binary run at once.
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

pub async fn db_slot_alone() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire_many(3).await.unwrap()
}

/// A reset body for `user` aimed at the identity seq the user holds now (DECISIONS Revision 46).
pub async fn reset_body(app: &App, user: &User, upload: Value, code: Option<&str>) -> Value {
    serde_json::json!({
        "new_identity": upload,
        "password": null,
        "recovery_code": code,
        "expected_seq": identity_seq(app, user).await,
        "user_id": user.id.to_string(),
    })
}

type Statements = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

tokio::task_local! {
    static STATEMENTS: Statements;
}

/// The statements sqlx runs while `f` runs in this task, each with its parameters taken out.
///
/// One global subscriber is installed once and hands each event to the task that raised it. A
/// subscriber set per thread is not enough: tracing caches per call site whether anyone listens,
/// and a test on another thread could cache "nobody" for the sqlx call site while this one was
/// listening, so the capture would see no statement.
pub async fn statements_of<F: std::future::Future<Output = Resp>>(f: F) -> (Resp, Vec<String>) {
    use tracing_subscriber::layer::SubscriberExt as _;
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    struct Capture;
    struct Field(Option<String>);
    impl tracing::field::Visit for Field {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "db.statement" {
                self.0 = Some(format!("{value:?}"));
            }
        }
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "db.statement" {
                self.0 = Some(value.to_owned());
            }
        }
    }
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if event.metadata().target() == "sqlx::query" {
                let mut field = Field(None);
                event.record(&mut field);
                let statement = field.0.unwrap_or_else(|| "?".to_owned());
                // An event outside any capture belongs to no test and is dropped.
                let _ = STATEMENTS.try_with(|seen| seen.lock().unwrap().push(statement));
            }
        }
    }
    INSTALLED.call_once(|| {
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Capture))
            .expect("no other global subscriber in this test binary");
    });
    let seen = Statements::default();
    let r = STATEMENTS.scope(seen.clone(), f).await;
    let seen = seen.lock().unwrap().clone();
    (r, seen)
}
