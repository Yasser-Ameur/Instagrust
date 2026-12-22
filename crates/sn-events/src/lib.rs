//! The impression, view and engagement log that ranking learns from, and its daily partitions
//! (DESIGN 4.2.9, 4.3.7, 4.8.2).
//!
//! Profiled rows are buffered in memory and written by a flusher once a second or at 5,000 rows.
//! A page served non-profiled is stored only as counts: one row per hour, surface and mode as
//! served, holding the number of impressions and of views, written after the hour has ended
//! (ADR-46, ADR-57). No post, position, time finer than the hour, viewer or request id of such a
//! page is stored; its request id lives only in the in-memory request map, where it validates
//! view reports. Engagements are stored only when a page profiled for the acting viewer produced
//! them: a like, comment, not interested, share or save on that page. A stop loses the counts of
//! the hour still running.

mod jobs;
mod routes;
mod store;

pub use routes::router;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use sn_accounts::CurrentUser;
use sn_core::{
    ApiError, Counter, EngagementKind, ErrorCode, FeedMode, Id, PostKind, Surface, Timestamp,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use crate::store::{EngagementRow, ImpressionRow, TotalRow, ViewRow};

/// The names of the ranking features stored with a profiled impression, in storage order.
pub const FEATURES_V1: &[&str] = &[
    "age_hours",
    "likes",
    "comments",
    "views",
    "completions",
    "author_followers",
    "is_video",
    "is_reel",
    "caption_chars",
    "viewer_follows_author",
    "viewer_author_likes_30d",
    "viewer_author_comments_30d",
    "position",
];

/// How long an issued request id validates view reports and engagements.
const REQUEST_TTL: Duration = Duration::from_secs(3600);
/// The most request ids remembered at once. The peak of DESIGN 3.3 serves 47 pages a second,
/// 169,200 an hour at most, so this holds more than twice an hour of peak; past it the oldest id
/// goes, never a fresh one.
const MAX_REQUESTS: usize = 400_000;
/// The most live request ids one session holds: a page every 3.6 s for an hour without a
/// pause, which a person scrolling never reaches. Past it the session's oldest id goes.
const MAX_REQUESTS_PER_SESSION: usize = 1_000;
/// The most distinct posts one request id remembers as shown. A ranked or popular request id
/// covers every page of its cursor, so this is about a hundred pages of reels.
const MAX_POSTS_PER_REQUEST: usize = 1_000;
/// Rows written by one statement; a buffer reaching it wakes the flusher.
const BATCH: usize = 5_000;
/// The most rows one buffer holds while the database does not take them. Rows past it are
/// dropped and counted, so an unreachable database cannot grow the process without bound.
const MAX_BUFFERED: usize = 10 * BATCH;
/// How long one viewer's affinity counts are served from memory.
const AFFINITY_TTL: Duration = Duration::from_secs(600);
/// The most viewers whose affinity counts are cached: every daily active user of section 3.2.
const MAX_AFFINITY_VIEWERS: u64 = 20_000;
/// `POST /events/views` per session: one request every 2 s, 30 at once.
const VIEW_RATE_INTERVAL: Duration = Duration::from_secs(2);
const VIEW_RATE_BURST: u32 = 30;
/// The most sessions whose view report budget is remembered; an idle one is forgotten after
/// 10 minutes, long after its budget has refilled.
const MAX_RATE_SESSIONS: u64 = 200_000;
/// The most view reports one call accepts (`POST /events/views`, DESIGN 4.4.3).
const MAX_VIEWS: usize = 100;
/// How far ahead of the clock the hour counts go to may be: a clock stepped back by more folds
/// nothing forward, so one reading far ahead cannot take every later count.
const MAX_HOURS_AHEAD: time::Duration = time::Duration::hours(2);
/// The fewest distinct users that must have added to a cell of the totals within its own hour
/// for the cell to be written; one person's sessions count once. Users are tracked in memory
/// only, at most this many per cell, and never stored. A cell that ends its hour with fewer is
/// dropped whole and counted, as one cell, in `sn_events_dropped_total{reason="small_cell"}`,
/// which is its only trace: it is never carried into another hour, so no cell is dated to an
/// hour its events did not happen in (a clock stepped back by up to 2 hours is the exception:
/// its counts join the latest hour seen). The cost: a quiet instance records few or no
/// non-profiled totals, and the totals undercount.
const MIN_USERS: usize = 5;
/// Written impressions and views are each rounded down to a multiple of this, so one known
/// viewer's activity taken from a cell never leaves another viewer's exact figure.
const ROUND_TO: u64 = 5;

#[derive(Clone, Debug)]
pub struct ImpressionItem {
    pub post_id: Id,
    pub author_id: Id,
    pub post_kind: PostKind,
    pub position: i16,
    /// Stored only when the page is profiled.
    pub score: Option<f32>,
    /// FEATURES_V1 order; stored only when the page is profiled.
    pub features: Option<Vec<f32>>,
}

pub struct RequestInfo {
    pub request_id: [u8; 16],
    /// The request was issued wanting a profiled page. It becomes profiled only when
    /// `log_impressions` serves it profiled.
    pub profiled: bool,
}

pub struct ViewReport {
    pub request_id: [u8; 16],
    pub post_id: Id,
    pub position: i16,
    pub dwell_ms: i32,
    pub watch_ms: Option<i32>,
    pub video_duration_ms: Option<i32>,
    pub completed: bool,
}

/// One viewer's engagements with one author in the last 30 days.
#[derive(Clone, Copy, Debug, Default)]
pub struct Affinity {
    pub likes_30d: u32,
    pub comments_30d: u32,
}

type ViewHook = Arc<dyn Fn(Id, bool) + Send + Sync>;

/// The label a non-profiled page is counted under: its mode as served. A ranked request served
/// non-profiled is never counted as ranked.
fn served_label(mode: FeedMode) -> &'static str {
    match mode {
        FeedMode::Chronological => "chronological",
        FeedMode::Popular => "popular",
        FeedMode::Ranked => "ranked_non_profiled",
    }
}

