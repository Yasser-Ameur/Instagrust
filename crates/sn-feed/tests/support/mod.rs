#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, CurrentUser, UserState, session_layer};
use sn_core::{
    ApiError, BoxFut, Bus, Config, FeedConfig, Id, IdGen, MediaView, Metrics, PostKind,
    RateLimiter, RateRule, Role, SocialEvent,
};
use sn_db::testing::TestDb;
use sn_events::EventLog;
use sn_feed::{Feed, Live, PgFeedStore, Source};
use sn_social::{AttachedMedia, Counts, MediaForPosts, PostMeta, PostView, Social};
use tower::ServiceExt;

/// Posts in these tests carry no media; nothing attaches or releases any.
pub struct NoMedia;

impl MediaForPosts for NoMedia {
    fn attach<'a>(
        &'a self,
        _: &'a mut sqlx::PgConnection,
        _: Id,
        _: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<AttachedMedia>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn views<'a>(&'a self, _: &'a [Id]) -> BoxFut<'a, Result<Vec<MediaView>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn image_ref<'a>(
        &'a self,
        _: Id,
    ) -> BoxFut<'a, Result<Option<sn_core::ImageRef>, sqlx::Error>> {
        Box::pin(async { Ok(None) })
    }
    fn release<'a>(
        &'a self,
        _: &'a mut sqlx::PgConnection,
        _: Id,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone)]
pub struct State {
    pub accounts: Accounts,
    pub graph: sn_graph::Graph,
    pub feed: Feed,
    pub limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}
impl FromRef<State> for sn_graph::Graph {
    fn from_ref(s: &State) -> sn_graph::Graph {
        s.graph.clone()
    }
}
impl FromRef<State> for Feed {
    fn from_ref(s: &State) -> Feed {
        s.feed.clone()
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
    pub graph: sn_graph::Graph,
    pub social: Social,
    pub events: EventLog,
    pub feed: Feed,
    pub bus: Bus,
    pub router: Router,
    pub seeds: Arc<IdGen>,
    pub listener: tokio::task::JoinHandle<()>,
}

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

pub fn real_rules() -> Vec<RateRule> {
    Config::for_tests().limits
}

pub fn feed_cfg() -> FeedConfig {
    Config::for_tests().feed
}

/// How many database tests run at once in one test binary (see sn-social's support).
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

pub async fn db_slot_alone() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire_many(2).await.unwrap()
}

/// The application role's pool with `size` connections; a test that opens one runs alone.
pub async fn app_pool(db: &TestDb, size: u32) -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(size)
        .connect_with((*db.app.connect_options()).clone())
        .await
        .unwrap()
}

pub async fn app(db: TestDb, cfg: &FeedConfig, rules: &[RateRule]) -> App {
    let pool = db.app.clone();
    app_on(db, pool, cfg, rules).await
}

pub async fn app_on(db: TestDb, pool: sqlx::PgPool, cfg: &FeedConfig, rules: &[RateRule]) -> App {
    app_with(db, pool, cfg, rules, true).await
}

/// An app whose feed has no `FeedStore` unless `store`.
pub async fn app_with(
    db: TestDb,
    pool: sqlx::PgPool,
    cfg: &FeedConfig,
    rules: &[RateRule],
    store: bool,
) -> App {
    app_probed(db, pool, cfg, rules, store, None).await
}

/// What a probed feed's source was asked, and the faults it is told to inject.
#[derive(Default)]
pub struct Probe {
    calls: Mutex<BTreeMap<&'static str, usize>>,
    /// Milliseconds every counter read waits before it answers.
    pub counts_delay_ms: AtomicU64,
    /// Counter reads fail as a pool timeout would.
    pub counts_fail: AtomicBool,
}

impl Probe {
    pub fn total(&self) -> usize {
        self.calls.lock().unwrap().values().sum()
    }
    pub fn calls(&self) -> BTreeMap<&'static str, usize> {
        self.calls.lock().unwrap().clone()
    }
    pub fn reset(&self) {
        self.calls.lock().unwrap().clear();
    }
    fn hit(&self, name: &'static str) {
        *self.calls.lock().unwrap().entry(name).or_default() += 1;
    }
}

/// The live source, counting every read it is asked for.
struct Counting {
    live: Live,
    probe: Arc<Probe>,
}

type Db<'a, T> = sn_core::BoxFut<'a, Result<T, sqlx::Error>>;

