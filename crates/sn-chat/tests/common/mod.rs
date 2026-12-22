#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

//! The chat router mounted as sn-api will mount it, beside the devices router, with users
//! seeded straight into the database and devices registered and certified through the real
//! routes by the native sn-mls client. The device change hook only records what sn-devices
//! tells; a test hands the record to `Chat::on_device_change` with `App::deliver`, or leaves it
//! undelivered to stand for a hook lost in a crash.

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
use sn_chat::Chat;
use sn_core::{Bus, Config, Id, IdGen, Metrics, RateAction, RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_devices::{DeviceChange, Devices};
use sn_graph::Graph;
use sn_hub::Hub;
use tower::ServiceExt;

/// The body limit sn-api sets on the messages route (`chat.message_body_limit_bytes`); the
/// other routes of the harness take it too.
pub const BODY_LIMIT: usize = 2 * 1024 * 1024;
pub const ORIGIN: &str = "https://app.example.org";
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub devices: Devices,
    pub chat: Chat,
    pub limiter: RateLimiter,
    pub hub: Hub,
    pub media: sn_media::Media,
}

impl FromRef<State> for sn_media::Media {
    fn from_ref(s: &State) -> sn_media::Media {
        s.media.clone()
    }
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

impl FromRef<State> for Chat {
    fn from_ref(s: &State) -> Chat {
        s.chat.clone()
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
    pub chat: Chat,
    pub hub: Hub,
    pub media: sn_media::Media,
    pub router: Router,
    pub seeds: Arc<IdGen>,
    /// What sn-devices told the hook, not yet given to chat.
    pub changes: Arc<std::sync::Mutex<Vec<DeviceChange>>>,
    /// The session each device was registered from, which is bound to it.
    pub device_sessions: Arc<std::sync::Mutex<std::collections::HashMap<i64, User>>>,
    /// The key pair of each device `active_device` made, for the key packages it uploads.
    pub device_pairs: Arc<std::sync::Mutex<std::collections::HashMap<i64, Vec<u8>>>>,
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
        "sn-chat-test-{}-{}",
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

pub fn app(db: TestDb) -> App {
    app_with_rules(db, &open_rules())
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
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        metrics.clone(),
    );
    let changes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = changes.clone();
    devices.set_on_device_change(Arc::new(move |change| {
        seen.lock().unwrap().push(change);
        Box::pin(async {})
    }));
    let chat = Chat::new(
        pool,
        ids,
        accounts.clone(),
        graph.clone(),
        devices.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        metrics,
    );
    let state = State {
        accounts: accounts.clone(),
        devices: devices.clone(),
        chat: chat.clone(),
        limiter,
        hub: hub.clone(),
        media: media.clone(),
    };
    let router = mount(&state);
    App {
        db,
        accounts,
        devices,
        graph,
        chat,
        hub,
        media,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
        changes,
        device_sessions: Arc::default(),
        device_pairs: Arc::default(),
        _store: dir,
    }
}

/// The devices and chat routers as sn-api mounts them: under /api/v1, behind the body limit and
/// the session middleware.
pub fn mount(state: &State) -> Router {
    Router::new()
        .nest(
            "/api/v1",
            sn_devices::router::<State>()
                .merge(sn_chat::router::<State>())
                .merge(sn_media::router::<State>()),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(state.accounts.clone(), session_layer))
        .with_state(state.clone())
}

impl App {
    /// Gives chat everything sn-devices told the hook since the last call, as the wired hook
    /// would after each commit.
    pub async fn deliver(&self) {
        let changes: Vec<DeviceChange> = std::mem::take(&mut *self.changes.lock().unwrap());
        for change in changes {
            self.chat.on_device_change(change).await.unwrap();
        }
    }

