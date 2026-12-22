#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

//! The privacy router mounted as sn-api mounts it, over every crate whose lifecycle hooks the
//! purge calls, users seeded straight into the database, and a real blob store in a folder of
//! the test's own.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{ApiError, BoxFut, Bus, Config, Id, IdGen, ImageRef, MediaView, Metrics};
use sn_core::{RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_privacy::Privacy;
use sn_safety::{ChatEvidence, MessageEvidence, Safety};
use sn_social::{AttachedMedia, MediaForPosts, Social};
use tower::ServiceExt;

pub mod tarread;

pub const BODY_LIMIT: usize = 65_536;
pub const ORIGIN: &str = "https://app.example";
pub const MEDIA_PREFIX: &str = "http://localhost/m/";

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub privacy: Privacy,
    pub safety: Safety,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Safety {
    fn from_ref(s: &State) -> Safety {
        s.safety.clone()
    }
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for Privacy {
    fn from_ref(s: &State) -> Privacy {
        s.privacy.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

/// The posts' media port: the tests seed posts and media rows by statement.
struct NoMedia;

impl MediaForPosts for NoMedia {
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
        _conn: &'a mut sqlx::PgConnection,
        _media_id: Id,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

/// Safety's view of chat when no message report is made.
struct NoChat;

impl ChatEvidence for NoChat {
    fn is_member<'a>(&'a self, _u: Id, _c: Id) -> BoxFut<'a, Result<bool, sqlx::Error>> {
        Box::pin(async { Ok(false) })
    }
    fn envelope<'a>(
        &'a self,
        _r: Id,
        _c: Id,
        _seq: i64,
    ) -> BoxFut<'a, Result<MessageEvidence, sqlx::Error>> {
        Box::pin(async { Ok(MessageEvidence::Unreadable) })
    }
}

pub struct World {
    pub db: TestDb,
    pub accounts: Accounts,
    pub graph: sn_graph::Graph,
    pub social: Social,
    pub media: sn_media::Media,
    pub devices: sn_devices::Devices,
    pub chat: sn_chat::Chat,
    pub safety: Safety,
    pub events: sn_events::EventLog,
    pub jobs: sn_jobs::JobQueue,
    pub store: Arc<sn_store::FsStore>,
    pub keys: Arc<sn_store::KeyDeriver>,
    pub privacy: Privacy,
    pub state: State,
    pub router: Router,
    pub seeds: Arc<IdGen>,
    pub root: PathBuf,
    pub cfg: Config,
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

static STORES: AtomicU64 = AtomicU64::new(0);

pub async fn world(db: TestDb) -> World {
    world_with(db, &open_rules(), true).await
}

/// `wire_events` false leaves the event log out of the privacy handle, which a purge then
/// refuses to finish (DECISIONS Revision 60).
pub async fn world_with(db: TestDb, rules: &[RateRule], wire_events: bool) -> World {
    let cfg = Config::for_tests();
    let pool = db.app.clone();
    let limiter = RateLimiter::new(rules);
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &cfg.auth,
        limiter.clone(),
        MEDIA_PREFIX,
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
    let social = Social::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        Arc::new(NoMedia),
        jobs.clone(),
        bus,
        Metrics::new(),
    );
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "sn-privacy-store-{}-{}",
        std::process::id(),
        STORES.fetch_add(1, Ordering::Relaxed)
    ));
    let store = Arc::new(sn_store::FsStore::open(&root).unwrap());
    let keys = Arc::new(sn_store::KeyDeriver::new([7; 32]));
    let media = sn_media::Media::new(
        pool.clone(),
        store.clone(),
        keys.clone(),
        jobs.clone(),
        ids.clone(),
        &cfg.media,
        MEDIA_PREFIX,
        Metrics::new(),
    );
    let hub = sn_hub::Hub::new(
        Metrics::new(),
        ORIGIN,
        Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
        sn_hub::HubConfig::default(),
    );
    let devices = sn_devices::Devices::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        media.clone(),
        hub.clone(),
        &cfg.chat,
        Metrics::new(),
    );
    let chat = sn_chat::Chat::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        devices.clone(),
        media.clone(),
        hub,
        &cfg.chat,
        Metrics::new(),
    );
    let safety = Safety::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        graph.clone(),
        social.clone(),
        media.clone(),
        jobs.clone(),
        Arc::new(NoChat),
        &cfg.safety,
        &format!("{ORIGIN}/"),
        Metrics::new(),
    );
    let events = sn_events::EventLog::new(pool.clone(), &cfg.feed, Metrics::new());
    let privacy = Privacy::new(
        pool,
        ids,
        accounts.clone(),
        graph.clone(),
        social.clone(),
        media.clone(),
        devices.clone(),
        chat.clone(),
        safety.clone(),
        store.clone(),
        keys.clone(),
        jobs.clone(),
        &cfg.safety,
        MEDIA_PREFIX,
    );
    if wire_events {
        privacy.set_events(events.clone());
    }
    let state = State {
        accounts: accounts.clone(),
        privacy: privacy.clone(),
        safety: safety.clone(),
        limiter,
    };
    let router = Router::new()
        .nest(
            "/api/v1",
            sn_privacy::router::<State>()
                .merge(sn_accounts::router::<State>())
                .merge(sn_safety::router::<State>()),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(state.clone());
    World {
        db,
        accounts,
        graph,
        social,
        media,
        devices,
        chat,
        safety,
        events,
        jobs,
        store,
        keys,
        privacy,
        state,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
        root,
        cfg,
    }
}