impl Source for Counting {
    fn followee_ids(&self, viewer: Id) -> Db<'_, Vec<Id>> {
        self.probe.hit("followee_ids");
        self.live.followee_ids(viewer)
    }
    fn follower_counts<'a>(&'a self, authors: &'a [Id]) -> Db<'a, HashMap<Id, u64>> {
        self.probe.hit("follower_counts");
        self.live.follower_counts(authors)
    }
    fn followers_dense(&self, author: Id) -> Db<'_, Arc<roaring::RoaringBitmap>> {
        self.probe.hit("followers_dense");
        self.live.followers_dense(author)
    }
    fn followee_posts(&self, viewer: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        self.probe.hit("followee_posts");
        self.live.followee_posts(viewer, before, limit)
    }
    fn author_posts(&self, author: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        self.probe.hit("author_posts");
        self.live.author_posts(author, before, limit)
    }
    fn hidden_set(&self, viewer: Id) -> Db<'_, Arc<roaring::RoaringTreemap>> {
        self.probe.hit("hidden_set");
        self.live.hidden_set(viewer)
    }
    fn not_interested(&self, viewer: Id) -> Db<'_, Arc<roaring::RoaringTreemap>> {
        self.probe.hit("not_interested");
        self.live.not_interested(viewer)
    }
    fn visible_authors<'a>(&'a self, viewer: Id, authors: &'a [Id]) -> Db<'a, HashSet<Id>> {
        self.probe.hit("visible_authors");
        self.live.visible_authors(viewer, authors)
    }
    fn post_meta<'a>(&'a self, ids: &'a [Id]) -> Db<'a, Vec<PostMeta>> {
        self.probe.hit("post_meta");
        self.live.post_meta(ids)
    }
    fn load_counts<'a>(&'a self, ids: &'a [Id]) -> Db<'a, HashMap<Id, Counts>> {
        self.probe.hit("load_counts");
        let delay = self.probe.counts_delay_ms.load(Ordering::SeqCst);
        let fail = self.probe.counts_fail.load(Ordering::SeqCst);
        let inner = self.live.load_counts(ids);
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if fail {
                return Err(sqlx::Error::PoolTimedOut);
            }
            inner.await
        })
    }
    fn recent_public_reels(&self, since: Id, limit: i64) -> Db<'_, Vec<PostMeta>> {
        self.probe.hit("recent_public_reels");
        self.live.recent_public_reels(since, limit)
    }
    fn hydrate<'a>(
        &'a self,
        viewer: &'a CurrentUser,
        ids: &'a [Id],
    ) -> sn_core::BoxFut<'a, Result<Vec<PostView>, ApiError>> {
        self.probe.hit("hydrate");
        self.live.hydrate(viewer, ids)
    }
}

/// An app whose feed reads through a counting source.
pub async fn app_counting(db: TestDb, cfg: &FeedConfig, rules: &[RateRule]) -> (App, Arc<Probe>) {
    let pool = db.app.clone();
    let probe = Arc::new(Probe::default());
    let app = app_probed(db, pool, cfg, rules, true, Some(probe.clone())).await;
    (app, probe)
}

async fn app_probed(
    db: TestDb,
    pool: sqlx::PgPool,
    cfg: &FeedConfig,
    rules: &[RateRule],
    store: bool,
    probe: Option<Arc<Probe>>,
) -> App {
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
    let bus = Bus::new(65_536);
    let graph = sn_graph::Graph::new(
        pool.clone(),
        ids.clone(),
        accounts.clone(),
        bus.clone(),
        &Config::for_tests().safety,
        metrics.clone(),
    );
    let jobs = sn_jobs::JobQueue::new(pool.clone(), ids.clone(), Metrics::new());
    let social = Social::new(
        pool.clone(),
        ids,
        accounts.clone(),
        graph.clone(),
        Arc::new(NoMedia),
        jobs,
        bus.clone(),
        metrics.clone(),
    );
    let events = EventLog::new(pool.clone(), cfg, metrics.clone());
    let feed = match probe {
        Some(probe) => Feed::with_source(
            Arc::new(Counting {
                live: Live {
                    graph: graph.clone(),
                    social: social.clone(),
                },
                probe,
            }),
            events.clone(),
            accounts.clone(),
            cfg,
            metrics.clone(),
        ),
        None => Feed::new(
            graph.clone(),
            social.clone(),
            events.clone(),
            accounts.clone(),
            cfg,
            metrics.clone(),
        ),
    };
    if store {
        feed.set_store(Arc::new(PgFeedStore::new(pool)));
    }
    let listener = feed.spawn_listener(bus.subscribe());
    let router = Router::new()
        .nest(
            "/api/v1",
            sn_feed::router::<State>().merge(sn_graph::router::<State>()),
        )
        .layer(DefaultBodyLimit::max(65_536))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts,
            graph: graph.clone(),
            feed: feed.clone(),
            limiter,
        });
    App {
        db,
        metrics,
        graph,
        social,
        events,
        feed,
        bus,
        router,
        seeds: Arc::new(IdGen::new(1001).unwrap()),
        listener,
    }
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub dense: u32,
    pub sid: String,
    pub session: i64,
    pub minor: bool,
}