    /// One run of the job `kind` of chat.
    pub async fn run_job(&self, kind: &str) {
        let handlers = self.chat.handlers();
        let handler = handlers
            .iter()
            .find(|h| h.kind() == kind)
            .unwrap_or_else(|| panic!("chat has no job {kind}"));
        let job = sn_jobs::ClaimedJob {
            id: Id::from_i64(1),
            kind: kind.to_owned(),
            payload: json!({}),
            attempt: 1,
            max_attempts: 5,
            lease_token: 1,
            owner_id: None,
        };
        handler.run(&job).await.unwrap();
    }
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
    format!("cht{:040}", TOKENS.fetch_add(1, Ordering::Relaxed))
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
    seed_with(app, name, 1, "current_date - 3650").await
}

/// A user whose session was created `session_hours` ago.
pub async fn seed_aged(app: &App, name: &str, session_hours: i32) -> User {
    seed_with(app, name, session_hours, "current_date - 3650").await
}

/// A user under 18.
pub async fn seed_minor(app: &App, name: &str) -> User {
    seed_with(app, name, 1, "current_date + 365").await
}

async fn seed_with(app: &App, name: &str, session_hours: i32, adult_from: &str) -> User {
    let pool = &app.db.owner;
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, restricted, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, false, true, {adult_from}, 0, false, 1, 2, 1, \
         now() - interval '40 days')"
    )))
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

/// A passkey step up on the user's session.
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

pub async fn ids(app: &App, sql: &str) -> Vec<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_all(&app.db.owner)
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
    let r = call(
        app,
        "POST",
        "/devices",
        Some(json!({ "name": name, "signature_key": STANDARD.encode(public) })),
        &session,
    )
    .await;
    if r.status == 201 {
        let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
        app.device_sessions.lock().unwrap().insert(id, session);
    }
    r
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

/// A device of `user`, registered and certified with the user's seed for 14 days, through the
/// real routes. The hook's record holds its `Certified` until the test delivers it.
pub async fn active_device(app: &App, user: &User, name: &str) -> i64 {
    let (pair, public) = device_key();
    let r = register(app, user, name, &public).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let seq = identity_seq(app, user).await;
    let issued = now_ms();
    let expires = issued + 14 * DAY_MS;
    let cert = sign(&user.seed, user.id, id, &public, issued, expires);
    let session = session_for(app, user, id);
    let r = call(
        app,
        "PUT",
        &format!("/devices/{id}/certificate"),
        Some(json!({
            "identity_seq": seq,
            "issued_at_ms": issued,
            "expires_at_ms": expires,
            "certificate": STANDARD.encode(&cert),
        })),
        &session,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    app.device_pairs.lock().unwrap().insert(id, pair);
    id
}

pub async fn identity_seq(app: &App, user: &User) -> i64 {
    scalar(
        app,
        &format!("SELECT seq FROM identities WHERE user_id = {}", user.id),
    )
    .await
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

/// A reset body for `user` aimed at the identity seq the user holds now (DECISIONS Revision 46).
pub async fn reset_body(app: &App, user: &User, upload: Value, code: Option<&str>) -> Value {
    json!({
        "new_identity": upload,
        "password": null,
        "recovery_code": code,
        "expected_seq": identity_seq(app, user).await,
        "user_id": user.id.to_string(),
    })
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

// The graph, as the tests need it.

pub async fn follow(app: &App, who: &User, whom: &User) {
    exec(
        app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) VALUES ({}, {}) ON CONFLICT DO NOTHING",
            who.id, whom.id
        ),
    )
    .await;
}

pub async fn mutual(app: &App, a: &User, b: &User) {
    follow(app, a, b).await;
    follow(app, b, a).await;
}

pub async fn block(app: &App, blocker: &User, blocked: &User) {
    exec(
        app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            blocker.id, blocked.id
        ),
    )
    .await;
}

pub mod msg;

// Conversations, as the tests drive them.

static GROUPS: AtomicU64 = AtomicU64::new(1);

/// A 16 byte group id, new on every call, in base64.
pub fn group_id() -> String {
    let n = GROUPS.fetch_add(1, Ordering::Relaxed);
    let mut bytes = [0u8; 16];
    bytes[8..].copy_from_slice(&n.to_be_bytes());
    bytes[0] = 0xAB;
    STANDARD.encode(bytes)
}

pub async fn create(
    app: &App,
    who: &User,
    device: i64,
    members: &[&User],
    is_direct: bool,
) -> Resp {
    let ids: Vec<String> = members.iter().map(|m| m.id.to_string()).collect();
    call(
        app,
        "POST",
        "/conversations",
        Some(json!({
            "device_id": device.to_string(),
            "member_user_ids": ids,
            "group_id": group_id(),
            "is_direct": is_direct,
        })),
        who,
    )
    .await
}

