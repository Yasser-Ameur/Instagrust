#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_accounts::{Accounts, session_layer};
use sn_core::{ApiError, BoxFut, Bus, Config, Id, IdGen, ImageRef, MediaView, Metrics};
use sn_core::{RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_safety::{ChatEvidence, Envelope, MessageEvidence, Safety};
use sn_social::{AttachedMedia, MediaForPosts, Social};
use tower::ServiceExt;

pub const BODY_LIMIT: usize = 65_536;
pub const ORIGIN: &str = "https://app.example";

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub safety: Safety,
    pub social: Social,
    pub media: sn_media::Media,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Social {
    fn from_ref(s: &State) -> Social {
        s.social.clone()
    }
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

impl FromRef<State> for Safety {
    fn from_ref(s: &State) -> Safety {
        s.safety.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

/// The posts' media port: it attaches nothing and shows none, which no test of this crate needs, and
/// releases an asset through the real store, as an instant's delete does.
struct StoredMedia(sn_media::Media);

impl MediaForPosts for StoredMedia {
    fn attach<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _owner: Id,
        _ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<AttachedMedia>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn views<'a>(&'a self, _ids: &'a [Id]) -> BoxFut<'a, Result<Vec<MediaView>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn image_ref<'a>(&'a self, _media_id: Id) -> BoxFut<'a, Result<Option<ImageRef>, sqlx::Error>> {
        Box::pin(async { Ok(None) })
    }
    fn release<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move { self.0.release(conn, media_id).await })
    }
}

/// Chat as the tests set it, by the rule the port documents: the members of each conversation,
/// the first seq a device of each (user, conversation) could read, each conversation's
/// `next_seq`, and the envelopes still retained.
#[derive(Default)]
pub struct FakeChat {
    pub members: Mutex<HashSet<(i64, i64)>>,
    pub readable_from: Mutex<HashMap<(i64, i64), i64>>,
    pub next_seq: Mutex<HashMap<i64, i64>>,
    pub envelopes: Mutex<HashMap<(i64, i64), Envelope>>,
}

impl FakeChat {
    /// `user` joins `conversation` with a device added at `from_seq`.
    pub fn join(&self, user: i64, conversation: i64, from_seq: i64) {
        self.members.lock().unwrap().insert((user, conversation));
        self.readable_from
            .lock()
            .unwrap()
            .insert((user, conversation), from_seq);
    }

    /// Messages up to `seq` were sent in `conversation`; the envelope of `seq` is retained when
    /// given.
    pub fn sent(&self, conversation: i64, seq: i64, envelope: Option<Envelope>) {
        let mut next = self.next_seq.lock().unwrap();
        let n = next.entry(conversation).or_insert(1);
        *n = (*n).max(seq + 1);
        if let Some(e) = envelope {
            self.envelopes
                .lock()
                .unwrap()
                .insert((conversation, seq), e);
        }
    }
}

/// A retained envelope sent by `device` of `user`.
pub fn envelope(device: i64, user: Option<i64>, epoch: i64, body: Vec<u8>) -> Envelope {
    Envelope {
        sender_device_id: Id::from_i64(device),
        sender_user_id: user.map(Id::from_i64),
        epoch,
        body,
    }
}

impl ChatEvidence for FakeChat {
    fn is_member<'a>(
        &'a self,
        user_id: Id,
        conversation_id: Id,
    ) -> BoxFut<'a, Result<bool, sqlx::Error>> {
        let member = self
            .members
            .lock()
            .unwrap()
            .contains(&(user_id.as_i64(), conversation_id.as_i64()));
        Box::pin(async move { Ok(member) })
    }
    fn envelope<'a>(
        &'a self,
        reporter_id: Id,
        conversation_id: Id,
        seq: i64,
    ) -> BoxFut<'a, Result<MessageEvidence, sqlx::Error>> {
        let conversation = conversation_id.as_i64();
        let next = self
            .next_seq
            .lock()
            .unwrap()
            .get(&conversation)
            .copied()
            .unwrap_or(1);
        let from = self
            .readable_from
            .lock()
            .unwrap()
            .get(&(reporter_id.as_i64(), conversation))
            .copied();
        let found = if seq < 1 || seq >= next || from.is_none_or(|from| from > seq) {
            MessageEvidence::Unreadable
        } else {
            self.envelopes
                .lock()
                .unwrap()
                .get(&(conversation, seq))
                .cloned()
                .map_or(MessageEvidence::Gone, MessageEvidence::Retained)
        };
        Box::pin(async move { Ok(found) })
    }
}