impl User {
    pub fn id(&self) -> Id {
        Id::from_i64(self.id)
    }
    /// The session as the session layer would put it in the request.
    pub fn current(&self) -> CurrentUser {
        CurrentUser {
            user_id: self.id(),
            dense_id: self.dense,
            session_id: Id::from_i64(self.session),
            session_created_at: time::OffsetDateTime::now_utc(),
            role: Role::User,
            is_minor: self.minor,
            state: UserState::Active,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Opts {
    pub private: bool,
    pub minor: bool,
    /// Stored home default: 1 chronological, 3 ranked; 0 takes the age default.
    pub home_default: i16,
}

static TOKENS: AtomicU64 = AtomicU64::new(1);

pub async fn seed(app: &App, name: &str) -> User {
    seed_with(app, name, Opts::default()).await
}

/// A user and a live session, straight into the database. Adults store ranked for home and
/// reels, minors chronological and popular, as sign up does.
pub async fn seed_with(app: &App, name: &str, o: Opts) -> User {
    let id = app.seeds.next_id().unwrap().as_i64();
    let (home, reels) = if o.minor { (1i16, 2i16) } else { (3, 3) };
    let home = if o.home_default == 0 {
        home
    } else {
        o.home_default
    };
    let adult_from = if o.minor {
        "current_date + 365"
    } else {
        "current_date - 3650"
    };
    let dense: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, $3, true, {adult_from}, 0, $4, $5, 1, now() - interval '30 days') \
         RETURNING dense_id"
    )))
    .bind(id)
    .bind(name)
    .bind(o.private)
    .bind(home)
    .bind(reels)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    let sid = format!("tok{:040}", TOKENS.fetch_add(1, Ordering::Relaxed));
    let session = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
         VALUES ($1, $2, $3, now() + interval '30 days')",
    )
    .bind(session)
    .bind(id)
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    User {
        id,
        dense: u32::try_from(dense).unwrap(),
        sid,
        session,
        minor: o.minor,
    }
}

pub async fn exec(app: &App, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&app.db.owner)
        .await
        .unwrap();
}