/// A key of the hourly counts: hour, surface, mode as served.
type TotalKey = (Timestamp, i16, &'static str);

/// What the request map remembers of one issued request id. Nothing of it is ever stored.
struct Issued {
    /// The user the id was issued to, recorded at issue whatever the request turns out to be.
    user_id: Id,
    session_id: Id,
    issued_at: Instant,
    /// Issued wanting a profiled page.
    wants_profiled: bool,
    served: Mutex<Served>,
}

#[derive(Default)]
struct Served {
    /// The viewer the request's impressions were logged profiled for. None until then, and
    /// None for good once a page of it is served non-profiled.
    profiled_for: Option<Id>,
    lowered: bool,
    /// The surface and mode label of the latest page served, which its non-profiled views are
    /// counted under.
    shown_as: Option<(Surface, &'static str)>,
    /// The posts impressions were logged for, each with whether a view of it was counted.
    posts: HashMap<Id, bool>,
    /// A post was shown past `MAX_POSTS_PER_REQUEST` and not remembered.
    full: bool,
}

/// The request map: plain expiry an hour after issue, at most `MAX_REQUESTS_PER_SESSION` live
/// ids per session and `MAX_REQUESTS` in all, the oldest going first. No admission policy: a
/// fresh id is always kept.
#[derive(Default)]
struct Requests {
    live: HashMap<[u8; 16], Arc<Issued>>,
    /// Ids in the order issued, which is the order they expire in. An id its session's cap
    /// evicted stays here until it reaches the front or the queue is compacted.
    order: VecDeque<(Instant, [u8; 16])>,
    by_session: HashMap<Id, VecDeque<[u8; 16]>>,
    /// The sessions holding live ids of each user, recorded at issue, so a purge finds the
    /// user's ids through their sessions' lists without a scan. A session leaves it when its
    /// list empties.
    by_user: HashMap<Id, HashSet<Id>>,
    /// Users purged within `PURGED_FOR`, with when: nothing of theirs is issued, served or
    /// recorded meanwhile. Kept in memory only.
    purged: HashMap<Id, Instant>,
}

/// How long a purged user is remembered: twice a request id's lifetime, so no id issued before
/// the purge outlives the memory of it.
const PURGED_FOR: Duration = Duration::from_secs(2 * 3600);

impl Requests {
    fn get(&self, request_id: &[u8; 16], now: Instant) -> Option<Arc<Issued>> {
        self.live
            .get(request_id)
            .filter(|e| now.duration_since(e.issued_at) < REQUEST_TTL)
            .cloned()
    }

    fn insert(&mut self, request_id: [u8; 16], issued: Arc<Issued>) {
        let now = issued.issued_at;
        while self
            .order
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= REQUEST_TTL)
        {
            self.forget_oldest();
        }
        let mine = self.by_session.entry(issued.session_id).or_default();
        let evicted = if mine.len() >= MAX_REQUESTS_PER_SESSION {
            mine.pop_front()
        } else {
            None
        };
        mine.push_back(request_id);
        if let Some(old) = evicted {
            self.live.remove(&old);
        }
        self.by_user
            .entry(issued.user_id)
            .or_default()
            .insert(issued.session_id);
        while self.live.len() >= MAX_REQUESTS && self.forget_oldest() {}
        self.live.insert(request_id, issued);
        self.order.push_back((now, request_id));
        if self.order.len() > 2 * MAX_REQUESTS {
            let live = &self.live;
            self.order.retain(|(_, id)| live.contains_key(id));
        }
    }

    /// Remembers `user` as purged for `PURGED_FOR` (`is_purged`), forgets users purged longer
    /// ago, and takes the user's sessions out of the per-user index for `end_user` to end.
    fn take_user(&mut self, user: Id, now: Instant) -> HashSet<Id> {
        self.purged
            .retain(|_, at| now.duration_since(*at) < PURGED_FOR);
        self.purged.insert(user, now);
        self.by_user.remove(&user).unwrap_or_default()
    }

    /// Takes the session's list out and forgets its ids issued to `user`, returning their
    /// entries. An id of another user under the same session id stays listed.
    fn end_session(&mut self, user: Id, session: Id, ended: &mut Vec<Arc<Issued>>) {
        let Some(ids) = self.by_session.remove(&session) else {
            return;
        };
        let mut kept = VecDeque::new();
        for id in ids {
            match self.live.remove(&id) {
                Some(e) if e.user_id == user => ended.push(e),
                Some(e) => {
                    self.live.insert(id, e);
                    kept.push_back(id);
                }
                None => {}
            }
        }
        if !kept.is_empty() {
            self.by_session.insert(session, kept);
        }
    }

    /// True when `user` was purged within `PURGED_FOR`.
    fn is_purged(&self, user: Id, now: Instant) -> bool {
        self.purged
            .get(&user)
            .is_some_and(|at| now.duration_since(*at) < PURGED_FOR)
    }

    /// Forgets the oldest id issued; false when there is none.
    fn forget_oldest(&mut self) -> bool {
        let Some((_, id)) = self.order.pop_front() else {
            return false;
        };
        let Some(e) = self.live.remove(&id) else {
            return true;
        };
        if let Some(ids) = self.by_session.get_mut(&e.session_id) {
            ids.retain(|x| *x != id);
            if ids.is_empty() {
                self.by_session.remove(&e.session_id);
                self.forget_session(e.user_id, e.session_id);
            }
        }
        true
    }

    /// Drops an emptied session from its user's index.
    fn forget_session(&mut self, user: Id, session: Id) {
        if let Some(sessions) = self.by_user.get_mut(&user) {
            sessions.remove(&session);
            if sessions.is_empty() {
                self.by_user.remove(&user);
            }
        }
    }
}

/// How long one flush may hold the writing lock: its statements all end by then, and what it
/// has not written stays owed to the next flush (DESIGN 4.2.9).
const FLUSH_BUDGET: Duration = Duration::from_secs(10);
/// The most one statement of a flush may run.
const STATEMENT_LIMIT: Duration = Duration::from_secs(5);

/// What one insert of a flush came to.
enum Written<T> {
    Done(T),
    /// Failed twice.
    Dropped,
    /// A statement ran out of time, or the flush's budget is spent: that table's rows from
    /// here on stay owed, and its cells go back to the counts.
    Stuck,
}

/// How many sessions `end_user` ends per hold of the map's lock: at most 8,000 ids.
const END_SESSIONS: usize = 8;

/// Ends every live request id issued to `user`, served or not, through the per-user index of
/// sessions. The user is remembered as purged first, so nothing of theirs is issued, served or
/// recorded from then on; then each id is forgotten, so its views are refused, and made
/// non-profiled for good, so a call already holding it stores nothing profiled after this. The
/// lock of the map is taken once to take the sessions out and once per `END_SESSIONS` sessions,
/// never for all of a user's ids, and left alone for 100 us after each hold: the lock favours no
/// waiter, so without the pause the purge takes it back before a waiting page wakes. With
/// 400,000 ids (test `ending_many_ids_never_stalls_other_users`) a hold lasts a few
/// milliseconds.
fn end_user(requests: &Mutex<Requests>, user: Id, now: Instant) {
    let sessions: Vec<Id> = lock(requests).take_user(user, now).into_iter().collect();
    for some in sessions.chunks(END_SESSIONS) {
        let mut ended = Vec::new();
        let mut map = lock(requests);
        for session in some {
            map.end_session(user, *session, &mut ended);
        }
        drop(map);
        for e in ended {
            let mut served = lock(&e.served);
            served.lowered = true;
            served.profiled_for = None;
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// The non-profiled counts not yet written.
#[derive(Default)]
struct Totals {
    /// The hour new counts go to: the latest hour the clock has shown, and never one already
    /// written, so a clock stepped back folds its counts into this hour. An hour more than
    /// `MAX_HOURS_AHEAD` ahead of the clock is never kept as this hour.
    open: Option<Timestamp>,
    counts: BTreeMap<TotalKey, Cell>,
}

/// One cell of the totals not yet written: its impressions and views, and the first
/// `MIN_USERS` distinct users that added to it.
#[derive(Default)]
struct Cell {
    counts: [u64; 2],
    users: Vec<Id>,
}

struct Inner {
    pool: sqlx::PgPool,
    requests: Mutex<Requests>,
    impressions: Mutex<Vec<ImpressionRow>>,
    views: Mutex<Vec<ViewRow>>,
    engagements: Mutex<Vec<EngagementRow>>,
    totals: Mutex<Totals>,
    /// Set before the final flush: anything arriving later is dropped and counted.
    closed: AtomicBool,
    /// Held by a flush while it writes, and by a purge while it drops buffered rows, so a purge
    /// never misses rows a flush has taken from the buffers but not yet written.
    writing: tokio::sync::Mutex<()>,
    /// Wakes the flusher when a buffer reaches a batch.
    full: tokio::sync::Notify,
    on_view: OnceLock<ViewHook>,
    affinity: moka::sync::Cache<Id, Arc<HashMap<Id, Affinity>>>,
    dropped: Counter,
    /// Non-profiled counts of an hour not yet ended when the flusher stopped.
    dropped_unfinished: Counter,
    /// Cells, not events, that ended their hour with fewer than `MIN_USERS` users.
    dropped_small: Counter,
    /// View reports naming a post past a request id's cap of remembered posts.
    views_ignored: Counter,
    /// Expired partitions the `events.partitions` job or the flusher's repair could not drop.
    drops_skipped: Counter,
    /// Per session, the theoretical arrival time of the next view report request.
    view_rate: moka::sync::Cache<Id, Instant>,
    view_rate_limited: Counter,
    /// The time the tests set in place of the clock.
    #[cfg(feature = "test-seams")]
    fixed_now: Mutex<Option<Timestamp>>,
    /// How far the tests moved the request map's clock ahead.
    #[cfg(feature = "test-seams")]
    requests_ahead: Mutex<Duration>,
}

#[derive(Clone)]
pub struct EventLog {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The start of the UTC hour holding `ts`, which is in UTC.
fn hour_of(ts: Timestamp) -> Timestamp {
    ts.replace_time(time::Time::MIDNIGHT) + time::Duration::hours(i64::from(ts.hour()))
}

fn as_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

impl EventLog {
    /// The partition function fixes the retention, so nothing of `_cfg` is read here.
    pub fn new(
        pool: sqlx::PgPool,
        _cfg: &sn_core::FeedConfig,
        metrics: sn_core::Metrics,
    ) -> EventLog {
        EventLog {
            inner: Arc::new(Inner {
                pool,
                requests: Mutex::new(Requests::default()),
                impressions: Mutex::new(Vec::new()),
                views: Mutex::new(Vec::new()),
                engagements: Mutex::new(Vec::new()),
                totals: Mutex::new(Totals::default()),
                closed: AtomicBool::new(false),
                writing: tokio::sync::Mutex::new(()),
                full: tokio::sync::Notify::new(),
                on_view: OnceLock::new(),
                affinity: moka::sync::Cache::builder()
                    .max_capacity(MAX_AFFINITY_VIEWERS)
                    .time_to_live(AFFINITY_TTL)
                    .build(),
                dropped: metrics.counter("sn_events_dropped_total", &[]),
                dropped_unfinished: metrics
                    .counter("sn_events_dropped_total", &[("reason", "unfinished_hour")]),
                dropped_small: metrics
                    .counter("sn_events_dropped_total", &[("reason", "small_cell")]),
                views_ignored: metrics
                    .counter("sn_events_views_ignored_total", &[("reason", "post_cap")]),
                drops_skipped: metrics.counter("sn_events_partition_drops_skipped_total", &[]),
                view_rate: moka::sync::Cache::builder()
                    .max_capacity(MAX_RATE_SESSIONS)
                    .time_to_idle(Duration::from_secs(600))
                    .build(),
                view_rate_limited: metrics
                    .counter("sn_rate_limited_total", &[("action", "event_views")]),
                #[cfg(feature = "test-seams")]
                fixed_now: Mutex::new(None),
                #[cfg(feature = "test-seams")]
                requests_ahead: Mutex::new(Duration::ZERO),
            }),
        }
    }

    /// The current time in UTC, or the time a test set.
    fn now(&self) -> Timestamp {
        #[cfg(feature = "test-seams")]
        if let Some(t) = *lock(&self.inner.fixed_now) {
            return t;
        }
        Timestamp::now_utc()
    }

    /// The monotonic time the request map ages its request ids by, moved ahead by what a test
    /// set.
    fn mono(&self) -> Instant {
        #[cfg(feature = "test-seams")]
        return Instant::now() + *lock(&self.inner.requests_ahead);
        #[cfg(not(feature = "test-seams"))]
        Instant::now()
    }

    /// Moves the request map's clock `by` further ahead, so request ids issued before age as if
    /// that time had passed. Exists only with the `test-seams` feature.
    #[cfg(feature = "test-seams")]
    pub fn advance_requests(&self, by: Duration) {
        *lock(&self.inner.requests_ahead) += by;
    }

    /// Sets the time the log uses in place of the clock, or gives the clock back with None.
    /// Exists only with the `test-seams` feature.
    #[cfg(feature = "test-seams")]
    pub fn set_now(&self, now: Option<Timestamp>) {
        *lock(&self.inner.fixed_now) = now;
    }

    /// Writes what a flusher tick would, without stopping or closing the log. Exists only with
    /// the `test-seams` feature.
    #[cfg(feature = "test-seams")]
    pub async fn flush_now(&self) {
        self.flush(false).await;
    }

    /// Issues a request id and remembers (request id -> user, session, wanted profiled) in
    /// memory for 1 hour; nothing is stored. The request is profiled only once `log_impressions`
    /// serves it profiled. Should the system fail to give random bytes, or the viewer have been
    /// purged within 2 hours, the id is all zeros and never remembered, so its views are refused
    /// and nothing is linked.
    pub fn issue_request(&self, viewer: &CurrentUser, profiled: bool) -> RequestInfo {
        let unremembered = RequestInfo {
            request_id: [0; 16],
            profiled: false,
        };
        let mut request_id = [0u8; 16];
        if let Err(e) = getrandom::fill(&mut request_id) {
            tracing::error!(error = %e, "no random bytes for a request id; its views will be refused");
            return unremembered;
        }
        let now = self.mono();
        let mut requests = lock(&self.inner.requests);
        if requests.is_purged(viewer.user_id, now) {
            return unremembered;
        }
        requests.insert(
            request_id,
            Arc::new(Issued {
                user_id: viewer.user_id,
                session_id: viewer.session_id,
                issued_at: now,
                wants_profiled: profiled,
                served: Mutex::new(Served::default()),
            }),
        );
        RequestInfo {
            request_id,
            profiled,
        }
    }

    /// The request map's entry for `request_id`, when it was issued to this viewer's session.
    fn issued_to(&self, request_id: &[u8; 16], viewer: &CurrentUser) -> Option<Arc<Issued>> {
        lock(&self.inner.requests)
            .get(request_id, self.mono())
            .filter(|e| e.session_id == viewer.session_id && e.user_id == viewer.user_id)
    }

    /// True when `user` was purged within 2 hours: nothing of theirs is served or recorded.
    fn purged(&self, user: Id) -> bool {
        lock(&self.inner.requests).is_purged(user, self.mono())
    }

    /// A page is profiled only when every source agrees: the request was issued to this
    /// session wanting a profiled page and no page of it was served non-profiled, `req.profiled`
    /// says so, the mode is ranked and the viewer is not a minor. A profiled page stores viewer
    /// id, request id, exact ts, score and features per impression, and makes the request
    /// profiled for this viewer. Otherwise the request is non-profiled for good, and the page
    /// adds its impressions to the count of its hour, surface and mode as served; nothing else
    /// of it is kept, beyond the posts the in-memory map remembers to validate view reports.
    pub fn log_impressions(
        &self,
        viewer: &CurrentUser,
        req: &RequestInfo,
        surface: Surface,
        mode: FeedMode,
        model_version: &str,
        items: &[ImpressionItem],
    ) {
        if self.purged(viewer.user_id) {
            return;
        }
        let issued = self.issued_to(&req.request_id, viewer);
        // Held until the rows are pushed, so a purge that ends this request id
        // (`end_user`) falls before the decision or after the push, never between.
        let mut held = issued.as_ref().map(|e| (e, lock(&e.served)));
        let mut profiled = false;
        if let Some((e, served)) = held.as_mut() {
            profiled = req.profiled
                && e.wants_profiled
                && mode.is_profiled()
                && !viewer.is_minor
                && !served.lowered
                && served.profiled_for.is_none_or(|v| v == viewer.user_id);
            if profiled {
                served.profiled_for = Some(viewer.user_id);
            } else {
                served.lowered = true;
                served.profiled_for = None;
                served.shown_as = Some((surface, served_label(mode)));
            }
            for it in items {
                if served.posts.len() < MAX_POSTS_PER_REQUEST {
                    served.posts.entry(it.post_id).or_insert(false);
                } else if !served.posts.contains_key(&it.post_id) {
                    served.full = true;
                }
            }
        }
        if !profiled {
            drop(held);
            self.count(
                viewer.user_id,
                surface,
                served_label(mode),
                as_u64(items.len()),
                0,
            );
            return;
        }
        let ts = self.now();
        let rows = items.iter().map(|it| ImpressionRow {
            ts,
            request_id: req.request_id,
            viewer_id: viewer.user_id,
            surface: surface as i16,
            feed_mode: mode as i16,
            model_version: model_version.to_owned(),
            position: it.position,
            post_id: it.post_id,
            author_id: it.author_id,
            post_kind: it.post_kind as i16,
            // The guard where rows are built: score and features only ever come from a
            // profiled page.
            score: it.score.filter(|_| profiled),
            features: it.features.clone().filter(|_| profiled),
        });
        self.push(&self.inner.impressions, rows);
        drop(held);
    }

    /// Accepted only for request ids issued to this session, each naming a post an impression
    /// was logged for under that id. A report naming a post the id could not remember (past
    /// its cap of 1,000) is ignored and counted in `sn_events_views_ignored_total`, and the rest
    /// of the batch is served. A post counts once per request id: a repeat is accepted and
    /// ignored. A view of a page profiled for this viewer is stored as a row; any other adds one
    /// to the count of views of its hour, surface and mode as served. The on_view hook is called
    /// at once for every view counted, profiled or not. A batch with any refused report is
    /// refused whole (422), and nothing of it is stored or counted.
    pub fn record_views(
        &self,
        viewer: &CurrentUser,
        reports: Vec<ViewReport>,
    ) -> Result<(), ApiError> {
        if reports.len() > MAX_VIEWS {
            return Err(invalid("at most 100 view reports per request"));
        }
        if self.purged(viewer.user_id) {
            return Err(invalid("unknown request id"));
        }
        let mut accepted = Vec::with_capacity(reports.len());
        let mut ignored = 0;
        for r in reports {
            let negative = r.position < 0
                || r.dwell_ms < 0
                || r.watch_ms.is_some_and(|w| w < 0)
                || r.video_duration_ms.is_some_and(|d| d < 0);
            if negative {
                return Err(invalid(
                    "positions and durations of a view report are never negative",
                ));
            }
            let Some(issued) = self.issued_to(&r.request_id, viewer) else {
                return Err(invalid("unknown request id"));
            };
            let (shown, full) = {
                let served = lock(&issued.served);
                (served.posts.contains_key(&r.post_id), served.full)
            };
            if shown {
                accepted.push((issued, r));
            } else if full {
                ignored += 1;
            } else {
                return Err(invalid("unknown request id"));
            }
        }
        if ignored > 0 {
            self.inner.views_ignored.add(ignored);
        }
        let now = self.now();
        let mut counted = Vec::new();
        for (issued, r) in accepted {
            let mut served = lock(&issued.served);
            let first = served
                .posts
                .get_mut(&r.post_id)
                .is_some_and(|viewed| !std::mem::replace(viewed, true));
            if !first {
                continue;
            }
            // A profiled row is pushed while the request's entry is locked, so a purge that
            // ends the request id falls before the decision or after the push.
            if served.profiled_for == Some(viewer.user_id) && !viewer.is_minor {
                self.push(
                    &self.inner.views,
                    [ViewRow {
                        ts: now,
                        request_id: r.request_id,
                        viewer_id: viewer.user_id,
                        post_id: r.post_id,
                        position: r.position,
                        dwell_ms: r.dwell_ms,
                        watch_ms: r.watch_ms,
                        video_duration_ms: r.video_duration_ms,
                        completed: r.completed,
                    }],
                );
            } else if let Some((surface, label)) = served.shown_as {
                drop(served);
                self.count(viewer.user_id, surface, label, 0, 1);
            }
            counted.push((r.post_id, r.completed));
        }
        if let Some(hook) = self.inner.on_view.get() {
            for (post, completed) in counted {
                hook(post, completed);
            }
        }
        Ok(())
    }

    /// One unit of the session's `POST /events/views` budget: 30 at once, then one every 2 s
    /// (1,800 an hour). A refusal is 429 with Retry-After.
    pub(crate) fn check_view_rate(&self, session_id: Id) -> Result<(), ApiError> {
        let now = Instant::now();
        let tolerance = VIEW_RATE_INTERVAL * (VIEW_RATE_BURST - 1);
        let mut wait = None;
        self.inner
            .view_rate
            .entry(session_id)
            .and_upsert_with(|old| {
                let tat = old.map_or(now, |e| e.into_value()).max(now);
                if tat.duration_since(now) <= tolerance {
                    tat + VIEW_RATE_INTERVAL
                } else {
                    wait = Some(tat.duration_since(now) - tolerance);
                    tat
                }
            });
        let Some(wait) = wait else {
            return Ok(());
        };
        self.inner.view_rate_limited.inc();
        let mut err = ApiError::new(ErrorCode::RateLimited, "too many view reports")
            .with_extra(serde_json::json!({"limit": "rate"}));
        let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        err.retry_after_s = Some(u32::try_from(secs.max(1)).unwrap_or(u32::MAX));
        Err(err)
    }

    /// Adds non-profiled impressions and views to the counts of the open hour: the current
    /// hour, or a later one up to 2 hours ahead when the clock stepped back. A later hour
    /// further ahead (the clock once read far ahead) is not kept: counts go to the current hour
    /// again, and the far cell waits for its hour or the stop. Dropped and counted once closed.
    fn count(&self, user: Id, surface: Surface, label: &'static str, impressions: u64, views: u64) {
        let hour = hour_of(self.now());
        let mut totals = lock(&self.inner.totals);
        if self.inner.closed.load(Ordering::SeqCst) {
            drop(totals);
            self.inner.dropped.add(impressions + views);
            return;
        }
        let open = totals
            .open
            .filter(|o| *o > hour && *o <= hour + MAX_HOURS_AHEAD)
            .unwrap_or(hour);
        totals.open = Some(open);
        let cell = totals
            .counts
            .entry((open, surface as i16, label))
            .or_default();
        cell.counts[0] += impressions;
        cell.counts[1] += views;
        if cell.users.len() < MIN_USERS && !cell.users.contains(&user) {
            cell.users.push(user);
        }
    }

    /// sn-api wires this to Social::record_view (sn-events does not depend on sn-social). Set
    /// once: a later hook is ignored.
    pub fn set_on_view(&self, hook: Arc<dyn Fn(Id, bool) + Send + Sync>) {
        if self.inner.on_view.set(hook).is_err() {
            tracing::warn!("the on_view hook is already set; the new one is ignored");
        }
    }

    /// Stored only when a profiled feed page produced it: a like, comment, not interested, share
    /// or save whose `request_id` is profiled for `viewer` (as `is_profiled_request`). Follow,
    /// profile open, report and unlike never carry a request id, so they are never stored.
    /// The post must be one that request id served. Anything else is not logged either: an
    /// engagement from a non-profiled page, by a minor, from no page at all, naming another
    /// viewer's request id, or naming no post or a post the page never showed leaves no row.
    pub fn record_engagement(
        &self,
        viewer: Id,
        post_id: Option<Id>,
        author_id: Id,
        kind: EngagementKind,
        request_id: Option<[u8; 16]>,
    ) {
        let from_a_page = matches!(
            kind,
            EngagementKind::Like
                | EngagementKind::Comment
                | EngagementKind::NotInterested
                | EngagementKind::Share
                | EngagementKind::Save
        );
        let (Some(request_id), Some(post)) = (request_id, post_id) else {
            return;
        };
        let Some(issued) = ({
            let requests = lock(&self.inner.requests);
            let now = self.mono();
            requests
                .get(&request_id, now)
                .filter(|e| e.user_id == viewer && !requests.is_purged(viewer, now))
        }) else {
            return;
        };
        let served = lock(&issued.served);
        if !from_a_page || served.profiled_for != Some(viewer) || !served.posts.contains_key(&post)
        {
            return;
        }
        let row = EngagementRow {
            ts: self.now(),
            viewer_id: viewer,
            post_id: Some(post),
            author_id,
            kind: kind as i16,
            request_id,
        };
        // Pushed while the request's entry is locked, so a purge that ends the request id falls
        // before the check or after the push.
        self.push(&self.inner.engagements, [row]);
        drop(served);
    }

    /// True when `request_id` is live and its impressions were logged profiled for `viewer`,
    /// which means it was issued to a session of `viewer`, who is not a minor, and no page of
    /// it was served non-profiled. The bus carries the viewer's user id, not the session, so
    /// the check is on the user the request's session belongs to.
    pub fn is_profiled_request(&self, viewer: Id, request_id: &[u8; 16]) -> bool {
        let requests = lock(&self.inner.requests);
        let now = self.mono();
        !requests.is_purged(viewer, now)
            && requests
                .get(request_id, now)
                .is_some_and(|e| lock(&e.served).profiled_for == Some(viewer))
    }

    /// Deletes every impression, view and engagement `user_id` made, written or still
    /// buffered, and forgets their cached affinity. The totals hold no viewer and stay.
    /// The purge calls it when an account is erased. In this order, which leaves no window: it
    /// first ends every live request id issued to the user, served or not
    /// (`end_user`), and remembers the user as purged for 2 hours, twice an id's
    /// lifetime, so a page, view or engagement of theirs arriving later, under an old id or a
    /// new one, stores nothing, while one already deciding under an old id has pushed its rows
    /// before the end takes effect; then it drops the user's buffered rows; then it deletes the
    /// stored ones. A row in an expired partition the owner detached is not reached: only the
    /// owner can detach a partition, and the deletes go through the parent tables' partitions. The flusher's lock is held only to drop
    /// the buffered rows and to wait out a flush in flight, whose rows the deletes then find. That
    /// wait is bounded by one flush: its inserts, each retried once, and at most one partition
    /// repair of at most 10 s. The lock is released before the first delete, and the deletes go one partition at a time, so a
    /// purge never stalls the flusher or the partition function.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let now = self.mono();
        end_user(&self.inner.requests, user_id, now);
        {
            let _writing = self.inner.writing.lock().await;
            lock(&self.inner.impressions).retain(|r| r.viewer_id != user_id);
            lock(&self.inner.views).retain(|r| r.viewer_id != user_id);
            lock(&self.inner.engagements).retain(|r| r.viewer_id != user_id);
        }
        self.inner.affinity.invalidate(&user_id);
        let purged = store::purge(&self.inner.pool, user_id).await;
        self.inner.affinity.invalidate(&user_id);
        purged
    }

    /// Per author counts of the viewer's likes and comments in 30 days, cached 10 minutes per
    /// viewer. Only engagements a profiled page produced are logged, so only those count, and an
    /// unlike, never logged, does not take a like back.
    pub async fn affinity(&self, viewer: Id) -> Result<Arc<HashMap<Id, Affinity>>, sqlx::Error> {
        if let Some(hit) = self.inner.affinity.get(&viewer) {
            return Ok(hit);
        }
        let counted = Arc::new(store::affinity(&self.inner.pool, viewer).await?);
        self.inner.affinity.insert(viewer, counted.clone());
        Ok(counted)
    }

    /// Hands every `SocialEvent::Engaged` of the bus to `record_engagement`, until the bus
    /// closes. A lagged receiver loses those events, which the log accepts like any other loss.
    pub fn spawn_listener(
        &self,
        mut rx: tokio::sync::broadcast::Receiver<sn_core::SocialEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let log = self.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(sn_core::SocialEvent::Engaged {
                        viewer_id,
                        post_id,
                        author_id,
                        kind,
                        request_id,
                    }) => log.record_engagement(viewer_id, post_id, author_id, kind, request_id),
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        log.inner.dropped.add(missed);
                        tracing::warn!(missed, "the event log listener lagged; events lost");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        })
    }

    /// The `events.partitions` job (DESIGN 4.11).
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        jobs::handlers(&self.inner.pool, self.inner.drops_skipped.clone())
    }

    /// Writes the buffers every `every`, or sooner when one reaches a batch, and once more when
    /// `shutdown` turns true or its sender goes. On an insert that fails because no partition
    /// covers the rows (SQLSTATE 23514), the flusher calls ensure_event_partitions(), waiting
    /// for a call already running only as long as the flush's budget of 10 s allows, and
    /// retries the batch; it does so at most once per flush. Any other failure is retried once
    /// too; a batch that fails again is dropped and counted in `sn_events_dropped_total`. A
    /// statement runs at most 5 s or what is left of the budget; one that runs out of time keeps
    /// its table's rows owed for the next flush, and the other tables are still written. The
    /// counts of an hour are written on the first flush after it ends, and stay in memory until
    /// they are. At the stop the log is closed first, so anything arriving after the final flush
    /// is dropped and counted, whatever the final flush could not write is dropped and counted,
    /// and the counts of the hour still running are dropped and counted under
    /// `reason="unfinished_hour"`.
    pub fn spawn_flusher(
        &self,
        every: Duration,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let log = self.clone();
        let mut tick = tokio::time::interval(every.max(Duration::from_millis(1)));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }
                tokio::select! {
                    _ = tick.tick() => {}
                    () = log.inner.full.notified() => {}
                    changed = shutdown.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        continue;
                    }
                }
                log.flush(false).await;
            }
            log.inner.closed.store(true, Ordering::SeqCst);
            log.flush(true).await;
        })
    }

    /// Appends `rows` to `buffer`, or drops and counts them once closed or past the cap.
    fn push<T>(&self, buffer: &Mutex<Vec<T>>, rows: impl IntoIterator<Item = T>) {
        let mut dropped = 0u64;
        let full = {
            let mut b = lock(buffer);
            let closed = self.inner.closed.load(Ordering::SeqCst);
            for row in rows {
                if !closed && b.len() < MAX_BUFFERED {
                    b.push(row);
                } else {
                    dropped += 1;
                }
            }
            b.len() >= BATCH
        };
        if dropped > 0 {
            self.inner.dropped.add(dropped);
            tracing::warn!(dropped, "event buffer full or closed; rows dropped");
        }
        if full {
            self.inner.full.notify_one();
        }
    }

    /// Writes everything buffered, a batch per statement, then the counts of every hour that
    /// has ended, after which no count goes to those hours again. A cell that fewer than
    /// `MIN_USERS` users added to within its hour is not written: it is dropped and counted, as
    /// one cell, under `reason="small_cell"`. Written counts are rounded down to a multiple of
    /// 5. Each table is written on its own within `FLUSH_BUDGET`: a batch that runs out of time
    /// keeps that table's rows owed and the flush goes on with the next table, and cells leave
    /// memory only once written. When `stopping`, the counts of an hour not yet ended are
    /// dropped and counted, never written early, and so is whatever could not be written.
    async fn flush(&self, stopping: bool) {
        let _writing = self.inner.writing.lock().await;
        let pool = &self.inner.pool;
        // The flush's whole budget: every statement ends by it, so a purge waits for a flush
        // at most about `FLUSH_BUDGET`. What is not written by then stays owed.
        let deadline = Instant::now() + FLUSH_BUDGET;
        // At most one partition repair per flush, within the budget.
        let repair = AtomicBool::new(true);
        // Each table on its own: a batch that ran out of time keeps that table's rows from it
        // on owed to the next flush, and the flush goes on with the next table.
        let impressions = std::mem::take(&mut *lock(&self.inner.impressions));
        let mut stuck_at = None;
        for (k, chunk) in impressions.chunks(BATCH).enumerate() {
            let written = self.write(&repair, deadline, |limit| {
                store::impressions(pool, chunk, limit)
            });
            match written.await {
                Written::Stuck => {
                    stuck_at = Some(k * BATCH);
                    break;
                }
                Written::Dropped => self.drop_batch(chunk.len()),
                Written::Done(()) => {}
            }
        }
        if let Some(at) = stuck_at {
            self.owe(&self.inner.impressions, impressions, at, stopping);
        }
        let views = std::mem::take(&mut *lock(&self.inner.views));
        let mut stuck_at = None;
        for (k, chunk) in views.chunks(BATCH).enumerate() {
            let written = self.write(&repair, deadline, |limit| store::views(pool, chunk, limit));
            match written.await {
                Written::Stuck => {
                    stuck_at = Some(k * BATCH);
                    break;
                }
                Written::Dropped => self.drop_batch(chunk.len()),
                Written::Done(()) => {}
            }
        }
        if let Some(at) = stuck_at {
            self.owe(&self.inner.views, views, at, stopping);
        }
        let engagements = std::mem::take(&mut *lock(&self.inner.engagements));
        let mut stuck_at = None;
        for (k, chunk) in engagements.chunks(BATCH).enumerate() {
            let written = self.write(&repair, deadline, |limit| {
                store::engagements(pool, chunk, limit)
            });
            match written.await {
                Written::Stuck => {
                    stuck_at = Some(k * BATCH);
                    break;
                }
                Written::Dropped => self.drop_batch(chunk.len()),
                Written::Done(()) => {}
            }
        }
        if let Some(at) = stuck_at {
            self.owe(&self.inner.engagements, engagements, at, stopping);
        }

        let now = self.now();
        let (ended, cells, small, unfinished) = {
            let mut totals = lock(&self.inner.totals);
            let mut ended = Vec::new();
            let mut cells = Vec::new();
            let mut small = 0;
            let mut last = None;
            let due: Vec<TotalKey> = totals
                .counts
                .keys()
                .filter(|(hour, _, _)| *hour + time::Duration::HOUR <= now)
                .copied()
                .collect();
            for key in due {
                let Some(cell) = totals.counts.remove(&key) else {
                    continue;
                };
                let (hour, surface, label) = key;
                last = last.max(Some(hour));
                let [impressions, views] = cell.counts;
                if cell.users.len() < MIN_USERS {
                    small += 1;
                } else {
                    let round = |n: u64| i64::try_from(n - n % ROUND_TO).unwrap_or(i64::MAX);
                    ended.push(TotalRow {
                        hour,
                        surface,
                        feed_mode: label,
                        impressions: round(impressions),
                        views: round(views),
                    });
                    cells.push((key, cell));
                }
            }
            if let Some(last) = last {
                let next = last + time::Duration::HOUR;
                totals.open = Some(totals.open.map_or(next, |o| o.max(next)));
            }
            let unfinished: u64 = if stopping {
                std::mem::take(&mut totals.counts)
                    .into_values()
                    .map(|c| c.counts[0] + c.counts[1])
                    .sum()
            } else {
                0
            };
            (ended, cells, small, unfinished)
        };
        if small > 0 {
            self.inner.dropped_small.add(small);
            tracing::info!(
                cells = small,
                "non-profiled cells with fewer than 5 users in their hour dropped"
            );
        }
        if unfinished > 0 {
            self.inner.dropped_unfinished.add(unfinished);
            tracing::info!(
                counted = unfinished,
                "non-profiled counts of the running hour dropped at stop"
            );
        }
        if ended.is_empty() {
            return;
        }
        let events = ended.iter().map(|t| t.impressions + t.views).sum::<i64>();
        let written = self.write(&repair, deadline, |limit| {
            store::totals(pool, &ended, limit)
        });
        match written.await {
            // A cell already stored (a false one the application role wrote) is skipped, never
            // merged, and only its own counts are lost.
            Written::Done(written) => {
                if written < events {
                    let lost = u64::try_from(events - written).unwrap_or(0);
                    self.inner.dropped.add(lost);
                    tracing::warn!(
                        lost,
                        "an hour's cell was already stored; its counts are dropped"
                    );
                }
            }
            // Cells leave memory only once written: otherwise they go back to the counts, for
            // a later flush, or at stop are counted as dropped.
            Written::Dropped | Written::Stuck => {
                if stopping {
                    let lost: u64 = cells.iter().map(|(_, c)| c.counts[0] + c.counts[1]).sum();
                    self.inner.dropped.add(lost);
                    tracing::warn!(lost, "the hour's cells were not written at stop; dropped");
                } else {
                    let mut totals = lock(&self.inner.totals);
                    for (key, cell) in cells {
                        let kept = totals.counts.entry(key).or_default();
                        kept.counts[0] += cell.counts[0];
                        kept.counts[1] += cell.counts[1];
                        for user in cell.users {
                            if kept.users.len() < MIN_USERS && !kept.users.contains(&user) {
                                kept.users.push(user);
                            }
                        }
                    }
                    drop(totals);
                    tracing::warn!("the hour's cells were not written; a later flush writes them");
                }
            }
        }
    }

    /// Counts a batch that failed twice as dropped.
    fn drop_batch(&self, rows: usize) {
        self.inner.dropped.add(as_u64(rows));
        tracing::warn!(rows, "writing events failed twice; the batch is dropped");
    }

    /// Puts `rows[at..]`, which a stuck flush did not write, back in front of `buffer` for the
    /// next flush, the newest past `MAX_BUFFERED` dropped and counted. A purge drops the rows of
    /// its user from them like any buffered row. At stop no flush follows, so they are counted
    /// as dropped.
    fn owe<T>(&self, buffer: &Mutex<Vec<T>>, mut rows: Vec<T>, at: usize, stopping: bool) {
        let mut owed = rows.split_off(at);
        if stopping {
            self.inner.dropped.add(as_u64(owed.len()));
            tracing::warn!(
                rows = owed.len(),
                "writing events timed out at stop; the rows are dropped"
            );
            return;
        }
        let mut b = lock(buffer);
        owed.append(&mut b);
        let over = owed.len().saturating_sub(MAX_BUFFERED);
        owed.truncate(MAX_BUFFERED);
        *b = owed;
        drop(b);
        if over > 0 {
            self.inner.dropped.add(as_u64(over));
        }
        tracing::warn!("writing events timed out; the rows not written wait for the next flush");
    }

    /// One insert, with the partition repair and the single retry, each statement limited to
    /// `STATEMENT_LIMIT` or what is left until `deadline`, whichever is less: what the insert
    /// returned, `Dropped` when it failed twice (the caller counts it), or `Stuck` when a
    /// statement ran out of time or no time is left, which is never retried. The repair is made
    /// only while `repair` is still true, and turns it false, so a flush makes at most one.
    async fn write<F, Fut, T>(
        &self,
        repair: &AtomicBool,
        deadline: Instant,
        insert: F,
    ) -> Written<T>
    where
        F: Fn(Duration) -> Fut,
        Fut: std::future::Future<Output = Result<T, sqlx::Error>>,
    {
        let left = || {
            let left = deadline.saturating_duration_since(Instant::now());
            (left >= Duration::from_millis(1)).then(|| left.min(STATEMENT_LIMIT))
        };
        let Some(limit) = left() else {
            return Written::Stuck;
        };
        let first = match insert(limit).await {
            Ok(done) => return Written::Done(done),
            Err(e) if store::is_timeout(&e) => return Written::Stuck,
            Err(e) => e,
        };
        if store::is_missing_partition(&first) {
            if !repair.swap(false, Ordering::Relaxed) {
                tracing::warn!("this flush has had its partition repair; retrying without one");
            } else {
                let wait = deadline.saturating_duration_since(Instant::now());
                match store::repair_partitions(&self.inner.pool, wait).await {
                    Ok(0) => {}
                    Ok(skipped) => {
                        tracing::warn!(skipped, "expired event partitions could not be dropped");
                        self.inner.drops_skipped.add(skipped);
                    }
                    Err(e) => tracing::warn!(error = %e, "repairing the event partitions failed"),
                }
            }
        } else {
            tracing::warn!(error = %first, "writing events failed; retrying once");
        }
        let Some(limit) = left() else {
            return Written::Stuck;
        };
        match insert(limit).await {
            Ok(done) => Written::Done(done),
            Err(e) if store::is_timeout(&e) => Written::Stuck,
            Err(e) => {
                tracing::warn!(error = %e, "writing events failed twice");
                Written::Dropped
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test fails loudly")]

    use std::sync::atomic::AtomicU64;

    use super::*;

    fn issue(requests: &mut Requests, user: Id, session: Id, id: u8) -> Arc<Issued> {
        let issued = Arc::new(Issued {
            user_id: user,
            session_id: session,
            issued_at: Instant::now(),
            wants_profiled: true,
            served: Mutex::new(Served::default()),
        });
        requests.insert([id; 16], issued.clone());
        issued
    }

    fn end(requests: &Mutex<Requests>, user: Id) {
        end_user(requests, user, Instant::now());
    }

    /// Scenario x03 and w05 case: ending the 400,000 live ids of one user (400 sessions of
    /// 1,000) takes under 1 s, and another user's page meanwhile never waits 100 ms for the map.
    #[test]
    fn ending_many_ids_never_stalls_other_users() {
        let mut requests = Requests::default();
        let (user, other) = (Id::from_i64(1), Id::from_i64(2));
        let issued_at = Instant::now();
        let mut n: u128 = 0;
        for session in 0..400 {
            for _ in 0..MAX_REQUESTS_PER_SESSION {
                n += 1;
                let issued = Arc::new(Issued {
                    user_id: user,
                    session_id: Id::from_i64(100 + session),
                    issued_at,
                    wants_profiled: true,
                    served: Mutex::new(Served::default()),
                });
                requests.insert(n.to_le_bytes(), issued);
            }
        }
        let requests = Arc::new(Mutex::new(requests));
        let stop = Arc::new(AtomicBool::new(false));
        let worst = Arc::new(AtomicU64::new(0));
        let pages = {
            let (requests, stop, worst) = (requests.clone(), stop.clone(), worst.clone());
            std::thread::spawn(move || {
                let mut k: u128 = 1 << 100;
                while !stop.load(Ordering::Relaxed) {
                    k += 1;
                    let started = Instant::now();
                    let issued = Arc::new(Issued {
                        user_id: other,
                        session_id: Id::from_i64(99),
                        issued_at: Instant::now(),
                        wants_profiled: true,
                        served: Mutex::new(Served::default()),
                    });
                    let mut map = lock(&requests);
                    map.insert(k.to_le_bytes(), issued);
                    assert!(map.get(&k.to_le_bytes(), Instant::now()).is_some());
                    drop(map);
                    let waited = u64::try_from(started.elapsed().as_micros()).unwrap();
                    worst.fetch_max(waited, Ordering::Relaxed);
                }
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        worst.store(0, Ordering::Relaxed);
        let started = Instant::now();
        end(&requests, user);
        let took = started.elapsed();
        let worst = Duration::from_micros(worst.load(Ordering::Relaxed));
        stop.store(true, Ordering::Relaxed);
        pages.join().unwrap();
        let map = lock(&requests);
        assert!(!map.by_user.contains_key(&user));
        assert!(map.live.values().all(|e| e.user_id == other));
        assert!(
            map.by_session.keys().all(|s| *s == Id::from_i64(99)),
            "the user's sessions are gone"
        );
        drop(map);
        println!("ending 400,000 ids took {took:?}; worst page meanwhile {worst:?}");
        assert!(took < Duration::from_secs(1), "ending took {took:?}");
        assert!(
            worst < Duration::from_millis(100),
            "a page waited {worst:?}"
        );
    }

    /// An event log whose pool never connects: these tests stay in memory.
    fn memory_log() -> EventLog {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .unwrap();
        EventLog::new(
            pool,
            &sn_core::Config::for_tests().feed,
            sn_core::Metrics::new(),
        )
    }

    fn person(user: i64, session: i64) -> CurrentUser {
        CurrentUser {
            user_id: Id::from_i64(user),
            dense_id: 1,
            session_id: Id::from_i64(session),
            session_created_at: time::OffsetDateTime::now_utc(),
            role: sn_core::Role::User,
            is_minor: false,
            state: sn_accounts::UserState::Active,
        }
    }

    fn shown(post: i64) -> ImpressionItem {
        ImpressionItem {
            post_id: Id::from_i64(post),
            author_id: Id::from_i64(9),
            post_kind: PostKind::Photo,
            position: 0,
            score: Some(0.5),
            features: None,
        }
    }

    fn report(request_id: [u8; 16], post: i64) -> ViewReport {
        ViewReport {
            request_id,
            post_id: Id::from_i64(post),
            position: 0,
            dwell_ms: 1_000,
            watch_ms: None,
            video_duration_ms: None,
            completed: false,
        }
    }

    /// A profiled page of `who` showing post 50, then the user remembered as purged while the
    /// page's id is still live: the moment inside a purge after `take_user` and before the
    /// user's sessions are ended, where the purged check alone stands.
    fn purged_mid_end(log: &EventLog, who: &CurrentUser) -> RequestInfo {
        let req = log.issue_request(who, true);
        log.log_impressions(
            who,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "m",
            &[shown(50)],
        );
        lock(&log.inner.impressions).clear();
        lock(&log.inner.requests).take_user(who.user_id, log.mono());
        assert!(
            lock(&log.inner.requests)
                .get(&req.request_id, log.mono())
                .is_some()
        );
        req
    }

    /// P05: an id asked for by a purged user is all zeros and not remembered.
    #[tokio::test]
    async fn a_purged_user_is_issued_no_id() {
        let log = memory_log();
        let who = person(1, 10);
        lock(&log.inner.requests).take_user(who.user_id, log.mono());
        let req = log.issue_request(&who, true);
        assert_eq!(req.request_id, [0; 16]);
        assert!(!req.profiled);
        assert!(lock(&log.inner.requests).live.is_empty());
    }

    /// P06: a page served to a purged user stores and counts nothing, even on a live id.
    #[tokio::test]
    async fn a_purged_users_page_is_neither_stored_nor_counted() {
        let log = memory_log();
        let who = person(1, 10);
        let req = log.issue_request(&who, true);
        lock(&log.inner.requests).take_user(who.user_id, log.mono());
        log.log_impressions(
            &who,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "m",
            &[shown(50)],
        );
        let other = log.issue_request(&who, false);
        log.log_impressions(
            &who,
            &other,
            Surface::Home,
            FeedMode::Popular,
            "m",
            &[shown(51)],
        );
        assert!(lock(&log.inner.impressions).is_empty());
        assert!(lock(&log.inner.totals).counts.is_empty());
    }

    /// P07: views of a purged user are refused, even on a live id of a page shown to them.
    #[tokio::test]
    async fn a_purged_users_views_are_refused() {
        let log = memory_log();
        let who = person(1, 10);
        let req = purged_mid_end(&log, &who);
        assert!(
            log.record_views(&who, vec![report(req.request_id, 50)])
                .is_err()
        );
        assert!(lock(&log.inner.views).is_empty());
    }

    /// P08: an engagement is kept only when its request id was issued to the same user, even if
    /// the entry somehow says the page was profiled for the one engaging.
    #[tokio::test]
    async fn an_engagement_needs_the_user_its_request_was_issued_to() {
        let log = memory_log();
        let (owner, stranger) = (person(1, 10), person(2, 20));
        let req = log.issue_request(&owner, true);
        log.log_impressions(
            &owner,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "m",
            &[shown(50)],
        );
        let entry = lock(&log.inner.requests)
            .get(&req.request_id, log.mono())
            .unwrap();
        lock(&entry.served).profiled_for = Some(stranger.user_id);
        log.record_engagement(
            stranger.user_id,
            Some(Id::from_i64(50)),
            Id::from_i64(9),
            EngagementKind::Like,
            Some(req.request_id),
        );
        assert!(lock(&log.inner.engagements).is_empty());
    }

    /// P09: an engagement of a purged user is not kept, even on a live id of a page shown to
    /// them.
    #[tokio::test]
    async fn a_purged_users_engagement_is_not_kept() {
        let log = memory_log();
        let who = person(1, 10);
        let req = purged_mid_end(&log, &who);
        log.record_engagement(
            who.user_id,
            Some(Id::from_i64(50)),
            Id::from_i64(9),
            EngagementKind::Like,
            Some(req.request_id),
        );
        assert!(lock(&log.inner.engagements).is_empty());
    }

    /// P10: a view naming another user's request id is refused, even under the same session id.
    #[tokio::test]
    async fn a_view_needs_the_user_its_request_was_issued_to() {
        let log = memory_log();
        let (owner, stranger) = (person(1, 10), person(2, 10));
        let req = log.issue_request(&owner, true);
        log.log_impressions(
            &owner,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "m",
            &[shown(50)],
        );
        assert!(
            log.record_views(&stranger, vec![report(req.request_id, 50)])
                .is_err()
        );
        assert!(lock(&log.inner.views).is_empty());
    }

    /// P11: a purged user is remembered for 2 hours, no less, and forgotten after.
    #[test]
    fn a_purge_is_remembered_for_two_hours() {
        let mut requests = Requests::default();
        let user = Id::from_i64(1);
        let at = Instant::now();
        requests.take_user(user, at);
        assert!(requests.is_purged(user, at + Duration::from_secs(2)));
        assert!(requests.is_purged(user, at + PURGED_FOR - Duration::from_secs(1)));
        assert!(!requests.is_purged(user, at + PURGED_FOR + Duration::from_secs(1)));
    }

    /// P12: the per-user index follows evictions and expiry: after the session cap evicts an id
    /// the purge still ends every other one, and a user whose ids all expired leaves no entry.
    #[test]
    fn the_user_index_follows_eviction_and_expiry() {
        let mut requests = Requests::default();
        let (user, other) = (Id::from_i64(1), Id::from_i64(2));
        let at = Instant::now();
        let entry = |user_id, issued_at| {
            Arc::new(Issued {
                user_id,
                session_id: Id::from_i64(user_id.as_i64() * 10),
                issued_at,
                wants_profiled: true,
                served: Mutex::new(Served::default()),
            })
        };
        for n in 0..=MAX_REQUESTS_PER_SESSION as u128 {
            requests.insert(n.to_le_bytes(), entry(user, at));
        }
        assert_eq!(requests.live.len(), MAX_REQUESTS_PER_SESSION);
        let requests = Mutex::new(requests);
        end_user(&requests, user, at);
        let mut requests = requests.into_inner().unwrap();
        assert!(requests.live.is_empty() && requests.by_session.is_empty());
        requests.insert([7; 16], entry(other, at));
        requests.insert([8; 16], entry(user, at));
        requests.insert([9; 16], entry(other, at + REQUEST_TTL));
        assert!(
            !requests.by_user.contains_key(&user),
            "the expired user's entry is gone"
        );
        assert_eq!(requests.by_user.len(), 1);
    }

    /// P13: no request of a purged user reads as profiled, even a live one served profiled.
    #[tokio::test]
    async fn a_purged_users_request_is_not_profiled() {
        let log = memory_log();
        let who = person(1, 10);
        let req = log.issue_request(&who, true);
        log.log_impressions(
            &who,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "m",
            &[shown(50)],
        );
        assert!(log.is_profiled_request(who.user_id, &req.request_id));
        lock(&log.inner.requests).take_user(who.user_id, log.mono());
        assert!(!log.is_profiled_request(who.user_id, &req.request_id));
    }

    /// `end_user` ends every id of the user, served or not, and an entry a call in flight
    /// already holds is lowered, so that call stores nothing profiled after the end.
    #[test]
    fn end_user_ends_every_id_and_lowers_held_entries() {
        let mut requests = Requests::default();
        let (user, other) = (Id::from_i64(1), Id::from_i64(2));
        let held = issue(&mut requests, user, Id::from_i64(10), 1);
        lock(&held.served).profiled_for = Some(user);
        issue(&mut requests, user, Id::from_i64(11), 2);
        issue(&mut requests, other, Id::from_i64(12), 3);
        let requests = Mutex::new(requests);
        end(&requests, user);
        let requests = requests.into_inner().unwrap();
        let served = lock(&held.served);
        assert!(served.lowered && served.profiled_for.is_none());
        drop(served);
        let now = Instant::now();
        assert!(requests.get(&[1; 16], now).is_none());
        assert!(
            requests.get(&[2; 16], now).is_none(),
            "an unserved id is ended too"
        );
        assert!(
            requests.get(&[3; 16], now).is_some(),
            "another user's id stays"
        );
    }
}