/// A seeded user with a live session.
#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub sid: String,
    pub session_id: i64,
}

impl User {
    pub fn id(&self) -> Id {
        Id::from_i64(self.id)
    }
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

fn token() -> String {
    format!("prv{:040}", TOKENS.fetch_add(1, Ordering::Relaxed))
}

pub async fn seed(w: &World, name: &str) -> User {
    let pool = &w.db.owner;
    let id = w.seeds.next_id().unwrap().as_i64();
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
    let mut key = vec![0u8; 32];
    key[..8].copy_from_slice(&id.to_be_bytes());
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
    let (sid, session_id) = session(w, id).await;
    User {
        id,
        name: name.to_owned(),
        sid,
        session_id,
    }
}

/// Another live session of the user.
pub async fn session(w: &World, user: i64) -> (String, i64) {
    let sid = token();
    let session_id = w.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at, created_at, rotated_at) \
         VALUES ($1, $2, $3, now() + interval '30 days', now() - interval '1 hour', now())",
    )
    .bind(session_id)
    .bind(user)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(&w.db.owner)
    .await
    .unwrap();
    (sid, session_id)
}

/// A passkey step up on the user's session, as `POST /me/step-up/passkey/finish` records it.
pub async fn step_up(w: &World, user: &User) {
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE id = $1")
        .bind(user.session_id)
        .execute(&w.db.owner)
        .await
        .unwrap();
}

pub async fn exec(w: &World, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&w.db.owner)
        .await
        .unwrap();
}

pub async fn scalar(w: &World, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&w.db.owner)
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

pub async fn call(w: &World, method: &str, path: &str, body: Option<Value>, who: &User) -> Resp {
    call_as(&w.router, method, path, body, Some(&who.sid)).await
}

pub async fn call_as(
    router: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
    sid: Option<&str>,
) -> Resp {
    send(
        router,
        request(method, &format!("/api/v1{path}"), body.as_ref(), sid),
    )
    .await
}

/// One run of the job `kind` of this crate with `payload`.
pub async fn run_job(w: &World, kind: &str, payload: Value) -> Result<(), sn_jobs::JobError> {
    let handlers = w.privacy.handlers();
    let h = handlers
        .iter()
        .find(|h| h.kind() == kind)
        .unwrap_or_else(|| panic!("no handler for {kind}"));
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: kind.to_owned(),
        payload,
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    h.run(&job).await
}

/// One run of the job `kind` of sn-media (blob.gc).
pub async fn run_media_job(w: &World, kind: &str, payload: Value) {
    let handlers = w.media.handlers();
    let h = handlers.iter().find(|h| h.kind() == kind).unwrap();
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: kind.to_owned(),
        payload,
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    h.run(&job).await.unwrap();
}

/// What seeding a user with data of every category made.
pub struct Seeded {
    pub post: i64,
    pub media: i64,
    pub image: sn_store::BlobName,
    pub image_bytes: Vec<u8>,
}

static MARKS: AtomicU64 = AtomicU64::new(1);

/// Bytes that are unique to this call, so a file is never shared with another seed.
pub fn unique_bytes(len: usize) -> Vec<u8> {
    let n = MARKS.fetch_add(1, Ordering::Relaxed);
    let mut v = format!("sn-privacy-test-{n}-{}", std::process::id()).into_bytes();
    v.resize(len, 0xAB);
    v
}