/// A follow row written straight to the table, with no event; `recount` brings the counters
/// in line.
pub async fn follow_row(app: &App, follower: &User, followee: &User) {
    sqlx::query(
        "INSERT INTO follows (follower_id, followee_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(follower.id)
    .bind(followee.id)
    .execute(&app.db.owner)
    .await
    .unwrap();
}

/// Sets every user's follower and following counts from the follows table.
pub async fn recount(app: &App) {
    exec(
        app,
        "INSERT INTO user_counters (user_id, follower_count, following_count) \
         SELECT u.id, (SELECT count(*) FROM follows f WHERE f.followee_id = u.id), \
                (SELECT count(*) FROM follows f WHERE f.follower_id = u.id) FROM users u \
         ON CONFLICT (user_id) DO UPDATE SET follower_count = EXCLUDED.follower_count, \
           following_count = EXCLUDED.following_count",
    )
    .await;
}

#[derive(Clone, Copy, Debug)]
pub struct Post {
    pub id: i64,
    pub feed_id: i64,
    pub author: i64,
}

#[derive(Clone, Copy)]
pub struct PostOpts {
    pub kind: PostKind,
    pub restricted: bool,
    /// How long before now the feed id is minted.
    pub ago: Duration,
    /// Publish on the bus as the publisher does.
    pub emit: bool,
}

impl Default for PostOpts {
    fn default() -> PostOpts {
        PostOpts {
            kind: PostKind::Photo,
            restricted: false,
            ago: Duration::ZERO,
            emit: false,
        }
    }
}

static FEED_SEQ: AtomicU64 = AtomicU64::new(1);

/// A published post written straight to the table, its feed id minted `ago` before now.
pub async fn post_with(app: &App, author: &User, o: PostOpts) -> Post {
    let id = app.seeds.next_id().unwrap().as_i64();
    let ms = sn_feed::now_ms() - i64::try_from(o.ago.as_millis()).unwrap();
    let feed_id = Id::min_at(ms).as_i64()
        + i64::try_from(FEED_SEQ.fetch_add(1, Ordering::Relaxed) % 4096).unwrap();
    let story = o.kind == PostKind::Story;
    sqlx::query(
        "INSERT INTO posts (id, feed_id, author_id, kind, state, restricted, caption, published_at, \
         expires_at, created_at) VALUES ($1, $2, $3, $4, 1, $5, 'a caption', now(), \
         CASE WHEN $6 THEN now() + interval '1 day' END, now())",
    )
    .bind(id)
    .bind(feed_id)
    .bind(author.id)
    .bind(o.kind as i16)
    .bind(o.restricted)
    .bind(story)
    .execute(&app.db.owner)
    .await
    .unwrap();
    if o.emit {
        app.bus.publish(SocialEvent::PostPublished {
            post_id: Id::from_i64(id),
            feed_id: Id::from_i64(feed_id),
            author_id: author.id(),
            author_dense: author.dense,
            kind: o.kind,
            restricted: o.restricted,
        });
    }
    Post {
        id,
        feed_id,
        author: author.id,
    }
}

pub async fn post(app: &App, author: &User) -> Post {
    post_with(app, author, PostOpts::default()).await
}

pub struct Resp {
    pub status: u16,
    pub json: Value,
    pub retry_after: Option<String>,
}

pub async fn get(app: &App, user: &User, path: &str) -> Resp {
    call(&app.router, user, "GET", path).await
}

pub async fn call(router: &Router, user: &User, method: &str, path: &str) -> Resp {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, format!("sid={}", user.sid))
        .header(header::ORIGIN, "http://localhost:5173")
        .header(header::CONTENT_TYPE, "application/json")
        .body(if method == "PUT" {
            Body::from("{}")
        } else {
            Body::empty()
        })
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(header::RETRY_AFTER)
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Resp {
        status,
        json,
        retry_after,
    }
}

/// Post ids of a page, in order.
pub fn ids(page: &sn_feed::FeedPage) -> Vec<i64> {
    page.items.iter().map(|v| v.id.as_i64()).collect()
}

/// Polls `check` every 20 ms until it holds or 10 s pass; the listener applies events on its
/// own task.
pub async fn eventually<F, Fut>(mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if check().await {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Every post id of the viewer's chronological home, page by page.
pub async fn all_home(app: &App, viewer: &User, limit: u32) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let page = app
            .feed
            .home(
                &viewer.current(),
                sn_core::FeedMode::Chronological,
                cursor.as_deref(),
                limit,
            )
            .await
            .unwrap();
        out.extend(ids(&page));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    out
}

/// Every post id of the SQL pull, page by page.
pub async fn all_sql(app: &App, viewer: &User, limit: u32) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let page = app
            .feed
            .home_sql_pull(&viewer.current(), cursor.as_deref(), limit)
            .await
            .unwrap();
        out.extend(ids(&page));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    out
}

/// A value of `name` in the rendered metrics, 0 when absent.
pub fn metric(app: &App, name: &str) -> u64 {
    app.metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
        .unwrap_or(0)
}

/// Follows through the graph's route, as a user would: counters and the bus move with it.
pub async fn follow(app: &App, who: &User, target: &User) {
    let r = call(
        &app.router,
        who,
        "PUT",
        &format!("/api/v1/users/{}/follow", target.id),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.json);
}

pub async fn unfollow(app: &App, who: &User, target: &User) {
    let r = call(
        &app.router,
        who,
        "DELETE",
        &format!("/api/v1/users/{}/follow", target.id),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.json);
}

/// Every post id of the viewer's home in `mode`, page by page.
pub async fn all_pages(app: &App, viewer: &User, mode: sn_core::FeedMode, limit: u32) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let page = app
            .feed
            .home(&viewer.current(), mode, cursor.as_deref(), limit)
            .await
            .unwrap();
        out.extend(ids(&page));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    out
}

/// Every post id of the viewer's reels in `mode`, page by page, from `cursor`.
pub async fn all_reels(
    app: &App,
    viewer: &User,
    mode: sn_core::FeedMode,
    mut cursor: Option<String>,
    limit: u32,
) -> Vec<i64> {
    let mut out = Vec::new();
    for _ in 0..200 {
        let page = app
            .feed
            .reels(&viewer.current(), mode, cursor.as_deref(), limit)
            .await
            .unwrap();
        out.extend(ids(&page));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    out
}
