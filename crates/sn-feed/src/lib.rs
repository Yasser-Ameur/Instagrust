//! The feeds: home (ranked and chronological), reels (ranked and popular) and the story tray
//! (DESIGN 4.2.10, 4.7).
//!
//! Home is served from in-memory timelines filled by fan-out on write, merged at read time with
//! the lists of the big authors the viewer follows (`engine`). Ranked and popular pages order a
//! candidate list once per request id and page through that snapshot. Every page filters the
//! viewer's hidden set and not interested set, keeps only authors the viewer may still see, and
//! hydrates through sn-social, whose SQL applies the visibility rule of THREAT-MODEL section 6
//! again, so a post the viewer may not see is never returned. Impressions go to the event log:
//! a ranked page asks for a profiled request and logs its score and `FEATURES_V1` vector; every
//! other page is logged non-profiled (DECISIONS Revision 27). Minors never get ranked.

mod engine;
mod rank;
mod routes;
mod score;
mod source;
mod stage2;
#[doc(hidden)]
pub mod timeline;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use roaring::RoaringTreemap;
use serde::Serialize;
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, ErrorCode, FeedMode, Id, PostKind, Surface};
use sn_events::{EventLog, ImpressionItem, RequestInfo};
use sn_social::Counts;

pub use engine::Store;
#[doc(hidden)]
pub use engine::{Engine, now_ms};
pub use routes::router;
pub use source::{FeedStore, PgFeedStore};
#[doc(hidden)]
pub use source::{Live, Source};
pub use stage2::Stage2;

use crate::engine::{Cfg, EngineMetrics};
use crate::rank::{CHRONO_MODEL, FeatureInput, POPULAR_MODEL, RANKED_MODEL};
use crate::stage2::{FRESH_HOURS, HEAD, Slot, shape};
use crate::timeline::{Entry, Merge, shown};

/// The highest fan-out threshold honoured. A follower bitmap weighs at most 82 bytes a follower
/// plus 1,024 (DESIGN 4.7.1), so 250,000 followers weigh under the 24 MiB cap of sn-graph's
/// follower cache whatever their dense ids, and fan-out never reads an author too big for it.
pub const MAX_FANOUT_THRESHOLD: u32 = 250_000;
/// How long a ranked or popular snapshot lives, and what all of them may weigh (design choices).
const SNAPSHOT_TTL: Duration = Duration::from_secs(600);
const SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// The popular reels: how many, how often recomputed (design choices), and the most one read
/// of `Social::recent_public_reels` returns.
const POPULAR_TOP: usize = 2_000;
const POPULAR_EVERY: Duration = Duration::from_secs(60);
const REELS_READ: i64 = 1_000;
/// Page sizes (DESIGN 4.4.1, 4.4.3).
pub const MAX_LIMIT: u32 = 50;

#[derive(Debug, Clone, Serialize)]
pub struct FeedPage {
    pub items: Vec<sn_social::PostView>,
    pub next_cursor: Option<String>,
    pub request_id: String,
    pub mode: FeedMode,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoryTrayEntry {
    pub user: UserBrief,
    pub latest_story_at: String,
    pub story_count: i64,
}

/// One candidate of a ranked or popular page.
#[derive(Clone, Copy, Debug)]
struct Cand {
    post_id: Id,
    author_id: Id,
    feed_id: Id,
    kind: PostKind,
    caption_chars: i32,
    score: f32,
}

/// A ranked or popular request's ordered candidates. Reels snapshots share the popular list.
struct Snapshot {
    viewer: Id,
    surface: Surface,
    mode: FeedMode,
    profiled: bool,
    /// The model version logged with the impressions of its pages.
    model: Arc<str>,
    items: Arc<Vec<Cand>>,
    shared: bool,
}

/// Why a ranked request was served by the plain feed instead (`sn_rank_requests_total`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fallback {
    /// Ranking is on and no model could be loaded.
    NoModel,
    /// Ranking is on and its files are older than the days the operator declared.
    StaleModel,
    /// A read failed or the model refused its input.
    Error,
    /// Ranking spent its budget.
    Timeout,
}

type Clock = Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>;

/// Whether stage 2 orders the ranked feeds.
#[derive(Clone)]
enum Stage2State {
    Off,
    Missing,
    Stale,
    Ready(Arc<Stage2>),
}

struct RankCounters {
    ranked: sn_core::Counter,
    no_model: sn_core::Counter,
    stale_model: sn_core::Counter,
    error: sn_core::Counter,
    timeout: sn_core::Counter,
    micros: sn_core::Histogram,
}

#[derive(Clone)]
pub struct Feed {
    inner: Arc<Inner>,
}

struct Inner {
    engine: Engine,
    events: EventLog,
    accounts: sn_accounts::Accounts,
    store: OnceLock<Arc<dyn FeedStore>>,
    snapshots: moka::sync::Cache<u128, Arc<Snapshot>>,
    popular: tokio::sync::Mutex<Option<(Instant, Arc<Vec<Cand>>)>>,
    ranked_enabled: bool,
    /// Stage 2: `Off` until `enable_stage2`, then what it loaded; `Ready` turns into `Stale` for
    /// good once the files reach the age the operator declared.
    stage2: std::sync::RwLock<Stage2State>,
    /// What the age of the stage 2 files is read against; the system clock unless a test sets one.
    clock: OnceLock<Clock>,
    rank: RankCounters,
    ranked_window_hours: u32,
    reels_window_days: u32,
    limited: sn_core::Counter,
    tray_unwired: std::sync::atomic::AtomicBool,
    serve_unwired: std::sync::atomic::AtomicBool,
}

fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

fn validation(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

fn bad_cursor() -> ApiError {
    ApiError::new(
        ErrorCode::BadRequest,
        "the cursor is not one this server handed out",
    )
}

fn page_size(limit: u32) -> usize {
    usize::try_from(limit.clamp(1, MAX_LIMIT)).unwrap_or(20)
}

fn rfc3339_ms(unix_ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_ms) * 1_000_000)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