/// Puts `bytes` in the store under their key, raises the blob row by one and returns the name.
pub async fn put_blob(w: &World, bytes: &[u8], ext: sn_store::Ext) -> sn_store::BlobName {
    let file = w
        .store
        .staging_path(&format!("seed-{}.tmp", w.seeds.next_id().unwrap()));
    std::fs::write(&file, bytes).unwrap();
    let key = w.keys.key_of_file(&file).unwrap();
    let name = sn_store::BlobName { key, ext };
    use sn_store::BlobStore as _;
    w.store.put_file(name, &file).await.unwrap();
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, $2, $3, 1) \
         ON CONFLICT (key, ext) DO UPDATE SET refcount = blobs.refcount + 1, zero_since = NULL",
    )
    .bind(key.0.to_vec())
    .bind(ext.as_i16())
    .bind(i64::try_from(bytes.len()).unwrap())
    .execute(&w.db.owner)
    .await
    .unwrap();
    name
}

/// A user's data in every crate the export reads, with `marker` in every text: a published post
/// with a ready image, a comment, a like and a mark on `other_post` when given, a device, a
/// report, a follow, a block, a mute, a session already there.
pub async fn seed_everything(w: &World, user: &User, other: &User, marker: &str) -> Seeded {
    let post = w.seeds.next_id().unwrap().as_i64();
    let feed = w.seeds.next_id().unwrap().as_i64();
    exec(
        w,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
             VALUES ({post}, {feed}, {u}, 1, 1, 'caption {marker}', now())",
            u = user.id
        ),
    )
    .await;
    let other_post = w.seeds.next_id().unwrap().as_i64();
    let other_feed = w.seeds.next_id().unwrap().as_i64();
    exec(
        w,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
             VALUES ({other_post}, {other_feed}, {o}, 1, 1, 'other post by {on}', now())",
            o = other.id,
            on = other.name
        ),
    )
    .await;
    let media = w.seeds.next_id().unwrap().as_i64();
    let image_bytes = unique_bytes(3000);
    let image = put_blob(w, &image_bytes, sn_store::Ext::Jpg).await;
    let small = put_blob(w, &unique_bytes(900), sn_store::Ext::Jpg).await;
    exec(
        w,
        &format!(
            "INSERT INTO media_assets (id, owner_id, purpose, state, attached_at, content_hash) \
             VALUES ({media}, {u}, 1, 2, now(), '\\x{hash}')",
            u = user.id,
            hash = "00".repeat(32)
        ),
    )
    .await;
    for (file, name, width) in [("img_1080", image, 1080), ("img_320", small, 320)] {
        sqlx::query(
            "INSERT INTO media_files (media_id, name, blob_key, blob_ext, width, height, byte_size) \
             VALUES ($1, $2, $3, $4, $5, $5, 1)",
        )
        .bind(media)
        .bind(file)
        .bind(name.key.0.to_vec())
        .bind(name.ext.as_i16())
        .bind(width)
        .execute(&w.db.owner)
        .await
        .unwrap();
    }
    exec(
        w,
        &format!(
            "INSERT INTO post_media (post_id, position, media_id) VALUES ({post}, 0, {media})"
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO comments (id, post_id, author_id, body) VALUES ({c}, {other_post}, {u}, 'comment {marker}')",
            c = w.seeds.next_id().unwrap().as_i64(),
            u = user.id
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO likes (post_id, user_id) VALUES ({other_post}, {u})",
            u = user.id
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO not_interested (user_id, post_id) VALUES ({u}, {other_post})",
            u = user.id
        ),
    )
    .await;
    // Someone else's reaction to the user's post: never part of the user's export.
    exec(
        w,
        &format!(
            "INSERT INTO comments (id, post_id, author_id, body) VALUES ({c}, {post}, {o}, 'reaction of {on}')",
            c = w.seeds.next_id().unwrap().as_i64(),
            o = other.id,
            on = other.name
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO devices (id, user_id, name, signature_key) VALUES ({d}, {u}, 'phone {marker}', '\\x{u:064x}')",
            d = w.seeds.next_id().unwrap().as_i64(),
            u = user.id,
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) VALUES ({u}, {o}), ({o}, {u}) ON CONFLICT DO NOTHING",
            u = user.id,
            o = other.id
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO mutes (muter_id, muted_id) VALUES ({u}, {o}); \
             INSERT INTO blocks (blocker_id, blocked_id) VALUES ({u}, {o})",
            u = user.id,
            o = other.id
        ),
    )
    .await;
    exec(
        w,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, category, explanation) \
             VALUES ({r}, 1, {u}, 1, {other_post}, {o}, 1, 'report {marker}')",
            r = w.seeds.next_id().unwrap().as_i64(),
            u = user.id,
            o = other.id
        ),
    )
    .await;
    Seeded {
        post,
        media,
        image,
        image_bytes,
    }
}
