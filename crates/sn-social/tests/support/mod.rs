#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

pub mod fake_media;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{HeaderMap, Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{Bus, Config, Id, IdGen, Metrics, RateLimiter, RateRule};
use sn_db::testing::TestDb;
use sn_jobs::{JobQueue, LeaseStatus, NewJob};
use sn_social::Social;
use tower::ServiceExt;

pub use fake_media::FakeMedia;

pub const BODY_LIMIT: usize = 65_536;

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub social: Social,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for Social {
    fn from_ref(s: &State) -> Social {
        s.social.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

pub struct App {
    pub db: TestDb,
    pub metrics: Metrics,
    pub accounts: Accounts,
    pub graph: sn_graph::Graph,
    pub social: Social,
    pub jobs: JobQueue,
    pub media: Arc<FakeMedia>,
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

/// How many database tests of one test binary run at once. Each test database holds at most 8
/// connections (4 for the application role, 4 for the owner), so a suite run holds at most 16
/// besides the template step's superuser connections, under the 25 the shared server allows one
/// run.
const DB_TEST_SLOTS: u32 = 2;
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(DB_TEST_SLOTS as usize);

/// A place among the database tests running at once, held for the life of the test.
pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

/// Every place at once, for a test that opens a pool of its own: it runs alone.
pub async fn db_slot_alone() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire_many(DB_TEST_SLOTS).await.unwrap()
}

/// The social router mounted as sn-api mounts it: under /api/v1, behind the body limit and the
/// session middleware.
pub fn mount(accounts: &Accounts, social: &Social, limiter: RateLimiter) -> Router {
    Router::new()
        .nest("/api/v1", sn_social::router::<State>())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts: accounts.clone(),
            social: social.clone(),
            limiter,
        })
}

/// The scratch table of the fake media service, owned like every other table.
async fn install_fake(db: &TestDb) {
    sqlx::query(fake_media::TABLE_SQL)
        .execute(&db.owner)
        .await
        .unwrap();
}

pub async fn app_with(db: TestDb, rules: &[RateRule]) -> App {
    let pool = db.app.clone();
    app_on(db, pool, rules).await
}

/// The application role's pool with `size` connections, as production sizes it; a test that
/// opens one runs alone (`db_slot_alone`).
pub async fn app_pool(db: &TestDb, size: u32) -> sqlx::PgPool {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(size)
        .connect_with((*db.app.connect_options()).clone())
        .await
        .unwrap();
    warm_pool(&pool, size).await;
    pool
}

/// How long a test waits for the cluster to have room for the connections it needs.
const WARM_WAIT: Duration = Duration::from_secs(180);

/// Opens `size` connections of `pool` now and leaves them idle in it. A pool opens its
/// connections as work asks for them, and the cluster is shared (`max_connections` 100, most of
/// it taken by the other test runs and servers of the machine): a pool that must open one in
/// the middle of a run waits for it up to its acquire timeout, 30 s, and the request that waited
/// answers 503, which is the server doing its job and says nothing about the code under test
/// (measured: 22 idle sessions beside a storm took one request to 30018 ms and a 503). Opened up
/// front, the run needs no new connection, and a cluster too full for them is waited out here,
/// where it is told apart from a defect.
pub async fn warm_pool(pool: &sqlx::PgPool, size: u32) {
    let deadline = std::time::Instant::now() + WARM_WAIT;
    loop {
        let mut held = Vec::new();
        let mut failed = None;
        for _ in 0..size {
            match pool.acquire().await {
                Ok(conn) => held.push(conn),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        drop(held);
        let Some(e) = failed else { return };
        assert!(
            std::time::Instant::now() < deadline,
            "the cluster had no room for {size} connections within {WARM_WAIT:?}: {e}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The services over `pool`, which every service shares.
pub async fn app_on(db: TestDb, pool: sqlx::PgPool, rules: &[RateRule]) -> App {
    install_fake(&db).await;
    let metrics = Metrics::new();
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
    let bus = Bus::new(4096);
    let graph = sn_graph::Graph::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        bus.clone(),
        &Config::for_tests().safety,
        Metrics::new(),
    );
    let jobs = JobQueue::new(pool.clone(), ids.clone(), Metrics::new());
    let media = Arc::new(FakeMedia::new(pool.clone()));
    let social = Social::new(
        pool,
        ids,
        accounts.clone(),
        graph.clone(),
        media.clone(),
        jobs.clone(),
        bus.clone(),
        metrics.clone(),
    );
    let router = mount(&accounts, &social, limiter);
    App {
        db,
        metrics,
        accounts,
        graph,
        social,
        jobs,
        media,
        bus,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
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

/// The post's state, feed id and published time as stored.
pub async fn post_row(app: &App, post: i64) -> (i16, Option<i64>, bool) {
    sqlx::query_as("SELECT state, feed_id, published_at IS NOT NULL FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

pub async fn post_count(app: &App, user: &User) -> i64 {
    sqlx::query_scalar("SELECT coalesce(max(post_count), 0) FROM user_counters WHERE user_id = $1")
        .bind(user.id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// The post's stored counters: likes, comments, views, completions.
pub async fn counter_row(app: &App, post: Id) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT like_count, comment_count, view_count, completion_count FROM post_counters \
         WHERE post_id = $1",
    )
    .bind(post.as_i64())
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

/// What a reader of `post`'s counters gets: the stored counters plus the pending delta, read
/// through `load_counts`.
pub async fn counts_of(app: &App, post: Id) -> sn_social::Counts {
    *app.social
        .load_counts(&[post])
        .await
        .unwrap()
        .get(&post)
        .expect("the post has a counter row")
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
        self.body["id"].as_str().unwrap().parse().unwrap()
    }
    /// The post ids of a page.
    pub fn ids(&self) -> Vec<i64> {
        self.body["items"]
            .as_array()
            .unwrap_or_else(|| panic!("not a page: {}", self.body))
            .iter()
            .map(|p| p["id"].as_str().unwrap().parse().unwrap())
            .collect()
    }
    pub fn cursor(&self) -> Option<String> {
        self.body["next_cursor"].as_str().map(str::to_owned)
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

/// The chronological pull of the viewer's home through `Social::followee_posts` and `hydrate`,
/// paged as a feed pages: `limit` posts, and the feed id of the last as the cursor when more
/// follow. The home route is sn-feed's; this is the read it builds on. The status says how the
/// read went: 200, 401 for a session that does not authenticate, 500 with the error for a read
/// that failed.
pub async fn home(app: &App, who: &User, limit: u32, cursor: Option<&str>) -> Resp {
    let failed = |status: u16, e: String| Resp {
        status,
        headers: HeaderMap::new(),
        body: json!({"error": e}),
    };
    let viewer = match app.accounts.authenticate(&who.sid).await {
        Ok(Some((viewer, _))) => viewer,
        Ok(None) => return failed(401, "no live session".to_owned()),
        Err(e) => return failed(500, e.to_string()),
    };
    let before = cursor.map(|c| c.parse::<Id>().expect("a cursor of this helper"));
    let mut metas = match app
        .social
        .followee_posts(viewer.user_id, before, i64::from(limit) + 1)
        .await
    {
        Ok(metas) => metas,
        Err(e) => return failed(500, e.to_string()),
    };
    let limit = usize::try_from(limit).unwrap();
    let more = metas.len() > limit;
    metas.truncate(limit);
    let next = more
        .then(|| metas.last().map(|m| m.feed_id.to_string()))
        .flatten();
    let ids: Vec<Id> = metas.iter().map(|m| m.post_id).collect();
    match app.social.hydrate(Some(&viewer), &ids).await {
        Ok(items) => Resp {
            status: 200,
            headers: HeaderMap::new(),
            body: json!({"items": items, "next_cursor": next}),
        },
        Err(e) => failed(500, e.to_string()),
    }
}

pub async fn get(app: &App, path: &str, who: &User) -> Resp {
    send(&app.router, request("GET", path, None, Some(&who.sid))).await
}

pub async fn delete(app: &App, path: &str, who: &User) -> Resp {
    send(&app.router, request("DELETE", path, None, Some(&who.sid))).await
}

pub async fn post_json(app: &App, path: &str, body: &Value, who: &User) -> Resp {
    send(
        &app.router,
        request("POST", path, Some(body), Some(&who.sid)),
    )
    .await
}

pub async fn put_json(app: &App, path: &str, body: &Value, who: &User) -> Resp {
    send(
        &app.router,
        request("PUT", path, Some(body), Some(&who.sid)),
    )
    .await
}

/// `POST /posts` of a photo with these media.
pub async fn create(app: &App, who: &User, media: &[Id]) -> Resp {
    let ids: Vec<String> = media.iter().map(Id::to_string).collect();
    post_json(
        app,
        "/api/v1/posts",
        &json!({"kind": "photo", "caption": "hello", "media_ids": ids}),
        who,
    )
    .await
}

/// `POST /posts` of `kind` with these media.
pub async fn create_kind(app: &App, who: &User, kind: &str, media: &[Id]) -> Resp {
    let ids: Vec<String> = media.iter().map(Id::to_string).collect();
    post_json(
        app,
        "/api/v1/posts",
        &json!({"kind": kind, "caption": "hello", "media_ids": ids}),
        who,
    )
    .await
}

/// A published post of `kind` of `who` on one fresh ready medium of `purpose`; returns its id.
pub async fn published_kind(app: &App, who: &User, kind: &str, purpose: &str) -> i64 {
    let m = app.media.add(who.id(), purpose, "ready").await;
    let r = create_kind(app, who, kind, &[m]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "published", "{}", r.body);
    r.id()
}

/// A published story of `who` on one fresh ready `post_image` medium; returns its id.
pub async fn story(app: &App, who: &User) -> i64 {
    published_kind(app, who, "story", "post_image").await
}

/// Runs `remove_by_moderation` in a transaction of its own and commits it.
pub async fn moderate_remove(
    app: &App,
    target: sn_social::TargetType,
    id: i64,
) -> Option<sn_social::RemovedContent> {
    let mut tx = app.db.app.begin().await.unwrap();
    let out = app
        .social
        .remove_by_moderation(&mut tx, target, Id::from_i64(id))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    out
}

/// Runs `restrict_post` in a transaction of its own and commits it.
pub async fn moderate_restrict(app: &App, post: i64) -> Option<Id> {
    let mut tx = app.db.app.begin().await.unwrap();
    let out = app
        .social
        .restrict_post(&mut tx, Id::from_i64(post))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    out
}

/// The session user of `who`, as the session layer builds it.
pub async fn current_user(app: &App, who: &User) -> sn_accounts::CurrentUser {
    let (user, _) = app.accounts.authenticate(&who.sid).await.unwrap().unwrap();
    user
}

/// A post of `who` with one fresh `post_image` medium in `state`; returns the answer.
pub async fn create_with(app: &App, who: &User, state: &str) -> (Id, Resp) {
    let m = app.media.add(who.id(), "post_image", state).await;
    (m, create(app, who, &[m]).await)
}

/// A published post of `who`; returns its id.
pub async fn published(app: &App, who: &User) -> i64 {
    let (_, r) = create_with(app, who, "ready").await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "published", "{}", r.body);
    r.id()
}

/// What the media service does when an asset settles: in one transaction it moves the asset to
/// `state` and enqueues `media.settled` with the literal payload, waiting on any post transaction
/// that holds the asset's row.
pub async fn settle_media(app: &App, media: Id, state: &str) {
    let mut tx = app.db.app.begin().await.unwrap();
    sqlx::query("UPDATE fake_media SET state = $2 WHERE id = $1")
        .bind(media.as_i64())
        .bind(state)
        .execute(&mut *tx)
        .await
        .unwrap();
    enqueue_settled(&app.jobs, &mut tx, &json!({"media_id": media.to_string()})).await;
    tx.commit().await.unwrap();
}

pub async fn enqueue_settled(jobs: &JobQueue, conn: &mut sqlx::PgConnection, payload: &Value) {
    let key = payload["media_id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| payload.to_string());
    jobs.enqueue(
        conn,
        NewJob {
            kind: "media.settled",
            dedup_key: format!("settled:{key}"),
            payload: payload.clone(),
            delay: Duration::ZERO,
            owner_id: None,
            max_attempts: 8,
        },
    )
    .await
    .unwrap();
}

/// Claims and runs every ready `media.settled` job once, like the runner, and returns each
/// job's result.
pub async fn drain_settled(app: &App) -> Vec<Result<(), String>> {
    let handler = app.social.handlers().into_iter().next().unwrap();
    assert_eq!(handler.kind(), "media.settled");
    let mut results = Vec::new();
    loop {
        let jobs = app
            .jobs
            .claim(&["media.settled"], handler.lease(), 10, handler.per_owner())
            .await
            .unwrap();
        if jobs.is_empty() {
            return results;
        }
        for job in jobs {
            match handler.run(&job).await {
                Ok(()) => {
                    assert_eq!(app.jobs.complete(&job).await.unwrap(), LeaseStatus::Held);
                    results.push(Ok(()));
                }
                Err(e) => {
                    results.push(Err(format!("{e:?}")));
                    app.jobs.fail(&job, &e, handler.as_ref()).await.unwrap();
                }
            }
        }
    }
}

/// Runs the settle handler on a job built by hand from `payload`, without the queue.
pub async fn run_settled_payload(app: &App, payload: Value) -> Result<(), String> {
    let handler = app.social.handlers().into_iter().next().unwrap();
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: "media.settled".to_owned(),
        payload,
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    handler.run(&job).await.map_err(|e| format!("{e:?}"))
}

/// The value of a counter series in the registry's rendering, 0 when absent.
pub fn counter(metrics: &Metrics, series: &str) -> u64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(series).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

/// A seam that, the first time it reaches `point`, notifies `reached` and waits for `release`.
pub fn hold_at(
    point: &'static str,
    reached: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> sn_social::Seam {
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    Arc::new(move |p| {
        let (reached, release, armed) = (reached.clone(), release.clone(), armed.clone());
        Box::pin(async move {
            if p == point && armed.swap(false, Ordering::SeqCst) {
                reached.notify_one();
                release.notified().await;
            }
        })
    })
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

/// Whether a backend of this database waits on a lock. Read from `pg_locks`, which every role
/// sees whole, where `pg_stat_activity` hides the wait events of another role's sessions.
pub async fn someone_waits_on_a_lock(app: &App) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
         WHERE NOT l.granted AND a.datname = current_database())",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

/// Waits until a backend of this database waits on a lock, at most 10 s.
pub async fn until_lock_wait(app: &App) {
    for _ in 0..1000 {
        if someone_waits_on_a_lock(app).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing came to wait on a lock");
}

/// The job handler of `kind` among the crate's handlers.
pub fn handler(app: &App, kind: &str) -> Arc<dyn sn_jobs::JobHandler> {
    app.social
        .handlers()
        .into_iter()
        .find(|h| h.kind() == kind)
        .unwrap_or_else(|| panic!("no handler of kind {kind}"))
}

/// Runs the handler of `kind` once on a job built by hand, without the queue.
pub async fn run_handler(app: &App, kind: &str, payload: Value) -> Result<(), String> {
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: kind.to_owned(),
        payload,
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    handler(app, kind)
        .run(&job)
        .await
        .map_err(|e| format!("{e:?}"))
}

/// A session of the database's owner holding the publish lock (7006, 0) until it is dropped
/// after `pg_advisory_unlock_all`.
pub async fn hold_publish_lock(app: &App) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
    let mut conn = app.db.owner.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(7006, 0)")
        .execute(&mut *conn)
        .await
        .unwrap();
    conn
}

pub async fn release_locks(mut conn: sqlx::pool::PoolConnection<sqlx::Postgres>) {
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// Runs the flusher until one flush has written what is pending, then stops it.
pub async fn flush(app: &App) {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_secs(3600), stopped);
    stop.send(true).unwrap();
    flusher.await.unwrap();
}