impl Feed {
    pub fn new(
        graph: sn_graph::Graph,
        social: sn_social::Social,
        events: EventLog,
        accounts: sn_accounts::Accounts,
        cfg: &sn_core::FeedConfig,
        metrics: sn_core::Metrics,
    ) -> Feed {
        let source = Arc::new(Live { graph, social });
        Feed::with_source(source, events, accounts, cfg, metrics)
    }

    /// A feed over any source: the unit tests, and the integration tests that count reads.
    #[doc(hidden)]
    pub fn with_source(
        source: Arc<dyn Source>,
        events: EventLog,
        accounts: sn_accounts::Accounts,
        cfg: &sn_core::FeedConfig,
        metrics: sn_core::Metrics,
    ) -> Feed {
        if cfg.fanout_follower_threshold > MAX_FANOUT_THRESHOLD {
            tracing::warn!(
                configured = cfg.fanout_follower_threshold,
                used = MAX_FANOUT_THRESHOLD,
                "feed.fanout_follower_threshold is above what fan-out honours"
            );
        }
        let engine_cfg = Cfg {
            capacity: cfg.timeline_capacity.max(1),
            threshold: u64::from(cfg.fanout_follower_threshold.min(MAX_FANOUT_THRESHOLD)),
        };
        let engine = Engine::new(
            source,
            engine_cfg,
            cfg.timeline_cache_bytes,
            Duration::from_secs(u64::from(cfg.timeline_idle_days.max(1)) * 86_400),
            EngineMetrics::new(&metrics),
        );
        let snapshots = moka::sync::Cache::builder()
            .max_capacity(SNAPSHOT_BYTES)
            .weigher(|_: &u128, s: &Arc<Snapshot>| {
                let own = if s.shared { 0 } else { s.items.len() };
                u32::try_from(96 + own * std::mem::size_of::<Cand>()).unwrap_or(u32::MAX)
            })
            .time_to_live(SNAPSHOT_TTL)
            .build();
        Feed {
            inner: Arc::new(Inner {
                engine,
                events,
                accounts,
                store: OnceLock::new(),
                snapshots,
                popular: tokio::sync::Mutex::new(None),
                ranked_enabled: cfg.ranked_enabled,
                stage2: std::sync::RwLock::new(Stage2State::Off),
                clock: OnceLock::new(),
                rank: RankCounters {
                    ranked: metrics.counter("sn_rank_requests_total", &[("result", "ranked")]),
                    no_model: metrics.counter("sn_rank_requests_total", &[("result", "no_model")]),
                    stale_model: metrics
                        .counter("sn_rank_requests_total", &[("result", "stale_model")]),
                    error: metrics.counter("sn_rank_requests_total", &[("result", "error")]),
                    timeout: metrics.counter("sn_rank_requests_total", &[("result", "timeout")]),
                    micros: metrics.histogram("sn_rank_duration_us", &[]),
                },
                ranked_window_hours: cfg.ranked_window_hours,
                reels_window_days: cfg.reels_window_days.max(1),
                limited: metrics.counter("sn_rate_limited_total", &[("action", "feed")]),
                tray_unwired: std::sync::atomic::AtomicBool::new(false),
                serve_unwired: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    /// Sets the reads the consumed crates do not offer yet: the stored mode defaults, the story
    /// authors and the check of what may be served. Set once; a second call is ignored. Without
    /// it everything fails closed: the default is chronological and popular, the tray is empty
    /// and no page serves a post.
    pub fn set_store(&self, store: Arc<dyn FeedStore>) {
        if self.inner.store.set(store).is_err() {
            tracing::warn!("the feed store was already set");
        }
    }

    /// Turns stage 2 ranking on (`rank.enabled`). With `Err`, ranking is on and has no model to
    /// use, so every ranked request falls back to the plain feed and is counted: as `no_model`,
    /// or as `stale_model` when the files are older than the days the operator declared. One
    /// line is logged here, when the files are loaded, and none per request. A model that loaded
    /// is used until its oldest file reaches that age, which every request checks against the
    /// clock; it then stays unused until the server restarts. Set once.
    pub fn enable_stage2(&self, loaded: Result<Stage2, sn_rank::RankError>) {
        let loaded = match loaded {
            Ok(s) => Stage2State::Ready(Arc::new(s)),
            Err(sn_rank::RankError::Stale(why)) => {
                tracing::warn!(
                    reason = %why,
                    "stage 2 ranking is not used: its files are older than rank.records_days, so \
                     Ranked uses the plain order until the model is rebuilt"
                );
                Stage2State::Stale
            }
            Err(e) => {
                tracing::error!(error = %e, "stage 2 ranking is on and has no model");
                Stage2State::Missing
            }
        };
        let mut state = self
            .inner
            .stage2
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, Stage2State::Off) {
            *state = loaded;
        } else {
            tracing::warn!("stage 2 was already set");
        }
    }

    /// Replaces the system clock the age of the stage 2 files is read against. Set once.
    pub fn set_clock(&self, clock: Clock) {
        if self.inner.clock.set(clock).is_err() {
            tracing::warn!("the feed clock was already set");
        }
    }

    fn now_time(&self) -> std::time::SystemTime {
        self.inner
            .clock
            .get()
            .map_or_else(std::time::SystemTime::now, |clock| clock())
    }

    /// Whether a model orders the ranked feeds right now: loaded, and its files below the age
    /// `rank.records_days` allows. `/meta` reads this, so a page says a model orders the feed only
    /// while it does.
    pub fn stage2_in_use(&self) -> bool {
        matches!(self.stage2_state(), Stage2State::Ready(_))
    }

    fn stage2_state(&self) -> Stage2State {
        let state = self
            .inner
            .stage2
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match &state {
            Stage2State::Ready(s2) if s2.expired(self.now_time()) => self.age_out(s2),
            _ => state,
        }
    }

    /// Ends the use of `s2` for good: the state becomes `Stale`, which holds neither the model
    /// nor the user vectors, so they are freed once the requests still running with them end. One
    /// warning is logged, by whichever request sees it first. The cached pages ordered by the
    /// model go with it.
    fn age_out(&self, s2: &Arc<Stage2>) -> Stage2State {
        let mut state = self
            .inner
            .stage2
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(&*state, Stage2State::Ready(cur) if Arc::ptr_eq(cur, s2)) {
            *state = Stage2State::Stale;
            tracing::warn!(
                "stage 2 ranking stopped: its files reached the age rank.records_days allows, so \
                 Ranked uses the plain order until the models are rebuilt and the server restarts"
            );
            drop(state);
            self.inner.snapshots.invalidate_all();
        }
        Stage2State::Stale
    }

    /// Counts a ranked request the plain feed answered.
    fn fell_back(&self, why: Fallback) {
        let c = &self.inner.rank;
        match why {
            Fallback::NoModel => c.no_model.inc(),
            Fallback::StaleModel => c.stale_model.inc(),
            Fallback::Error => c.error.inc(),
            Fallback::Timeout => c.timeout.inc(),
        }
    }

    fn source(&self) -> &dyn Source {
        self.inner.engine.source.as_ref()
    }

    /// Reads the bus until it closes. A lagged receiver clears every timeline, author list and
    /// follower bitmap of the feed, and reads rebuild them.
    pub fn spawn_listener(
        &self,
        rx: tokio::sync::broadcast::Receiver<sn_core::SocialEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let feed = self.clone();
        tokio::spawn(async move { feed.inner.engine.listen(rx).await })
    }

    /// Drops every timeline and list kept in memory, as a lagged listener does; each is built
    /// again on demand. For a listener that stopped and missed events.
    pub fn clear(&self) {
        self.inner.engine.clear();
    }

    /// The mode a request without `mode` gets: the user's stored default, lowered to
    /// chronological (home) or popular (reels) for a minor or while ranked is turned off. With
    /// no store, no row or a stored value outside the known modes, it is the mode that profiles
    /// nothing.
    pub async fn default_mode(
        &self,
        viewer: &CurrentUser,
        surface: Surface,
    ) -> Result<FeedMode, ApiError> {
        let stored = match self.inner.store.get() {
            Some(store) => store
                .mode_defaults(viewer.user_id)
                .await
                .map_err(db("reading the feed mode defaults"))?,
            None => None,
        };
        let (home, reels) = stored.unwrap_or((FeedMode::Chronological, FeedMode::Popular));
        let (wanted, plain) = match surface {
            Surface::Reels => (reels, FeedMode::Popular),
            _ => (home, FeedMode::Chronological),
        };
        let ranked_ok = !viewer.is_minor && self.inner.ranked_enabled;
        Ok(match wanted {
            FeedMode::Ranked if ranked_ok => FeedMode::Ranked,
            _ => plain,
        })
    }

    /// 422 for a mode the surface does not have, and for ranked to a minor or while turned off.
    fn check_mode(
        &self,
        viewer: &CurrentUser,
        mode: FeedMode,
        surface: Surface,
    ) -> Result<(), ApiError> {
        match (surface, mode) {
            (Surface::Reels, FeedMode::Chronological) => {
                Err(validation("mode must be ranked or popular"))
            }
            (Surface::Home, FeedMode::Popular) => {
                Err(validation("mode must be ranked or chronological"))
            }
            (_, FeedMode::Ranked) if viewer.is_minor => {
                Err(validation("ranked mode is not offered to minors"))
            }
            (_, FeedMode::Ranked) if !self.inner.ranked_enabled => {
                Err(validation("ranked mode is turned off"))
            }
            _ => Ok(()),
        }
    }

    pub async fn home(
        &self,
        viewer: &CurrentUser,
        mode: FeedMode,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<FeedPage, ApiError> {
        self.check_mode(viewer, mode, Surface::Home)?;
        let limit = page_size(limit);
        match mode {
            FeedMode::Ranked => self.ranked_home(viewer, cursor, limit).await,
            _ => self.chronological(viewer, cursor, limit).await,
        }
    }

    pub async fn reels(
        &self,
        viewer: &CurrentUser,
        mode: FeedMode,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<FeedPage, ApiError> {
        self.check_mode(viewer, mode, Surface::Reels)?;
        let limit = page_size(limit);
        if let Some(page) = self
            .snapshot_page(viewer, Surface::Reels, mode, cursor, limit)
            .await?
        {
            return Ok(page);
        }
        let list = self
            .popular()
            .await
            .map_err(db("ranking the popular reels"))?;
        // Stage 2 orders the ranked reels when it is on. Whatever goes wrong with it, the
        // request is served as popular, which profiles nothing.
        let mut mode = mode;
        let mut items = list.clone();
        let mut shared = true;
        let mut model: Arc<str> = Arc::from(if mode == FeedMode::Ranked {
            RANKED_MODEL
        } else {
            POPULAR_MODEL
        });
        if mode == FeedMode::Ranked {
            match self.stage2_state() {
                Stage2State::Off => {}
                Stage2State::Missing => {
                    self.fell_back(Fallback::NoModel);
                    mode = FeedMode::Popular;
                }
                Stage2State::Stale => {
                    self.fell_back(Fallback::StaleModel);
                    mode = FeedMode::Popular;
                }
                Stage2State::Ready(s2) => match self.stage2_reels(viewer, &s2, &list).await {
                    Ok(ordered) => {
                        items = Arc::new(ordered);
                        shared = false;
                        model = s2.model.clone();
                    }
                    Err(why) => {
                        self.fell_back(why);
                        mode = FeedMode::Popular;
                    }
                },
            }
            if mode == FeedMode::Popular {
                model = Arc::from(POPULAR_MODEL);
            }
        }
        let req = self
            .inner
            .events
            .issue_request(viewer, mode == FeedMode::Ranked);
        let snap = Arc::new(Snapshot {
            viewer: viewer.user_id,
            surface: Surface::Reels,
            mode,
            profiled: req.profiled,
            model,
            items,
            shared,
        });
        self.inner
            .snapshots
            .insert(u128::from_be_bytes(req.request_id), snap.clone());
        self.serve(viewer, &snap, req.request_id, 0, limit).await
    }

    /// Followees with a live story, hidden authors removed, the newest story first.
    pub async fn story_tray(&self, viewer: &CurrentUser) -> Result<Vec<StoryTrayEntry>, ApiError> {
        let Some(store) = self.inner.store.get() else {
            if !self
                .inner
                .tray_unwired
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                tracing::warn!("the story tray has no feed store set; it answers empty");
            }
            return Ok(Vec::new());
        };
        let followees = self
            .source()
            .followee_ids(viewer.user_id)
            .await
            .map_err(db("reading followees"))?;
        let rows = store
            .story_authors(&followees)
            .await
            .map_err(db("reading story authors"))?;
        let hidden = self
            .source()
            .hidden_set(viewer.user_id)
            .await
            .map_err(db("reading the hidden set"))?;
        let mut rows: Vec<(Id, Id, i64)> = rows
            .into_iter()
            .filter(|(a, _, _)| !u64::try_from(a.as_i64()).is_ok_and(|a| hidden.contains(a)))
            .collect();
        let authors: Vec<Id> = rows.iter().map(|r| r.0).collect();
        let visible = self
            .source()
            .visible_authors(viewer.user_id, &authors)
            .await
            .map_err(db("checking story authors"))?;
        rows.retain(|r| visible.contains(&r.0));
        rows.sort_by_key(|r| std::cmp::Reverse(r.1));
        let authors: Vec<Id> = rows.iter().map(|r| r.0).collect();
        let briefs: HashMap<Id, UserBrief> = self
            .inner
            .accounts
            .briefs(&authors)
            .await?
            .into_iter()
            .map(|b| (b.id, b))
            .collect();
        Ok(rows
            .into_iter()
            .filter_map(|(a, feed_id, n)| {
                Some(StoryTrayEntry {
                    user: briefs.get(&a)?.clone(),
                    latest_story_at: rfc3339_ms(feed_id.unix_ms()),
                    story_count: n,
                })
            })
            .collect())
    }

    /// Bench builds only (feature "bench"): forces the SQL pull path for baseline B-P1a.
    #[cfg(feature = "bench")]
    pub async fn home_sql_pull(
        &self,
        viewer: &CurrentUser,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<FeedPage, ApiError> {
        let limit = page_size(limit);
        let before = parse_feed_cursor(cursor)?;
        let (hidden, not_interested) = self.filters(viewer.user_id).await?;
        let mut entries = Vec::new();
        self.sql_fill(
            viewer,
            before,
            &mut entries,
            limit + 1,
            &hidden,
            &not_interested,
        )
        .await?;
        let more = entries.len() > limit;
        entries.truncate(limit);
        self.chrono_page(viewer, entries, more).await
    }

    async fn filters(
        &self,
        viewer: Id,
    ) -> Result<(Arc<RoaringTreemap>, Arc<RoaringTreemap>), ApiError> {
        let hidden = self
            .source()
            .hidden_set(viewer)
            .await
            .map_err(db("reading the hidden set"))?;
        let not_interested = self
            .source()
            .not_interested(viewer)
            .await
            .map_err(db("reading the not interested set"))?;
        Ok((hidden, not_interested))
    }

    /// Keeps the entries whose authors the viewer may still see.
    async fn keep_visible<T>(
        &self,
        viewer: Id,
        items: Vec<T>,
        author: impl Fn(&T) -> Id,
    ) -> Result<Vec<T>, ApiError> {
        if items.is_empty() {
            return Ok(items);
        }
        let mut authors: Vec<Id> = items.iter().map(&author).collect();
        authors.sort_unstable();
        authors.dedup();
        let visible = self
            .source()
            .visible_authors(viewer, &authors)
            .await
            .map_err(db("checking authors"))?;
        Ok(items
            .into_iter()
            .filter(|i| visible.contains(&author(i)))
            .collect())
    }

    /// Keeps the items the viewer may see now: authors still visible, and posts that are still
    /// published, neither they nor their authors restricted and, on home, by an author the
    /// viewer still follows. Every page passes through here, whatever its source and age.
    async fn admit<T>(
        &self,
        viewer: Id,
        items: Vec<T>,
        author: impl Fn(&T) -> Id,
        post: impl Fn(&T) -> Id,
        home: bool,
    ) -> Result<Vec<T>, ApiError> {
        let items = self.keep_visible(viewer, items, author).await?;
        if items.is_empty() {
            return Ok(items);
        }
        let Some(store) = self.inner.store.get() else {
            if !self
                .inner
                .serve_unwired
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                tracing::warn!("the feed has no store set; it serves no post");
            }
            return Ok(Vec::new());
        };
        let ids: Vec<Id> = items.iter().map(&post).collect();
        let ok = store
            .servable(&ids, home.then_some(viewer))
            .await
            .map_err(db("checking posts"))?;
        Ok(items
            .into_iter()
            .filter(|i| ok.contains(&post(i)))
            .collect())
    }

    /// Fills `out` up to `target` from the SQL pull below `below`, filtered as the merge is.
    async fn sql_fill(
        &self,
        viewer: &CurrentUser,
        mut below: Option<i64>,
        out: &mut Vec<Entry>,
        target: usize,
        hidden: &RoaringTreemap,
        not_interested: &RoaringTreemap,
    ) -> Result<(), ApiError> {
        while out.len() < target {
            let need = target - out.len();
            let rest = self
                .source()
                .followee_posts(
                    viewer.user_id,
                    below.map(Id::from_i64),
                    i64::try_from(need).unwrap_or(i64::MAX),
                )
                .await
                .map_err(db("reading the home feed"))?;
            let Some(last) = rest.last() else {
                break;
            };
            below = Some(last.feed_id.as_i64());
            let exhausted = rest.len() < need;
            let batch: Vec<Entry> = rest
                .iter()
                .filter(|p| !p.restricted && p.kind != PostKind::Story)
                .map(engine::entry_of)
                .filter(|e| shown(e, hidden, not_interested))
                .collect();
            let batch = self
                .admit(
                    viewer.user_id,
                    batch,
                    |e| Id::from_i64(e.author_id),
                    |e| Id::from_i64(e.post_id),
                    true,
                )
                .await?;
            out.extend(batch);
            if exhausted {
                break;
            }
        }
        Ok(())
    }

    /// The entries of a chronological page below `before`, and whether more follow (DESIGN
    /// 4.7.1 "Home read"). The merge is trusted down to the floor of its lists; below it the
    /// page continues with the SQL pull.
    async fn chrono_entries(
        &self,
        viewer: &CurrentUser,
        before: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<Entry>, bool), ApiError> {
        let engine = &self.inner.engine;
        let (lists, floor) = engine
            .home_lists(viewer.user_id, viewer.dense_id)
            .await
            .map_err(db("building the timeline"))?;
        let (hidden, not_interested) = self.filters(viewer.user_id).await?;
        let target = limit + 1;
        let mut merge = Merge::new(lists, before);
        let mut out: Vec<Entry> = Vec::with_capacity(target);
        let mut ended = false;
        while !ended && out.len() < target {
            let mut batch = Vec::new();
            while out.len() + batch.len() < target {
                match merge.next() {
                    Some(e) if e.feed_id >= floor => {
                        if shown(&e, &hidden, &not_interested) {
                            batch.push(e);
                        }
                    }
                    _ => {
                        ended = true;
                        break;
                    }
                }
            }
            let batch = self
                .admit(
                    viewer.user_id,
                    batch,
                    |e| Id::from_i64(e.author_id),
                    |e| Id::from_i64(e.post_id),
                    true,
                )
                .await?;
            out.extend(batch);
        }
        if out.len() < target && floor > i64::MIN {
            let below = before.map_or(floor, |b| b.min(floor));
            self.sql_fill(
                viewer,
                Some(below),
                &mut out,
                target,
                &hidden,
                &not_interested,
            )
            .await?;
        }
        let more = out.len() > limit;
        out.truncate(limit);
        Ok((out, more))
    }

    async fn chronological(
        &self,
        viewer: &CurrentUser,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<FeedPage, ApiError> {
        let before = parse_feed_cursor(cursor)?;
        let (entries, more) = self.chrono_entries(viewer, before, limit).await?;
        self.chrono_page(viewer, entries, more).await
    }

    /// Hydrates and logs a chronological page, non-profiled; the cursor is the last feed id.
    async fn chrono_page(
        &self,
        viewer: &CurrentUser,
        entries: Vec<Entry>,
        more: bool,
    ) -> Result<FeedPage, ApiError> {
        let ids: Vec<Id> = entries.iter().map(|e| Id::from_i64(e.post_id)).collect();
        let items = self.source().hydrate(viewer, &ids).await?;
        let req = self.inner.events.issue_request(viewer, false);
        let kinds: HashMap<Id, (Id, PostKind)> = items
            .iter()
            .map(|v| (v.id, (v.author.id, kind_of(&v.kind))))
            .collect();
        let logged: Vec<ImpressionItem> = items
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let (author_id, post_kind) = *kinds.get(&v.id)?;
                Some(ImpressionItem {
                    post_id: v.id,
                    author_id,
                    post_kind,
                    position: i16::try_from(i).unwrap_or(i16::MAX),
                    score: None,
                    features: None,
                })
            })
            .collect();
        self.inner.events.log_impressions(
            viewer,
            &req,
            Surface::Home,
            FeedMode::Chronological,
            CHRONO_MODEL,
            &logged,
        );
        let next_cursor = if more {
            entries.last().map(|e| e.feed_id.to_string())
        } else {
            None
        };
        Ok(FeedPage {
            items,
            next_cursor,
            request_id: rank::hex(&req.request_id),
            mode: FeedMode::Chronological,
        })
    }

    /// The page a cursor names when its snapshot still lives and belongs to this viewer,
    /// surface and mode; None for a fresh first page.
    async fn snapshot_page(
        &self,
        viewer: &CurrentUser,
        surface: Surface,
        mode: FeedMode,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<Option<FeedPage>, ApiError> {
        let Some(cursor) = cursor else {
            return Ok(None);
        };
        let (request_id, offset) = rank::parse_cursor(cursor).ok_or_else(bad_cursor)?;
        let Some(snap) = self.inner.snapshots.get(&u128::from_be_bytes(request_id)) else {
            return Ok(None);
        };
        if snap.viewer != viewer.user_id || snap.surface != surface || snap.mode != mode {
            return Ok(None);
        }
        // A page ordered by the model is not served once the model is no longer in use: asking
        // for the state also ages a model out that has reached its limit, so the next page comes
        // from the plain feed with a cursor of its own.
        let by_model = ![RANKED_MODEL, POPULAR_MODEL, CHRONO_MODEL].contains(&&*snap.model);
        if by_model
            && !matches!(self.stage2_state(), Stage2State::Ready(s2) if s2.model == snap.model)
        {
            return Ok(None);
        }
        Ok(Some(
            self.serve(viewer, &snap, request_id, offset, limit).await?,
        ))
    }

    async fn ranked_home(
        &self,
        viewer: &CurrentUser,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<FeedPage, ApiError> {
        if let Some(page) = self
            .snapshot_page(viewer, Surface::Home, FeedMode::Ranked, cursor, limit)
            .await?
        {
            return Ok(page);
        }
        let stage2 = match self.stage2_state() {
            Stage2State::Off => None,
            Stage2State::Missing => {
                self.fell_back(Fallback::NoModel);
                return self.chronological(viewer, None, limit).await;
            }
            Stage2State::Stale => {
                self.fell_back(Fallback::StaleModel);
                return self.chronological(viewer, None, limit).await;
            }
            Stage2State::Ready(s2) => Some(s2),
        };
        let engine = &self.inner.engine;
        let (lists, floor) = engine
            .home_lists(viewer.user_id, viewer.dense_id)
            .await
            .map_err(db("building the timeline"))?;
        let (hidden, not_interested) = self.filters(viewer.user_id).await?;
        let ids: Vec<Id> = Merge::new(lists, None)
            .take_while(|e| e.feed_id >= floor)
            .filter(|e| shown(e, &hidden, &not_interested))
            .map(|e| Id::from_i64(e.post_id))
            .collect();
        let metas = self
            .source()
            .post_meta(&ids)
            .await
            .map_err(db("reading post metadata"))?;
        let metas: Vec<_> = metas
            .into_iter()
            .filter(|m| !m.restricted && m.kind != PostKind::Story)
            .collect();
        let metas = self
            .admit(viewer.user_id, metas, |m| m.author_id, |m| m.post_id, true)
            .await?;
        let now = now_ms();
        let window = f64::from(self.inner.ranked_window_hours);
        let (recent, old): (Vec<_>, Vec<_>) = metas
            .into_iter()
            .partition(|m| rank::age_hours(m.feed_id.unix_ms(), now) <= window);
        let cand = |m: &sn_social::PostMeta, score: f64| Cand {
            post_id: m.post_id,
            author_id: m.author_id,
            feed_id: m.feed_id,
            kind: m.kind,
            caption_chars: m.caption_chars,
            score: score as f32,
        };
        let mut model: Arc<str> = Arc::from(RANKED_MODEL);
        let items: Vec<Cand> = if let Some(s2) = stage2 {
            // The newest `HEAD` of the window are ranked; the rest follow in feed order.
            let (mut recent, mut old) = (recent, old);
            recent.sort_by_key(|m| std::cmp::Reverse(m.feed_id));
            old.sort_by_key(|m| std::cmp::Reverse(m.feed_id));
            let mut cands: Vec<Cand> = recent.iter().map(|m| cand(m, 0.0)).collect();
            let spill = cands.split_off(cands.len().min(HEAD));
            match self
                .run_stage2(&s2, self.stage2_order(viewer, Surface::Home, &s2, cands))
                .await
            {
                Ok(mut ordered) => {
                    ordered.extend(spill);
                    ordered.extend(old.iter().map(|m| cand(m, 0.0)));
                    model = s2.model.clone();
                    ordered
                }
                Err(why) => {
                    self.fell_back(why);
                    return self.chronological(viewer, None, limit).await;
                }
            }
        } else {
            let recent_ids: Vec<Id> = recent.iter().map(|m| m.post_id).collect();
            let counts = self
                .source()
                .load_counts(&recent_ids)
                .await
                .map_err(db("reading post counters"))?;
            let mut items: Vec<Cand> = recent
                .iter()
                .map(|m| {
                    let c = counts.get(&m.post_id).copied().unwrap_or_default();
                    cand(
                        m,
                        rank::score(&c, rank::age_hours(m.feed_id.unix_ms(), now)),
                    )
                })
                .collect();
            items.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.feed_id.cmp(&a.feed_id)));
            items.extend(old.iter().map(|m| cand(m, 0.0)));
            items
        };
        let req = self.inner.events.issue_request(viewer, true);
        let snap = Arc::new(Snapshot {
            viewer: viewer.user_id,
            surface: Surface::Home,
            mode: FeedMode::Ranked,
            profiled: req.profiled,
            model,
            items: Arc::new(items),
            shared: false,
        });
        self.inner
            .snapshots
            .insert(u128::from_be_bytes(req.request_id), snap.clone());
        self.serve(viewer, &snap, req.request_id, 0, limit).await
    }

    /// The top reels of the last `reels_window_days` by score, recomputed at most every 60 s;
    /// concurrent readers wait for one computation.
    async fn popular(&self) -> Result<Arc<Vec<Cand>>, sqlx::Error> {
        let mut held = self.inner.popular.lock().await;
        if let Some((at, list)) = held.as_ref()
            && at.elapsed() < POPULAR_EVERY
        {
            return Ok(list.clone());
        }
        let now = now_ms();
        let since = Id::min_at(now - i64::from(self.inner.reels_window_days) * 86_400_000);
        let metas = self.source().recent_public_reels(since, REELS_READ).await?;
        let ids: Vec<Id> = metas.iter().map(|m| m.post_id).collect();
        let counts = self.source().load_counts(&ids).await?;
        let mut list: Vec<Cand> = metas
            .iter()
            .filter(|m| !m.restricted && m.kind == PostKind::Reel)
            .map(|m| {
                let c = counts.get(&m.post_id).copied().unwrap_or_default();
                Cand {
                    post_id: m.post_id,
                    author_id: m.author_id,
                    feed_id: m.feed_id,
                    kind: m.kind,
                    caption_chars: m.caption_chars,
                    score: rank::score(&c, rank::age_hours(m.feed_id.unix_ms(), now)) as f32,
                }
            })
            .collect();
        list.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.feed_id.cmp(&a.feed_id)));
        list.truncate(POPULAR_TOP);
        let list = Arc::new(list);
        *held = Some((Instant::now(), list.clone()));
        Ok(list)
    }

    /// One page of a snapshot from `offset`: filtered again, hydrated and logged.
    async fn serve(
        &self,
        viewer: &CurrentUser,
        snap: &Snapshot,
        request_id: [u8; 16],
        offset: usize,
        limit: usize,
    ) -> Result<FeedPage, ApiError> {
        let (hidden, not_interested) = self.filters(viewer.user_id).await?;
        let mut chosen: Vec<(usize, Cand)> = Vec::with_capacity(limit);
        let mut items = Vec::with_capacity(limit);
        let mut next = offset;
        // Candidates filtered since the snapshot was taken leave gaps: read on until the page
        // is full or the snapshot ends, so a cursor is only handed out while items remain.
        while items.len() < limit && next < snap.items.len() {
            let want = limit - items.len();
            let mut batch: Vec<(usize, Cand)> = Vec::with_capacity(want);
            while batch.len() < want
                && let Some(c) = snap.items.get(next)
            {
                let e = Entry {
                    feed_id: c.feed_id.as_i64(),
                    post_id: c.post_id.as_i64(),
                    author_id: c.author_id.as_i64(),
                };
                if shown(&e, &hidden, &not_interested) {
                    batch.push((next, *c));
                }
                next += 1;
            }
            let batch = self
                .admit(
                    viewer.user_id,
                    batch,
                    |(_, c)| c.author_id,
                    |(_, c)| c.post_id,
                    snap.surface == Surface::Home,
                )
                .await?;
            let ids: Vec<Id> = batch.iter().map(|(_, c)| c.post_id).collect();
            let views = self.source().hydrate(viewer, &ids).await?;
            let served: HashSet<Id> = views.iter().map(|v| v.id).collect();
            chosen.extend(
                batch
                    .into_iter()
                    .filter(|(_, c)| served.contains(&c.post_id)),
            );
            items.extend(views);
        }
        let req = RequestInfo {
            request_id,
            profiled: snap.profiled,
        };
        let logged = if snap.mode == FeedMode::Ranked {
            self.ranked_items(viewer, snap.surface, &chosen).await?
        } else {
            chosen
                .iter()
                .map(|(pos, c)| ImpressionItem {
                    post_id: c.post_id,
                    author_id: c.author_id,
                    post_kind: c.kind,
                    position: i16::try_from(*pos).unwrap_or(i16::MAX),
                    score: None,
                    features: None,
                })
                .collect()
        };
        self.inner.events.log_impressions(
            viewer,
            &req,
            snap.surface,
            snap.mode,
            &snap.model,
            &logged,
        );
        let next_cursor = (next < snap.items.len()).then(|| rank::format_cursor(&request_id, next));
        Ok(FeedPage {
            items,
            next_cursor,
            request_id: rank::hex(&request_id),
            mode: snap.mode,
        })
    }

    /// The `FEATURES_V1` vector of each candidate, with the position given for it: three reads
    /// for the whole list (counters, follower counts and, off home, the viewer's followees), and
    /// the viewer's affinity, cached per viewer.
    async fn feature_rows(
        &self,
        viewer: &CurrentUser,
        surface: Surface,
        cands: &[Cand],
        position: impl Fn(usize) -> i16,
    ) -> Result<Vec<Vec<f32>>, ApiError> {
        if cands.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Id> = cands.iter().map(|c| c.post_id).collect();
        let mut authors: Vec<Id> = cands.iter().map(|c| c.author_id).collect();
        authors.sort_unstable();
        authors.dedup();
        let counts = self
            .source()
            .load_counts(&ids)
            .await
            .map_err(db("reading post counters"))?;
        let followers = self
            .source()
            .follower_counts(&authors)
            .await
            .map_err(db("reading follower counts"))?;
        let affinity = self
            .inner
            .events
            .affinity(viewer.user_id)
            .await
            .map_err(db("reading affinity"))?;
        // A home item passed the follow check at serve time; reels may hold anyone's.
        let follows: Option<HashSet<Id>> = if surface == Surface::Home {
            None
        } else {
            Some(
                self.source()
                    .followee_ids(viewer.user_id)
                    .await
                    .map_err(db("reading followees"))?
                    .into_iter()
                    .collect(),
            )
        };
        let now = now_ms();
        Ok(cands
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let a = affinity.get(&c.author_id).copied().unwrap_or_default();
                let counts: Counts = counts.get(&c.post_id).copied().unwrap_or_default();
                rank::features(&FeatureInput {
                    age_hours: rank::age_hours(c.feed_id.unix_ms(), now),
                    counts,
                    author_followers: followers.get(&c.author_id).copied().unwrap_or(0),
                    kind: c.kind,
                    caption_chars: c.caption_chars,
                    viewer_follows_author: follows
                        .as_ref()
                        .is_none_or(|set| set.contains(&c.author_id)),
                    affinity_likes: a.likes_30d,
                    affinity_comments: a.comments_30d,
                    position: position(i),
                })
            })
            .collect())
    }

    /// The impressions of a ranked page, with score and the `FEATURES_V1` vector computed now.
    async fn ranked_items(
        &self,
        viewer: &CurrentUser,
        surface: Surface,
        chosen: &[(usize, Cand)],
    ) -> Result<Vec<ImpressionItem>, ApiError> {
        let cands: Vec<Cand> = chosen.iter().map(|(_, c)| *c).collect();
        let rows = self
            .feature_rows(viewer, surface, &cands, |i| {
                chosen
                    .get(i)
                    .map_or(0, |(pos, _)| i16::try_from(*pos).unwrap_or(i16::MAX))
            })
            .await?;
        Ok(chosen
            .iter()
            .zip(rows)
            .map(|((pos, c), features)| ImpressionItem {
                post_id: c.post_id,
                author_id: c.author_id,
                post_kind: c.kind,
                position: i16::try_from(*pos).unwrap_or(i16::MAX),
                score: Some(c.score),
                features: Some(features),
            })
            .collect())
    }

    /// Runs the ranking of one request within the budget of `s2`, and times it. A failure and
    /// a timeout are both for the caller to turn into the plain feed.
    async fn run_stage2(
        &self,
        s2: &Stage2,
        work: impl std::future::Future<Output = Result<Vec<Cand>, Fallback>>,
    ) -> Result<Vec<Cand>, Fallback> {
        let started = Instant::now();
        let out = match tokio::time::timeout(s2.budget, work).await {
            Ok(done) => done,
            Err(_) => Err(Fallback::Timeout),
        };
        self.inner
            .rank
            .micros
            .observe_us(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
        if out.is_ok() {
            self.inner.rank.ranked.inc();
        }
        out
    }

    /// `head` in the order of the model, then of the cap and the floor. Reels first add the
    /// nearest items of the viewer's vector, if the viewer has one. Every candidate is filtered
    /// again when a page is served, so what this adds is only ever a candidate.
    async fn stage2_order(
        &self,
        viewer: &CurrentUser,
        surface: Surface,
        s2: &Arc<Stage2>,
        mut head: Vec<Cand>,
    ) -> Result<Vec<Cand>, Fallback> {
        let failed = |context: &'static str, e: &dyn std::fmt::Display| {
            tracing::warn!(context, error = %e, "stage 2 ranking failed");
            Fallback::Error
        };
        if surface == Surface::Reels && s2.retriever.is_some() {
            let (near, me) = (viewer.user_id, s2.clone());
            // Dropped with this future when the budget ends the request, which stops the scan.
            let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
            let flag = stop.0.clone();
            let near = tokio::task::spawn_blocking(move || me.neighbours(near, &flag))
                .await
                .map_err(|e| failed("retrieval", &e))?;
            let have: HashSet<Id> = head.iter().map(|c| c.post_id).collect();
            let wanted: Vec<Id> = near.into_iter().filter(|i| !have.contains(i)).collect();
            if !wanted.is_empty() {
                let metas = self
                    .source()
                    .post_meta(&wanted)
                    .await
                    .map_err(|e| failed("neighbour metadata", &e))?;
                let (hidden, not_interested) = self
                    .filters(viewer.user_id)
                    .await
                    .map_err(|e| failed("filters", &e.message))?;
                let metas: Vec<_> = metas
                    .into_iter()
                    .filter(|m| m.kind == PostKind::Reel && !m.restricted)
                    .filter(|m| {
                        let e = Entry {
                            feed_id: m.feed_id.as_i64(),
                            post_id: m.post_id.as_i64(),
                            author_id: m.author_id.as_i64(),
                        };
                        shown(&e, &hidden, &not_interested)
                    })
                    .collect();
                let metas = self
                    .admit(viewer.user_id, metas, |m| m.author_id, |m| m.post_id, false)
                    .await
                    .map_err(|e| failed("neighbour visibility", &e.message))?;
                head.extend(metas.iter().map(|m| Cand {
                    post_id: m.post_id,
                    author_id: m.author_id,
                    feed_id: m.feed_id,
                    kind: m.kind,
                    caption_chars: m.caption_chars,
                    score: 0.0,
                }));
            }
        }
        if head.is_empty() {
            return Ok(head);
        }
        // The position of a candidate is not known before the ranking, so every candidate is
        // scored as if it were shown first; the page logs the position it is served at.
        let rows = self
            .feature_rows(viewer, surface, &head, |_| 0)
            .await
            .map_err(|e| failed("features", &e.message))?;
        let rows: Vec<sn_rank::Candidate> = head
            .iter()
            .zip(rows)
            .map(|(c, features)| sn_rank::Candidate {
                post: c.post_id,
                author: c.author_id,
                features,
            })
            .collect();
        let ranked = s2
            .ranker
            .rank(&rows)
            .map_err(|e| failed("the ranker", &e))?;
        let by_post: HashMap<Id, Cand> = head.iter().map(|c| (c.post_id, *c)).collect();
        let now = now_ms();
        let slots: Vec<Slot> = ranked
            .into_iter()
            .filter_map(|r| {
                let c = by_post.get(&r.post)?;
                Some(Slot {
                    ranked: r,
                    fresh: rank::age_hours(c.feed_id.unix_ms(), now) < FRESH_HOURS,
                })
            })
            .collect();
        Ok(shape(slots)
            .into_iter()
            .filter_map(|s| {
                let mut c = *by_post.get(&s.ranked.post)?;
                let score = s.ranked.score as f32;
                c.score = if score.is_finite() { score } else { 0.0 };
                Some(c)
            })
            .collect())
    }

    /// The reels of a ranked request under stage 2: the popular list the viewer may see, its
    /// first `HEAD` ranked, and the rest in the order of the list.
    async fn stage2_reels(
        &self,
        viewer: &CurrentUser,
        s2: &Arc<Stage2>,
        list: &Arc<Vec<Cand>>,
    ) -> Result<Vec<Cand>, Fallback> {
        let work = async {
            let (hidden, not_interested) = self.filters(viewer.user_id).await.map_err(|e| {
                tracing::warn!(error = %e.message, "stage 2 ranking failed");
                Fallback::Error
            })?;
            let head: Vec<Cand> = list
                .iter()
                .filter(|c| {
                    let e = Entry {
                        feed_id: c.feed_id.as_i64(),
                        post_id: c.post_id.as_i64(),
                        author_id: c.author_id.as_i64(),
                    };
                    shown(&e, &hidden, &not_interested)
                })
                .take(HEAD)
                .copied()
                .collect();
            let head = self
                .admit(viewer.user_id, head, |c| c.author_id, |c| c.post_id, false)
                .await
                .map_err(|e| {
                    tracing::warn!(error = %e.message, "stage 2 ranking failed");
                    Fallback::Error
                })?;
            self.stage2_order(viewer, Surface::Reels, s2, head).await
        };
        let mut ordered = self.run_stage2(s2, work).await?;
        let placed: HashSet<Id> = ordered.iter().map(|c| c.post_id).collect();
        ordered.extend(
            list.iter()
                .filter(|c| !placed.contains(&c.post_id))
                .copied(),
        );
        Ok(ordered)
    }

    /// Counts a refused feed request in `sn_rate_limited_total{action="feed"}`.
    pub(crate) fn count_limited(&self) {
        self.inner.limited.inc();
    }
}

/// Sets its flag when dropped, whether the work it guards ended or was cancelled.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn kind_of(name: &str) -> PostKind {
    match name {
        "video" => PostKind::Video,
        "reel" => PostKind::Reel,
        "story" => PostKind::Story,
        _ => PostKind::Photo,
    }
}

/// A chronological cursor: the decimal feed id of the last post of the previous page.
fn parse_feed_cursor(cursor: Option<&str>) -> Result<Option<i64>, ApiError> {
    cursor
        .map(|c| c.parse::<Id>().map(Id::as_i64).map_err(|_| bad_cursor()))
        .transpose()
}

#[cfg(test)]
mod tests;