pub struct App {
    pub db: TestDb,
    pub metrics: Metrics,
    pub accounts: Accounts,
    pub social: Social,
    pub safety: Safety,
    pub graph: sn_graph::Graph,
    pub media: sn_media::Media,
    pub chat: Arc<FakeChat>,
    pub bus: Bus,
    pub router: Router,
    /// The safety routes with those of sn-accounts, sn-social and sn-media beside them, as
    /// sn-api mounts them: sign in, the author's own delete and uploads.
    pub full: Router,
    pub seeds: Arc<IdGen>,
    /// The folder of the blob store this app reads photos from.
    pub root: std::path::PathBuf,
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

/// The production rate table.
pub fn real_rules() -> Vec<RateRule> {
    Config::for_tests().limits
}

/// How many database tests of one test binary run at once (each holds 8 connections).
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

/// The safety router mounted as sn-api mounts it: under /api/v1, behind the body limit and the
/// session middleware; with `all`, the routers of sn-accounts, sn-social and sn-media too.
pub fn mount(state: State, all: bool) -> Router {
    let mut api = sn_safety::router::<State>();
    if all {
        api = api
            .merge(sn_accounts::router::<State>())
            .merge(sn_social::router::<State>())
            .merge(sn_media::router::<State>());
    }
    Router::new()
        .nest("/api/v1", api)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(state.accounts.clone(), session_layer))
        .with_state(state)
}

static STORES: AtomicU64 = AtomicU64::new(0);

pub async fn app_with(db: TestDb, rules: &[RateRule]) -> App {
    app_cfg(db, rules, |_| {}).await
}

/// The app with the test configuration changed by `tune` first.
pub async fn app_cfg(db: TestDb, rules: &[RateRule], tune: impl FnOnce(&mut Config)) -> App {
    let mut cfg = Config::for_tests();
    tune(&mut cfg);
    // The moderation storm signs a user up through the route to get a password hash.
    cfg.auth.signup_mode = sn_core::SignupMode::Open;
    let pool = db.app.clone();
    let metrics = Metrics::new();
    let limiter = RateLimiter::new(rules);
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &cfg.auth,
        limiter.clone(),
        "http://localhost/m/",
        Metrics::new(),
    )
    .unwrap();
    let bus = Bus::new(4096);
    let graph = sn_graph::Graph::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        bus.clone(),
        &cfg.safety,
        Metrics::new(),
    );
    let jobs = sn_jobs::JobQueue::new(pool.clone(), ids.clone(), Metrics::new());
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "sn-safety-store-{}-{}",
        std::process::id(),
        STORES.fetch_add(1, Ordering::Relaxed)
    ));
    let store = Arc::new(sn_store::FsStore::open(&root).unwrap());
    let root_kept = root.clone();
    let media = sn_media::Media::new(
        pool.clone(),
        store,
        Arc::new(sn_store::KeyDeriver::new([7; 32])),
        jobs.clone(),
        ids.clone(),
        &cfg.media,
        "http://localhost/m/",
        Metrics::new(),
    );
    let social = Social::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        Arc::new(StoredMedia(media.clone())),
        jobs.clone(),
        bus.clone(),
        Metrics::new(),
    );
    let chat = Arc::new(FakeChat::default());
    let safety = Safety::new(
        pool,
        ids,
        accounts.clone(),
        graph.clone(),
        social.clone(),
        media.clone(),
        jobs,
        chat.clone(),
        &cfg.safety,
        &format!("{ORIGIN}/"),
        metrics.clone(),
    );
    let state = State {
        accounts: accounts.clone(),
        safety: safety.clone(),
        social: social.clone(),
        media: media.clone(),
        limiter,
    };
    let router = mount(state.clone(), false);
    let full = mount(state, true);
    App {
        db,
        metrics,
        accounts,
        social,
        safety,
        graph,
        media,
        chat,
        bus,
        router,
        full,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
        root: root_kept,
    }
}

pub async fn app(db: TestDb) -> App {
    app_with(db, &open_rules()).await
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

#[derive(Clone, Copy, Default)]
pub struct Opts {
    pub private: bool,
    /// 0 active, 1 suspended, 2 pending deletion.
    pub state: i16,
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

/// A session token of the shape the session layer accepts: 43 characters.
fn token() -> String {
    format!("tok{:040}", TOKENS.fetch_add(1, Ordering::Relaxed))
}

pub async fn seed(app: &App, name: &str) -> User {
    seed_with(app, name, Opts::default()).await
}

/// Inserts a user and a live session straight into the database.
pub async fn seed_with(app: &App, name: &str, o: Opts) -> User {
    use sha2::{Digest, Sha256};
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, $3, true, current_date - 3650, $4, 1, 2, 1, now() - interval '30 days')",
    )
    .bind(id)
    .bind(name)
    .bind(o.private)
    .bind(o.state)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let sid = token();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
         VALUES ($1, $2, $3, now() + interval '30 days')",
    )
    .bind(app.seeds.next_id().unwrap().as_i64())
    .bind(id)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    User {
        id,
        sid,
        name: name.to_owned(),
    }
}

/// A post of `author` of `kind` (1 photo, 4 story) in `state` (0 waiting, 1 published, 2
/// removed, 3 deleted, 4 failed); a published story expires in a day.
pub async fn post_with(app: &App, author: &User, kind: i16, state: i16) -> i64 {
    let id = app.seeds.next_id().unwrap().as_i64();
    let feed_id = (state == 1).then(|| app.seeds.next_id().unwrap().as_i64());
    sqlx::query(
        "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, CASE WHEN $5 = 1 THEN now() END, \
           CASE WHEN $5 = 1 AND $4 = 4 THEN now() + interval '1 day' END)",
    )
    .bind(id)
    .bind(feed_id)
    .bind(author.id)
    .bind(kind)
    .bind(state)
    .execute(&app.db.owner)
    .await
    .unwrap();
    id
}