/// A conversation created through the route, which must have answered 201: its id.
pub async fn created(
    app: &App,
    who: &User,
    device: i64,
    members: &[&User],
    is_direct: bool,
) -> i64 {
    let r = create(app, who, device, members, is_direct).await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.body["id"].as_str().unwrap().parse().unwrap()
}

/// What accepted commit does for an added device: the device is a leaf from `seq`.
pub async fn join_device(app: &App, conversation: i64, device: i64, seq: i64) {
    exec(
        app,
        &format!(
            "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
             VALUES ({conversation}, {device}, {seq}) ON CONFLICT DO NOTHING; \
             DELETE FROM pending_device_adds WHERE conversation_id = {conversation} \
               AND device_id = {device}"
        ),
    )
    .await;
}

pub async fn post(app: &App, who: &User, path: &str, body: Value) -> Resp {
    call(app, "POST", path, Some(body), who).await
}

pub async fn member_state(app: &App, conversation: i64, user: &User) -> Option<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT state::bigint FROM conversation_members WHERE conversation_id = {conversation} \
         AND user_id = {}",
        user.id
    )))
    .fetch_optional(&app.db.owner)
    .await
    .unwrap()
}

pub fn dev_ids(v: &[i64]) -> Vec<String> {
    v.iter().map(i64::to_string).collect()
}

// Helpers shared by the purge and admin tests.

/// A user and `n` active devices.
pub async fn user_with(app: &App, name: &str, n: usize) -> (User, Vec<i64>) {
    let user = seed(app, name).await;
    let mut devices = Vec::new();
    for i in 0..n {
        devices.push(active_device(app, &user, &format!("{name}-{i}")).await);
    }
    (user, devices)
}

/// (device, claimed_by, readd) of the pending adds of a conversation, by device.
pub async fn adds(app: &App, conversation: i64) -> Vec<(i64, Option<i64>, bool)> {
    sqlx::query_as(
        "SELECT device_id, claimed_by, readd FROM pending_device_adds \
         WHERE conversation_id = $1 ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

/// (device, reason) of the pending removals of a conversation, by device.
pub async fn removals(app: &App, conversation: i64) -> Vec<(i64, i16)> {
    sqlx::query_as(
        "SELECT device_id, reason FROM pending_removals WHERE conversation_id = $1 \
         ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

pub async fn act(app: &App, who: &User, conversation: i64, action: &str) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/{action}"),
        json!({}),
    )
    .await
}

pub async fn add_members(
    app: &App,
    who: &User,
    conversation: i64,
    device: i64,
    users: &[&User],
) -> Resp {
    let ids: Vec<String> = users.iter().map(|u| u.id.to_string()).collect();
    post(
        app,
        who,
        &format!("/conversations/{conversation}/members"),
        json!({ "device_id": device.to_string(), "user_ids": ids }),
    )
    .await
}

pub async fn reopen_with(
    app: &App,
    who: &User,
    conversation: i64,
    device: i64,
    group: &str,
) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/reopen"),
        json!({ "device_id": device.to_string(), "group_id": group }),
    )
    .await
}

pub async fn remove(app: &App, who: &User, conversation: i64, target: &User) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/members/{}/remove", target.id),
        json!({}),
    )
    .await
}

/// Groups that have an accepted member but no accepted admin.
pub async fn admin_violations(app: &App) -> i64 {
    scalar(
        app,
        "SELECT count(*) FROM conversations c WHERE NOT c.is_direct \
         AND EXISTS (SELECT 1 FROM conversation_members m WHERE m.conversation_id = c.id \
                     AND m.state = 1) \
         AND NOT EXISTS (SELECT 1 FROM conversation_members m WHERE m.conversation_id = c.id \
                     AND m.user_id = c.admin_user_id AND m.state = 1)",
    )
    .await
}

/// Holds `user`'s row as a deletion request does, runs `ask` against it, and marks the row
/// pending deletion under the hold, so the request meets the row only after the state changed.
pub async fn asked_while_going_pending<T>(
    app: &App,
    user: &User,
    ask: impl std::future::Future<Output = T>,
) -> T {
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let flip = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = $1",
        )
        .bind(user.id)
        .execute(&mut *holder)
        .await
        .unwrap();
        holder.commit().await.unwrap();
    };
    let (out, ()) = tokio::join!(ask, flip);
    out
}