/// A published photo of `author`.
pub async fn post(app: &App, author: &User) -> i64 {
    post_with(app, author, 1, 1).await
}

/// A comment of `author` on `post` in `state` (1 visible, 2 removed, 3 deleted).
pub async fn comment_with(app: &App, post: i64, author: &User, state: i16) -> i64 {
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO comments (id, post_id, author_id, body, state) VALUES ($1, $2, $3, 'hi', $4)",
    )
    .bind(id)
    .bind(post)
    .bind(author.id)
    .bind(state)
    .execute(&app.db.owner)
    .await
    .unwrap();
    id
}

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

pub async fn follow(app: &App, follower: &User, followee: &User) {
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

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Resp {
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    pub fn id(&self) -> i64 {
        self.body["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no id: {}", self.body))
            .parse()
            .unwrap()
    }
}

/// A request from address `ip`, with the session of `sid` when given.
pub fn request_from(
    method: &str,
    path: &str,
    body: Option<&Value>,
    sid: Option<&str>,
    ip: [u8; 4],
) -> Request<Body> {
    request_from_addr(method, path, body, sid, std::net::IpAddr::from(ip))
}

/// A request from any address, IPv6 included.
pub fn request_from_addr(
    method: &str,
    path: &str,
    body: Option<&Value>,
    sid: Option<&str>,
    ip: std::net::IpAddr,
) -> Request<Body> {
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
        .insert(ConnectInfo(SocketAddr::from((ip, 40_000))));
    req
}

pub fn request(method: &str, path: &str, body: Option<&Value>, sid: Option<&str>) -> Request<Body> {
    request_from(method, path, body, sid, [10, 0, 0, 1])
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

pub async fn get_anon(app: &App, path: &str) -> Resp {
    send(&app.router, request("GET", path, None, None)).await
}

pub async fn post_json(app: &App, path: &str, body: &Value, who: &User) -> Resp {
    send(
        &app.router,
        request("POST", path, Some(body), Some(&who.sid)),
    )
    .await
}

/// `POST /notices` signed out from `ip`.
pub async fn notice_from(app: &App, body: &Value, ip: [u8; 4]) -> Resp {
    send(
        &app.router,
        request_from("POST", "/api/v1/notices", Some(body), None, ip),
    )
    .await
}

/// `POST /notices` signed out from any address.
pub async fn notice_from_addr(app: &App, body: &Value, ip: std::net::IpAddr) -> Resp {
    send(
        &app.router,
        request_from_addr("POST", "/api/v1/notices", Some(body), None, ip),
    )
    .await
}

pub async fn notice(app: &App, body: &Value) -> Resp {
    notice_from(app, body, [10, 0, 0, 1]).await
}

/// A valid notice body about `url`.
pub fn notice_body(url: &str) -> Value {
    json!({
        "target_url": url,
        "category": "terms_spam",
        "explanation": "This is spam.",
        "reporter_name": "Ana Example",
        "reporter_email": "ana@example.org",
        "good_faith": true,
    })
}

/// A valid report body about a post, comment or user.
pub fn report_body(target_type: &str, target_id: i64) -> Value {
    json!({
        "target_type": target_type,
        "target_id": target_id.to_string(),
        "category": "terms_harassment",
        "explanation": "Rude.",
        "conversation_id": null,
        "message_seq": null,
        "message_plaintext": null,
    })
}

pub async fn report(app: &App, who: &User, body: &Value) -> Resp {
    post_json(app, "/api/v1/reports", body, who).await
}

/// The value of a counter series in the registry's rendering, 0 when absent.
pub fn counter(metrics: &Metrics, series: &str) -> u64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(series).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

/// A stored report's row, as JSON, read as the owner.
pub async fn report_row(app: &App, id: i64) -> Value {
    sqlx::query_scalar(
        "SELECT to_jsonb(r) - 'message_ciphertext' - 'status_token_hash' FROM reports r WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

/// The social events received so far on `rx`.
pub fn events(
    rx: &mut tokio::sync::broadcast::Receiver<sn_core::SocialEvent>,
) -> Vec<sn_core::SocialEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

/// Returns once at least `n` backends of this database wait on a lock.
pub async fn waiters(app: &App, n: i64) {
    for _ in 0..1_000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE NOT l.granted AND a.datname = current_database()",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("fewer than {n} waiters");
}

/// Makes `user` a moderator, as `snd` on the command line would (the session layer reads the
/// role on every request).
pub async fn make_moderator(app: &App, user: &User) {
    sqlx::query("UPDATE users SET role = 1 WHERE id = $1")
        .bind(user.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

pub async fn count(app: &App, sql: &str) -> i64 {
    scalar_i64(app, sql).await
}

/// The deadlocks the database counted in this test's database so far, read after the
/// statistics settle.
pub async fn deadlocks(app: &App) -> i64 {
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    let mut conn = app.db.owner.acquire().await.unwrap();
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query_scalar("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}
