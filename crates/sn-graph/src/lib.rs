//! The social graph: follows, profiles by username, user search, popular user suggestions,
//! message permission and the notification inbox (DESIGN 4.2.7, 4.3.5, 4.4.3).
//!
//! Visibility follows THREAT-MODEL section 6. "Hidden" there means a block in either direction:
//! a hidden user is absent from every list, search, suggestion and notification of the other and
//! answers 404 exactly like a missing user. A mute only removes posts from feeds (CONTEXT: Mute),
//! so it is part of `hidden_set`, which feeds read, and of nothing else here. A suspended or
//! pending deletion user is treated like a missing one everywhere.
//!
//! Writes that touch counters lock the `user_counters` rows in ascending user id order, and the
//! service publishes social events only after the transaction that caused them has committed and
//! returned its connection.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use roaring::{RoaringBitmap, RoaringTreemap};
use sn_core::{Bus, Id, IdGen};

#[cfg(test)]
mod measure;
mod privacy;
mod prune;
mod purge;
mod routes;
#[cfg(test)]
mod tests;

pub use routes::router;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relationship {
    pub a_follows_b: bool,
    pub b_follows_a: bool,
    pub a_requested_b: bool,
    pub a_blocks_b: bool,
    pub b_blocks_a: bool,
    pub a_mutes_b: bool,
}

/// Section 4.10.8. Denied is answered as 404 by every caller, so a block looks like a missing user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessagePermission {
    Accepted,
    Request,
    Denied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i16)]
pub enum NotificationKind {
    Like = 1,
    Comment = 2,
    Follow = 3,
    FollowRequest = 4,
    FollowApproved = 5,
    Statement = 6,
    ReportDecision = 7,
}

impl NotificationKind {
    pub(crate) fn from_i16(v: i16) -> Option<NotificationKind> {
        Some(match v {
            1 => NotificationKind::Like,
            2 => NotificationKind::Comment,
            3 => NotificationKind::Follow,
            4 => NotificationKind::FollowRequest,
            5 => NotificationKind::FollowApproved,
            6 => NotificationKind::Statement,
            7 => NotificationKind::ReportDecision,
            _ => return None,
        })
    }

    /// The API name (DESIGN 4.4.2 Notification).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            NotificationKind::Like => "like",
            NotificationKind::Comment => "comment",
            NotificationKind::Follow => "follow",
            NotificationKind::FollowRequest => "follow_request",
            NotificationKind::FollowApproved => "follow_approved",
            NotificationKind::Statement => "statement",
            NotificationKind::ReportDecision => "report_decision",
        }
    }

    /// Kinds an actor can repeat by toggling (like, unlike, like; follow, unfollow, follow), which
    /// collapse into one notification within `DEDUP_WINDOW`. Comments, statements and decisions are
    /// each news of their own.
    fn collapses(self) -> bool {
        matches!(
            self,
            NotificationKind::Like
                | NotificationKind::Follow
                | NotificationKind::FollowRequest
                | NotificationKind::FollowApproved
        )
    }
}

pub struct NewNotification {
    pub user_id: Id,
    pub kind: NotificationKind,
    pub actor_id: Option<Id>,
    pub post_id: Option<Id>,
    pub comment_id: Option<Id>,
    pub statement_id: Option<Id>,
    pub report_id: Option<Id>,
}

/// A repeated notification of a collapsing kind from the same actor about the same post within
/// this window returns the first one instead of adding a row (design choice).
const DEDUP_WINDOW: Duration = Duration::from_secs(24 * 3600);

/// What the follower bitmap cache may weigh (design choice): 24 MiB of measured heap, so that
/// with the allocator's slack (test `followers_cache_memory_within_budget` measures at most 1.25
/// times the weight) it stays inside the 30 MB DESIGN 3.6 gives the follower bitmaps. It holds the
/// authors read most recently, which are the authors who publish; the rest are rebuilt from the
/// database on demand.
pub(crate) const FOLLOWERS_CACHE_BYTES: u64 = 24 << 20;
/// How long a follower bitmap lives after it was read from the database, updates included
/// (design choice). It bounds how long a second server process, which cannot see this one's
/// follows, keeps a stale bitmap.
const FOLLOWERS_TTL: Duration = Duration::from_secs(600);
/// The bytes the hidden set cache may hold, and how long an entry lives (design choices). The
/// time to live bounds how long a block written outside this service could go unseen.
const HIDDEN_CACHE_BYTES: u64 = 16 << 20;
const HIDDEN_TTL: Duration = Duration::from_secs(600);
/// Heap and bookkeeping counted for each cache entry besides its containers: the cache's own
/// entry (key, value, access order and expiry nodes, hash table slot), the Arc, the bitmap's
/// container vector, the allocator's headers, and the heap that loads leave fragmented around
/// what they cache. Measured, private bytes per entry of 100,000 entries in one process: 632
/// for one single value container, 654 for 2, 867 for 5, 1,284 for 10, 2,117 for 20 (about 550
/// per entry and 83 per container); through real loads (`tests/memory.rs`, the probe)
/// 100,000 authors of ten single value containers held 1,781 bytes of working set per cached
/// entry, about 450 more, which this counts too.
pub(crate) const ENTRY_OVERHEAD: usize = 1024;
/// Each container's slot in the bitmap's container vector (a 16 bit key and the store, 32
/// bytes, in a vector whose capacity runs ahead of its length) and its store's own heap block
/// with the allocator's header and rounding: 83 bytes measured, less the values counted apart.
const CONTAINER_OVERHEAD: usize = 80;
/// The heap of one bitset container: 1,024 words of 64 bits (roaring 0.12.0
/// `src/bitmap/store/bitmap_store.rs` line 18, `BITMAP_BYTES`).
const BITSET_BYTES: u64 = 8192;
/// How long the list of most followed users is reused, and how many candidates it keeps so that
/// enough remain after the per viewer filter (design choices).
const POPULAR_TTL: Duration = Duration::from_secs(60);
const POPULAR_CANDIDATES: usize = 100;
/// How many popular users `GET /suggestions/popular-users` answers (DESIGN 4.4.3).
pub(crate) const POPULAR_SHOWN: usize = 5;
/// Lock stripes of the versioned caches.
const STRIPES: usize = 256;
/// How long a key stays uncacheable after a write's commit call failed: as long as a cached
/// bitmap can live. The server may still apply such a commit after the client saw the error (a
/// lost connection, a timeout), so for this long every load of the key is served from the
/// database and never cached. A commit applied later still can be cached stale for at most one
/// time to live; the pool's `idle_in_transaction_session_timeout` (30 s) and `statement_timeout`
/// (5 s) end such a transaction on the server long before.
pub(crate) const COMMIT_QUARANTINE: Duration = FOLLOWERS_TTL;
/// The most keys in quarantine at once (design choice). When it is full, the quarantines held
/// are kept and a further unknown outcome clears the whole follower cache instead, counted in
/// `sn_graph_cache_quarantine_overflow_total` and logged.
const QUARANTINE_KEYS: usize = 10_000;
/// The most follower loads reading the database at once, process wide (design choice). A load
/// holds one page of `FOLLOWER_PAGE_ROWS`, the bitmap it builds and, at the end, the copy it
/// caches: at most a page's 20 bytes a row, twice the bitmap's weight and about 1 MiB fixed.
/// Nothing it holds is sized by an id's value: a follower alone in its container weighs 82
/// bytes, so N followers weigh at most 82 N + 1,024. A bitmap heavier than
/// `FOLLOWERS_CACHE_BYTES` is served by the load that built it and not cached. Bounds, tested
/// by `tests/memory.rs`: the cache's weight is at most `FOLLOWERS_CACHE_BYTES`, and at most 4
/// loads hold working memory at once. The process total is not bounded here: the allocator
/// keeps freed heap between cached bitmaps (DESIGN 4.7.1 records what was measured).
const MAX_FOLLOWER_LOADS: usize = 4;
/// Followers a load reads per statement (design choice): 160 KiB of decoded rows and their
/// sorted dense ids.
#[doc(hidden)]
pub const FOLLOWER_PAGE_ROWS: i64 = 8_192;

/// The heap a bitmap holds: its containers' stores, each container's slot, and the fixed entry
/// overhead. roaring 0.12.0's `statistics()` (`src/bitmap/statistics.rs`) does not report heap
/// bytes, so each figure is corrected from the crate's source:
/// - line 81 counts an array container as its capacity times 4 bytes, but the values are `u16`
///   (`src/bitmap/store/array_store/mod.rs` line 27): the heap is half that;
/// - line 87 adds `BitmapStore::capacity()`, 65,536 (`bitmap_store.rs` lines 31 to 33), which
///   counts bits: the heap is `BITSET_BYTES` per bitset container;
/// - line 93 adds a run container's serialized size, 2 bytes plus 4 per run
///   (`interval_store.rs` lines 37 to 43): the heap is the 4 bytes per run of `Interval`, two
///   `u16` (line 982), so the 2 bytes per container come off.
pub(crate) fn bitmap_weight(b: &RoaringBitmap) -> u32 {
    let st = b.statistics();
    let containers = st.n_bytes_array_containers / 2
        + u64::from(st.n_bitset_containers) * BITSET_BYTES
        + st.n_bytes_run_containers
            .saturating_sub(2 * u64::from(st.n_run_containers));
    let bytes = usize::try_from(containers)
        .unwrap_or(usize::MAX)
        .saturating_add(
            usize::try_from(st.n_containers)
                .unwrap_or(usize::MAX)
                .saturating_mul(CONTAINER_OVERHEAD),
        )
        .saturating_add(ENTRY_OVERHEAD);
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

fn treemap_weight(t: &RoaringTreemap) -> u32 {
    u32::try_from(
        t.serialized_size()
            .saturating_mul(2)
            .saturating_add(ENTRY_OVERHEAD),
    )
    .unwrap_or(u32::MAX)
}

/// Entries expire a fixed time after they were loaded; an update in place keeps that deadline.
struct LoadedFor(Duration);

impl<K, V> moka::Expiry<K, V> for LoadedFor {
    fn expire_after_create(&self, _key: &K, _value: &V, _created_at: Instant) -> Option<Duration> {
        Some(self.0)
    }
}

/// The follower bitmap cache: weighed by heap bytes, capped at `cap`, entries living `ttl` from
/// their load.
pub(crate) fn followers_cache(
    cap: u64,
    ttl: Duration,
) -> moka::sync::Cache<i64, Arc<RoaringBitmap>> {
    moka::sync::Cache::builder()
        .max_capacity(cap)
        .weigher(|_: &i64, v: &Arc<RoaringBitmap>| bitmap_weight(v))
        .expire_after(LoadedFor(ttl))
        .build()
}

/// One lock stripe of a versioned cache: a version every finished write bumps, the writes in
/// flight per key, and the keys in quarantine until the instant given.
#[derive(Default)]
struct Stripe {
    version: u64,
    writers: HashMap<i64, u32>,
    quarantine: HashMap<i64, Instant>,
}

/// What a load saw of its key's stripe before it read the database: the version, and `open`,
/// the version again or None when a write of the key was in flight or the key is in
/// quarantine, in which case the load caches nothing.
struct LoadTicket {
    open: Option<u64>,
    version: u64,
}

/// A cache filled from the database that a write never leaves disagreeing with the table.
///
/// Writes hold a guard (`FollowersWrite`) from before their transaction starts until after their
/// cache action; the guard counts the write in flight for its key and, when dropped by any path,
/// bumps the stripe version and removes the entry unless it was told the commit succeeded. A load
/// takes a ticket before it reads and inserts its result only if no write of the key was in
/// flight then or is now and the version did not move, so it never caches a state a write may
/// have changed while it read.
struct VersionedCache<V: Clone + Send + Sync + 'static> {
    cache: moka::sync::Cache<i64, V>,
    stripes: Box<[Mutex<Stripe>]>,
    /// Keys in quarantine over every stripe, expired ones included until a stripe prunes them.
    quarantined: AtomicUsize,
    /// A test clock: milliseconds added to now when quarantines are judged.
    skew_ms: AtomicU64,
}

impl<V: Clone + Send + Sync + 'static> VersionedCache<V> {
    fn new(cache: moka::sync::Cache<i64, V>) -> Self {
        VersionedCache {
            cache,
            stripes: (0..STRIPES)
                .map(|_| Mutex::new(Stripe::default()))
                .collect(),
            quarantined: AtomicUsize::new(0),
            skew_ms: AtomicU64::new(0),
        }
    }

    /// Now, as quarantines are judged (the test clock added).
    fn now(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.skew_ms.load(Ordering::Relaxed))
    }

    #[allow(
        clippy::indexing_slicing,
        reason = "the modulo keeps the index below STRIPES, the length of the slice"
    )]
    fn stripe(&self, key: i64) -> std::sync::MutexGuard<'_, Stripe> {
        let i = usize::try_from(key.unsigned_abs() % STRIPES as u64).unwrap_or(0);
        self.stripes[i]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, key: i64) -> Option<V> {
        self.cache.get(&key)
    }

    fn ticket(&self, key: i64) -> LoadTicket {
        let mut s = self.stripe(key);
        let quarantined = match s.quarantine.get(&key) {
            Some(until) if *until > self.now() => true,
            Some(_) => {
                s.quarantine.remove(&key);
                self.quarantined.fetch_sub(1, Ordering::Relaxed);
                false
            }
            None => false,
        };
        let open = !s.writers.contains_key(&key) && !quarantined;
        LoadTicket {
            open: open.then_some(s.version),
            version: s.version,
        }
    }

    fn insert_loaded(&self, key: i64, value: V, ticket: LoadTicket) {
        let s = self.stripe(key);
        // A write that began after the ticket and is still in flight needs no check here: its
        // drop, under this lock, updates in place or removes what this inserts.
        if ticket.open == Some(s.version) {
            self.cache.insert(key, value);
        }
    }

    /// Counts a write of the key in flight; its guard's drop calls `leave`.
    fn enter(&self, key: i64) {
        *self.stripe(key).writers.entry(key).or_insert(0) += 1;
    }

    /// A write of the key ended: the version moves and the write leaves the count.
    fn leave(s: &mut Stripe, key: i64) {
        s.version = s.version.wrapping_add(1);
        match s.writers.get_mut(&key) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                s.writers.remove(&key);
            }
        }
    }

    /// A write's commit call failed: the entry goes and the key is in quarantine for
    /// `COMMIT_QUARANTINE`, or, when the quarantine is full, the whole cache is cleared.
    fn quarantine(
        &self,
        s: &mut Stripe,
        key: i64,
        quarantines: &sn_core::Counter,
        overflows: &sn_core::Counter,
    ) {
        self.cache.invalidate(&key);
        let now = self.now();
        let before = s.quarantine.len();
        s.quarantine.retain(|_, until| *until > now);
        self.quarantined
            .fetch_sub(before - s.quarantine.len(), Ordering::Relaxed);
        let held = s.quarantine.contains_key(&key);
        if held || self.quarantined.load(Ordering::Relaxed) < QUARANTINE_KEYS {
            s.quarantine.insert(key, now + COMMIT_QUARANTINE);
            if !held {
                self.quarantined.fetch_add(1, Ordering::Relaxed);
            }
            quarantines.inc();
        } else {
            self.cache.invalidate_all();
            overflows.inc();
            tracing::warn!(key, "cache quarantine full: cleared the whole cache");
        }
    }
}

/// What a finished write of an author's followers asks of the cache.
enum Outcome {
    /// The write failed before its commit, or panicked.
    Unknown,
    /// The commit call failed: the server may still apply it.
    Lost,
    /// The write changed nothing in the table.
    Unchanged,
    /// The commit returned Ok after adding (true) or removing (false) this dense id.
    Committed(u32, bool),
}

/// The guard every write of an author's followers holds, from before its transaction starts
/// until after its cache action, which runs when the guard drops, on every path (success,
/// error or panic) and without an await. The write runs in a task of its own that a dropped
/// request does not cancel, so the guard drops only once the commit call has returned. A
/// committed change is applied in place only when this write is the only one of the key in
/// flight; a commit call that failed removes the entry and puts the key in quarantine for
/// `COMMIT_QUARANTINE`; any other outcome but no change at all removes the entry. Then the
/// version moves and the write leaves the count.
pub(crate) struct FollowersWrite<'a> {
    cache: &'a VersionedCache<Arc<RoaringBitmap>>,
    key: i64,
    outcome: Outcome,
    /// `sn_graph_cache_quarantine_total` and `sn_graph_cache_quarantine_overflow_total`.
    quarantines: &'a sn_core::Counter,
    overflows: &'a sn_core::Counter,
}

impl FollowersWrite<'_> {
    /// The commit returned Ok; called with no await since.
    pub(crate) fn committed(mut self, follower_dense: u32, follows: bool) {
        self.outcome = Outcome::Committed(follower_dense, follows);
    }

    /// The followee this guard is for.
    pub(crate) fn key(&self) -> i64 {
        self.key
    }

    /// The transaction wrote nothing to `follows`.
    pub(crate) fn unchanged(mut self) {
        self.outcome = Outcome::Unchanged;
    }

    /// The commit call returned an error, so the commit may still land.
    pub(crate) fn lost(mut self) {
        self.outcome = Outcome::Lost;
    }
}

impl Drop for FollowersWrite<'_> {
    fn drop(&mut self) {
        let mut s = self.cache.stripe(self.key);
        let alone = s.writers.get(&self.key) == Some(&1);
        match self.outcome {
            Outcome::Unchanged => {}
            Outcome::Committed(dense, follows) if alone => {
                if let Some(old) = self.cache.cache.get(&self.key) {
                    let mut set = RoaringBitmap::clone(&old);
                    if follows {
                        set.insert(dense);
                    } else {
                        set.remove(dense);
                    }
                    self.cache.cache.insert(self.key, Arc::new(set));
                }
            }
            Outcome::Lost => {
                self.cache
                    .quarantine(&mut s, self.key, self.quarantines, self.overflows);
            }
            Outcome::Committed(..) | Outcome::Unknown => self.cache.cache.invalidate(&self.key),
        }
        VersionedCache::<Arc<RoaringBitmap>>::leave(&mut s, self.key);
    }
}

/// The guard every write of a user's hidden set holds (a block, an unblock, a mute, an unmute,
/// the purge), from before its commit until after it: it counts the write in flight, so a load
/// that begins meanwhile is not cached, and its drop, on every path, removes the cached set,
/// moves the version so a load that read before the commit caches nothing, and leaves the count.
/// A commit call that failed also puts the key in quarantine, as a follower write does.
pub(crate) struct HiddenWrite<'a> {
    cache: &'a VersionedCache<Arc<RoaringTreemap>>,
    key: i64,
    lost: bool,
    quarantines: &'a sn_core::Counter,
    overflows: &'a sn_core::Counter,
}

impl HiddenWrite<'_> {
    /// The commit call returned an error, so the commit may still land.
    pub(crate) fn lost(&mut self) {
        self.lost = true;
    }
}

impl Drop for HiddenWrite<'_> {
    fn drop(&mut self) {
        let mut s = self.cache.stripe(self.key);
        if self.lost {
            self.cache
                .quarantine(&mut s, self.key, self.quarantines, self.overflows);
        } else {
            self.cache.cache.invalidate(&self.key);
        }
        VersionedCache::<Arc<RoaringTreemap>>::leave(&mut s, self.key);
    }
}

/// A test hook: called at the named points of a follow and an unfollow (`begun`, `locked`,
/// `target`, `written`, `notified`, `counted`, `committing`, `committed`) and of a followers
/// load (`loading` after its ticket, `loaded` after its read), it returns a future the code
/// awaits there, so a test can pause or drop the work. The answer matters at `committed` only,
/// right after a commit returned Ok: true makes the write take the path of a commit whose call
/// failed, as when the server applied it but the answer was lost. Production never sets one.
#[doc(hidden)]
pub type Seam = Arc<dyn Fn(&'static str) -> sn_core::BoxFut<'static, bool> + Send + Sync>;

#[derive(Clone)]
pub struct Graph {
    inner: Arc<Inner>,
}

struct Inner {
    pool: sqlx::PgPool,
    ids: Arc<IdGen>,
    accounts: sn_accounts::Accounts,
    bus: Bus,
    followers: VersionedCache<Arc<RoaringBitmap>>,
    hidden: VersionedCache<Arc<RoaringTreemap>>,
    /// The ranked candidates and when they were ranked; the async lock makes the refresh single
    /// flight, so concurrent requests wait for one ranking instead of each running it.
    popular: tokio::sync::Mutex<Option<(Instant, Arc<Vec<i64>>)>>,
    notification_retention_days: u32,
    limited_follow: sn_core::Counter,
    limited_follow_new: sn_core::Counter,
    limited_block: sn_core::Counter,
    limited_search: sn_core::Counter,
    limited_read: sn_core::Counter,
    bitmap_rebuilds: sn_core::Counter,
    quarantines: sn_core::Counter,
    quarantine_overflows: sn_core::Counter,
    /// The follower loads in flight per key with the version they started at, so concurrent
    /// loads of a key share one query while no write ended between them.
    loads: Mutex<HashMap<i64, LoadFlight>>,
    load_slots: tokio::sync::Semaphore,
    seam: std::sync::RwLock<Option<Seam>>,
}

/// One follower load in flight: the version it started at and the cell its result fills.
type LoadFlight = (u64, Arc<tokio::sync::OnceCell<Arc<RoaringBitmap>>>);

/// Leaves a load's flight on every path: removes the flight from the map unless a newer one
/// replaced it.
struct LeaveFlight<'a> {
    loads: &'a Mutex<HashMap<i64, LoadFlight>>,
    key: i64,
    cell: Arc<tokio::sync::OnceCell<Arc<RoaringBitmap>>>,
}

impl Drop for LeaveFlight<'_> {
    fn drop(&mut self) {
        let mut loads = self.loads.lock().unwrap_or_else(PoisonError::into_inner);
        if loads
            .get(&self.key)
            .is_some_and(|(_, cell)| Arc::ptr_eq(cell, &self.cell))
        {
            loads.remove(&self.key);
        }
    }
}

/// The visibility rule of THREAT-MODEL section 6 for the posts and lists of user `u` seen by
/// viewer $1 (NULL when signed out): active, and the viewer themself or not hidden and (public
/// or followed by the viewer).
macro_rules! visible_to_viewer {
    ($u:literal) => {
        concat!(
            $u,
            ".state = 0 AND (",
            $u,
            ".id = $1 OR ((NOT ",
            $u,
            ".is_private OR EXISTS (SELECT 1 FROM follows vf WHERE vf.follower_id = $1 \
             AND vf.followee_id = ",
            $u,
            ".id)) AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 \
             AND vb.blocked_id = ",
            $u,
            ".id) AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = ",
            $u,
            ".id AND vb.blocked_id = $1)))"
        )
    };
}

/// User `u` is active and no block stands between `u` and viewer $1, in either direction.
macro_rules! shown_to_viewer {
    ($u:literal) => {
        concat!(
            $u,
            ".state = 0 AND NOT EXISTS (SELECT 1 FROM blocks sb WHERE sb.blocker_id = $1 \
             AND sb.blocked_id = ",
            $u,
            ".id) AND NOT EXISTS (SELECT 1 FROM blocks sb WHERE sb.blocker_id = ",
            $u,
            ".id AND sb.blocked_id = $1)"
        )
    };
}
pub(crate) use {shown_to_viewer, visible_to_viewer};

pub(crate) const VISIBLE_AUTHORS_SQL: &str = concat!(
    "SELECT u.id FROM users u WHERE u.id = ANY($2) AND ",
    visible_to_viewer!("u")
);

pub(crate) const RELATIONSHIP_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2), \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $2 AND followee_id = $1), \
     EXISTS (SELECT 1 FROM follow_requests WHERE requester_id = $1 AND target_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1), \
     EXISTS (SELECT 1 FROM mutes WHERE muter_id = $1 AND muted_id = $2)";

pub(crate) const HIDDEN_SQL: &str = "SELECT blocked_id FROM blocks WHERE blocker_id = $1 \
     UNION ALL SELECT blocker_id FROM blocks WHERE blocked_id = $1 \
     UNION ALL SELECT muted_id FROM mutes WHERE muter_id = $1";

/// One page of an author's followers after a follower id, in follower id order, with their dense
/// ids. The page is read from `follows_followee` by its own key, and each of its rows reaches
/// `users` by primary key in a subquery run per row, so a page reads one page of users at any
/// offset, under a custom or a generic plan.
#[doc(hidden)]
pub const FOLLOWER_LOAD_PAGE_SQL: &str = "SELECT f.follower_id, \
     (SELECT u.dense_id FROM users u WHERE u.id = f.follower_id) \
     FROM (SELECT follower_id FROM follows WHERE followee_id = $1 AND follower_id > $2 \
     ORDER BY follower_id LIMIT $3) f ORDER BY f.follower_id";

pub(crate) const FOLLOWER_COUNTS_SQL: &str =
    "SELECT user_id, follower_count FROM user_counters WHERE user_id = ANY($1)";

pub(crate) const FOLLOWEE_IDS_SQL: &str =
    "SELECT followee_id FROM follows WHERE follower_id = $1 ORDER BY followee_id";

/// The facts of DESIGN 4.10.8 for one ordered pair; no row when either user is missing.
pub(crate) const MAY_MESSAGE_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2) \
       OR EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1), \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2), \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $2 AND followee_id = $1), \
     t.adult_from > (now() AT TIME ZONE 'UTC')::date, \
     f.restricted OR f.created_at > now() - interval '24 hours', \
     f.state = 0 AND t.state = 0 \
     FROM users f, users t WHERE f.id = $1 AND t.id = $2";

pub(crate) const FOLLOWS_ALL_SQL: &str =
    "SELECT count(*) FROM follows WHERE follower_id = $1 AND followee_id = ANY($2)";

/// Adds $2 to a post count, creating the row on first use; never below zero.
pub(crate) const ADJUST_POSTS_SQL: &str = "INSERT INTO user_counters (user_id, post_count) \
     VALUES ($1, GREATEST($2, 0)) ON CONFLICT (user_id) DO UPDATE \
     SET post_count = GREATEST(user_counters.post_count + $2, 0)";

/// Whether a block stands between user $1 and actor $2, and the notification this one would
/// repeat: same user, actor, kind and post within the window. Every column it compares is a key
/// of `notifications_dedup` `(user_id, actor_id, kind, coalesce(post_id, 0), id DESC) WHERE
/// actor_id IS NOT NULL`, whose predicate `actor_id = $2` implies, so under either plan mode it
/// reads the entries of this actor, kind and post only, however many others the user holds.
/// Post ids are positive, so 0 stands for no post.
pub(crate) const NOTIFY_CHECK_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2) \
       OR EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1), \
     (SELECT id FROM notifications WHERE $6 AND user_id = $1 AND actor_id = $2 AND kind = $3 \
        AND coalesce(post_id, 0) = coalesce($4::bigint, 0) AND id >= $5 \
        ORDER BY id DESC LIMIT 1)";

/// The transaction level lock that makes the repeat check exact: callers of `notify` with the
/// same user, actor, kind and post take it before the check, so the second waits until the
/// first commits and its check, a new statement under read committed, sees the first row. A
/// unique index cannot do it: the window moves with the clock, which an index predicate may not
/// name, and a repeat after the window must add a row. Class 7004 (7001 is the audit chain, 7002
/// the job claims, 7003 the login burst check).
pub(crate) const NOTIFY_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(7004, $1)";

pub(crate) const NOTIFY_INSERT_SQL: &str = "INSERT INTO notifications \
     (id, user_id, kind, actor_id, post_id, comment_id, statement_id, report_id) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)";

/// The most followed public active users, for the suggestion list. `user_counters` has no index
/// on `follower_count`, so this reads the whole table; it runs at most once per `POPULAR_TTL`.
pub(crate) const POPULAR_SQL: &str = "SELECT c.user_id FROM user_counters c \
     JOIN users u ON u.id = c.user_id \
     WHERE c.follower_count > 0 AND u.state = 0 AND NOT u.is_private \
     ORDER BY c.follower_count DESC, c.user_id LIMIT 100";

/// The second key of `NOTIFY_LOCK_SQL`: the user, actor, kind and post folded to 31 bits. Two
/// different repeats sharing a key only wait for each other.
fn dedup_lock_key(user: Id, actor: Id, kind: NotificationKind, post: Option<Id>) -> i32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in [
        user.as_i64(),
        actor.as_i64(),
        kind as i64,
        post.map_or(0, Id::as_i64),
    ] {
        h ^= u64::from_ne_bytes(v.to_ne_bytes());
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        h ^= h >> 29;
    }
    i32::try_from(h & 0x7fff_ffff).unwrap_or(0)
}

fn to_ids(raw: &[Id]) -> Vec<i64> {
    raw.iter().map(|id| id.as_i64()).collect()
}

/// An IdGen failure as a database layer error, the error type of the methods that mint ids.
fn id_failure(e: sn_core::IdError) -> sqlx::Error {
    sqlx::Error::Encode(Box::new(e))
}

impl Graph {
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        bus: Bus,
        cfg: &sn_core::SafetyConfig,
        metrics: sn_core::Metrics,
    ) -> Graph {
        let hidden = moka::sync::Cache::builder()
            .max_capacity(HIDDEN_CACHE_BYTES)
            .time_to_live(HIDDEN_TTL)
            .weigher(|_: &i64, v: &Arc<RoaringTreemap>| treemap_weight(v))
            .build();
        Graph {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                bus,
                followers: VersionedCache::new(followers_cache(
                    FOLLOWERS_CACHE_BYTES,
                    FOLLOWERS_TTL,
                )),
                hidden: VersionedCache::new(hidden),
                popular: tokio::sync::Mutex::new(None),
                notification_retention_days: cfg.notification_retention_days,
                limited_follow: metrics.counter("sn_rate_limited_total", &[("action", "follow")]),
                limited_follow_new: metrics
                    .counter("sn_rate_limited_total", &[("action", "follow_new_user")]),
                limited_block: metrics.counter("sn_rate_limited_total", &[("action", "block")]),
                limited_search: metrics.counter("sn_rate_limited_total", &[("action", "search")]),
                limited_read: metrics.counter("sn_rate_limited_total", &[("action", "graph_read")]),
                bitmap_rebuilds: metrics.counter("sn_graph_bitmap_rebuilds_total", &[]),
                quarantines: metrics.counter("sn_graph_cache_quarantine_total", &[]),
                quarantine_overflows: metrics
                    .counter("sn_graph_cache_quarantine_overflow_total", &[]),
                loads: Mutex::new(HashMap::new()),
                load_slots: tokio::sync::Semaphore::new(MAX_FOLLOWER_LOADS),
                seam: std::sync::RwLock::new(None),
            }),
        }
    }

    pub async fn relationship(&self, a: Id, b: Id) -> Result<Relationship, sqlx::Error> {
        let (a_follows_b, b_follows_a, a_requested_b, a_blocks_b, b_blocks_a, a_mutes_b): (
            bool,
            bool,
            bool,
            bool,
            bool,
            bool,
        ) = sqlx::query_as(RELATIONSHIP_SQL)
            .bind(a.as_i64())
            .bind(b.as_i64())
            .fetch_one(&self.inner.pool)
            .await?;
        Ok(Relationship {
            a_follows_b,
            b_follows_a,
            a_requested_b,
            a_blocks_b,
            b_blocks_a,
            a_mutes_b,
        })
    }

    /// Users the viewer blocks, users who block the viewer, users the viewer mutes. Cached for
    /// at most 10 minutes from the load. The block, unblock, mute, unmute and purge writers of
    /// this crate hold a guard on each set they change from before their commit until after it
    /// (`HiddenWrite`), so a set read before a commit is never cached after it; the time to live
    /// bounds only a change written outside this process.
    pub async fn hidden_set(&self, viewer: Id) -> Result<Arc<RoaringTreemap>, sqlx::Error> {
        let key = viewer.as_i64();
        if let Some(set) = self.inner.hidden.get(key) {
            return Ok(set);
        }
        let ticket = self.inner.hidden.ticket(key);
        let rows: Vec<i64> = sqlx::query_scalar(HIDDEN_SQL)
            .bind(key)
            .fetch_all(&self.inner.pool)
            .await?;
        self.seam("hidden_loaded").await;
        let set: Arc<RoaringTreemap> = Arc::new(
            rows.into_iter()
                .filter_map(|id| u64::try_from(id).ok())
                .collect(),
        );
        self.inner.hidden.insert_loaded(key, set.clone(), ticket);
        Ok(set)
    }

    /// Authors of `authors` whose posts the viewer may see (section 6 of THREAT-MODEL): public or
    /// followed, not hidden, not self excluded. "Hidden" is a block in either direction; a mute
    /// does not remove an author here, because a mute only keeps posts out of feeds, which feeds
    /// do through `hidden_set`. Suspended and pending deletion authors are never visible.
    pub async fn visible_authors(
        &self,
        viewer: Option<Id>,
        authors: &[Id],
    ) -> Result<HashSet<Id>, sqlx::Error> {
        if authors.is_empty() {
            return Ok(HashSet::new());
        }
        let rows: Vec<i64> = sqlx::query_scalar(VISIBLE_AUTHORS_SQL)
            .bind(viewer.map(Id::as_i64))
            .bind(to_ids(authors))
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(rows.into_iter().map(Id::from_i64).collect())
    }

    /// The dense ids of the author's followers. Cached for 10 minutes from the load; a follow or
    /// unfollow of this service updates a cached bitmap in place after its commit when it is the
    /// only write of the author in flight, and removes it otherwise. A load caches its result only
    /// when no write of the author was in flight while it read (see `VersionedCache`). Concurrent
    /// loads of one author share one query unless a write of it ended between them, and at most
    /// `MAX_FOLLOWER_LOADS` read the database at once.
    pub async fn followers_dense(&self, author_id: Id) -> Result<Arc<RoaringBitmap>, sqlx::Error> {
        let key = author_id.as_i64();
        if let Some(set) = self.inner.followers.get(key) {
            return Ok(set);
        }
        let ticket = self.inner.followers.ticket(key);
        let cell = {
            let mut loads = self
                .inner
                .loads
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match loads.get(&key) {
                Some((version, cell)) if *version == ticket.version => cell.clone(),
                _ => {
                    let cell = Arc::new(tokio::sync::OnceCell::new());
                    loads.insert(key, (ticket.version, cell.clone()));
                    cell
                }
            }
        };
        let flight = LeaveFlight {
            loads: &self.inner.loads,
            key,
            cell,
        };
        flight
            .cell
            .get_or_try_init(|| self.load_followers(key, ticket))
            .await
            .cloned()
    }

    /// Reads the author's followers from the database, holding one of the load slots, and
    /// caches them when the ticket allows.
    async fn load_followers(
        &self,
        key: i64,
        ticket: LoadTicket,
    ) -> Result<Arc<RoaringBitmap>, sqlx::Error> {
        let _slot = self
            .inner
            .load_slots
            .acquire()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        self.seam("loading").await;
        // Pages of `FOLLOWER_PAGE_ROWS` in one read only snapshot, so a load holds one page and
        // the bitmap it builds whatever the follower count. Each page is its own statement under
        // the statement timeout; the load as a whole has no time limit, and between pages the
        // transaction is idle only while this task waits for the runtime.
        let mut tx = self.inner.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        // Each page's dense ids go straight into the bitmap, sorted so they reach each container
        // in order; nothing is sized by an id's value.
        let mut built = RoaringBitmap::new();
        let mut dense_ids: Vec<u32> = Vec::with_capacity(FOLLOWER_PAGE_ROWS as usize);
        let mut after = 0_i64;
        loop {
            let page: Vec<(i64, Option<i32>)> = sqlx::query_as(FOLLOWER_LOAD_PAGE_SQL)
                .bind(key)
                .bind(after)
                .bind(FOLLOWER_PAGE_ROWS)
                .fetch_all(&mut *tx)
                .await?;
            dense_ids.clear();
            dense_ids.extend(page.iter().filter_map(|(_, d)| u32::try_from((*d)?).ok()));
            dense_ids.sort_unstable();
            built.extend(dense_ids.iter().copied());
            match page.last() {
                Some((last, _)) if page.len() == FOLLOWER_PAGE_ROWS as usize => after = *last,
                _ => break,
            }
            self.seam("page").await;
        }
        drop(dense_ids);
        tx.commit().await?;
        self.seam("loaded").await;
        self.inner.bitmap_rebuilds.inc();
        // The cached bitmap is a copy, so its array containers hold no spare capacity.
        let set = Arc::new(built.clone());
        drop(built);
        self.inner.followers.insert_loaded(key, set.clone(), ticket);
        Ok(set)
    }

    /// Every author asked for, with 0 for an author without a counter row.
    pub async fn follower_counts(&self, authors: &[Id]) -> Result<HashMap<Id, u64>, sqlx::Error> {
        let mut counts: HashMap<Id, u64> = authors.iter().map(|a| (*a, 0)).collect();
        if authors.is_empty() {
            return Ok(counts);
        }
        let rows: Vec<(i64, i64)> = sqlx::query_as(FOLLOWER_COUNTS_SQL)
            .bind(to_ids(authors))
            .fetch_all(&self.inner.pool)
            .await?;
        for (id, n) in rows {
            counts.insert(Id::from_i64(id), u64::try_from(n).unwrap_or(0));
        }
        Ok(counts)
    }

    /// Everyone the viewer follows, in id order.
    pub async fn followee_ids(&self, viewer: Id) -> Result<Vec<Id>, sqlx::Error> {
        let rows: Vec<i64> = sqlx::query_scalar(FOLLOWEE_IDS_SQL)
            .bind(viewer.as_i64())
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(rows.into_iter().map(Id::from_i64).collect())
    }

    /// DESIGN 4.10.8. A missing, suspended or pending deletion user on either side, and a user
    /// writing to themself, are Denied too.
    pub async fn may_message(&self, from: Id, to: Id) -> Result<MessagePermission, sqlx::Error> {
        if from == to {
            return Ok(MessagePermission::Denied);
        }
        let row: Option<(bool, bool, bool, bool, bool, bool)> = sqlx::query_as(MAY_MESSAGE_SQL)
            .bind(from.as_i64())
            .bind(to.as_i64())
            .fetch_optional(&self.inner.pool)
            .await?;
        let Some((blocked, from_follows, to_follows, to_minor, from_limited, active)) = row else {
            return Ok(MessagePermission::Denied);
        };
        Ok(if !active || blocked || (to_minor && !to_follows) {
            MessagePermission::Denied
        } else if from_follows && to_follows {
            MessagePermission::Accepted
        } else if from_limited {
            MessagePermission::Denied
        } else {
            MessagePermission::Request
        })
    }

    /// For group adds: whether `minor` follows every user in `others` (section 4.10.8). The user
    /// among the others, and repeats, are ignored.
    pub async fn follows_all(&self, user: Id, others: &[Id]) -> Result<bool, sqlx::Error> {
        let wanted: HashSet<i64> = others
            .iter()
            .map(|o| o.as_i64())
            .filter(|o| *o != user.as_i64())
            .collect();
        if wanted.is_empty() {
            return Ok(true);
        }
        let wanted: Vec<i64> = wanted.into_iter().collect();
        let n: i64 = sqlx::query_scalar(FOLLOWS_ALL_SQL)
            .bind(user.as_i64())
            .bind(&wanted)
            .fetch_one(&self.inner.pool)
            .await?;
        Ok(usize::try_from(n).ok() == Some(wanted.len()))
    }

    /// Adds `delta` to the user's post count in the caller's transaction, never below zero. It
    /// takes the user's counter row lock, which the caller holds until its commit.
    pub async fn adjust_post_count(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        delta: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(ADJUST_POSTS_SQL)
            .bind(user_id.as_i64())
            .bind(delta)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Stores a notification in the caller's transaction and returns its id. Nothing is stored,
    /// and None is returned, when the actor is the user or a block stands between them in either
    /// direction. A like, follow, follow request or approval that repeats one from the same actor
    /// about the same post within 24 hours returns the earlier notification's id instead of
    /// adding a row, so toggling cannot flood the inbox. Concurrent repeats are serialised by
    /// `NOTIFY_LOCK_SQL` until the first commits, so exactly one row is added; the caller's
    /// transaction must run at read committed, the default.
    pub async fn notify(
        &self,
        conn: &mut sqlx::PgConnection,
        n: NewNotification,
    ) -> Result<Option<Id>, sqlx::Error> {
        if n.actor_id == Some(n.user_id) {
            return Ok(None);
        }
        if let Some(actor) = n.actor_id {
            if n.kind.collapses() {
                sqlx::query(NOTIFY_LOCK_SQL)
                    .bind(dedup_lock_key(n.user_id, actor, n.kind, n.post_id))
                    .execute(&mut *conn)
                    .await?;
            }
            let window_ms = i64::try_from(DEDUP_WINDOW.as_millis()).unwrap_or(i64::MAX);
            let now_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
            let since = Id::min_at(now_ms.saturating_sub(window_ms));
            let (hidden, earlier): (bool, Option<i64>) = sqlx::query_as(NOTIFY_CHECK_SQL)
                .bind(n.user_id.as_i64())
                .bind(actor.as_i64())
                .bind(n.kind as i16)
                .bind(n.post_id.map(Id::as_i64))
                .bind(since.as_i64())
                .bind(n.kind.collapses())
                .fetch_one(&mut *conn)
                .await?;
            if hidden {
                return Ok(None);
            }
            if let Some(id) = earlier {
                return Ok(Some(Id::from_i64(id)));
            }
        }
        let id = self.inner.ids.next_id().map_err(id_failure)?;
        sqlx::query(NOTIFY_INSERT_SQL)
            .bind(id.as_i64())
            .bind(n.user_id.as_i64())
            .bind(n.kind as i16)
            .bind(n.actor_id.map(Id::as_i64))
            .bind(n.post_id.map(Id::as_i64))
            .bind(n.comment_id.map(Id::as_i64))
            .bind(n.statement_id.map(Id::as_i64))
            .bind(n.report_id.map(Id::as_i64))
            .execute(conn)
            .await?;
        Ok(Some(id))
    }

    /// notifications.prune (DESIGN 4.11), with the retention of
    /// `safety.notification_retention_days`.
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        prune::handlers(&self.inner.pool, self.inner.notification_retention_days)
    }

    /// The candidates for popular user suggestions, most followed first, ranked at most once per
    /// `POPULAR_TTL`; concurrent callers wait for the one ranking in flight.
    pub(crate) async fn popular_candidates(&self) -> Result<Arc<Vec<i64>>, sqlx::Error> {
        let mut cached = self.inner.popular.lock().await;
        if let Some((at, list)) = cached.as_ref()
            && at.elapsed() < POPULAR_TTL
        {
            return Ok(list.clone());
        }
        let rows: Vec<i64> = sqlx::query_scalar(POPULAR_SQL)
            .fetch_all(&self.inner.pool)
            .await?;
        debug_assert!(rows.len() <= POPULAR_CANDIDATES);
        let list = Arc::new(rows);
        *cached = Some((Instant::now(), list.clone()));
        Ok(list)
    }

    /// The guard a write of the followee's followers holds from before its transaction starts;
    /// see `FollowersWrite`.
    pub(crate) fn write_followers(&self, followee: Id) -> FollowersWrite<'_> {
        let key = followee.as_i64();
        let cache = &self.inner.followers;
        cache.enter(key);
        FollowersWrite {
            cache,
            key,
            outcome: Outcome::Unknown,
            quarantines: &self.inner.quarantines,
            overflows: &self.inner.quarantine_overflows,
        }
    }

    /// The guard a write of the user's hidden set holds until after its commit; see
    /// `HiddenWrite`.
    pub(crate) fn write_hidden(&self, user: Id) -> HiddenWrite<'_> {
        let key = user.as_i64();
        let cache = &self.inner.hidden;
        cache.enter(key);
        HiddenWrite {
            cache,
            key,
            lost: false,
            quarantines: &self.inner.quarantines,
            overflows: &self.inner.quarantine_overflows,
        }
    }

    /// Moves the clock quarantines are judged by forward, for tests.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.inner.followers.skew_ms.fetch_add(
            u64::try_from(by.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// The follower cache's weight, for the memory test.
    #[doc(hidden)]
    pub fn cached_followers_weight(&self) -> u64 {
        let cache = &self.inner.followers.cache;
        cache.run_pending_tasks();
        cache.weighted_size()
    }

    /// Sets or clears the test hook of `Seam`.
    #[doc(hidden)]
    pub fn set_seam(&self, seam: Option<Seam>) {
        *self
            .inner
            .seam
            .write()
            .unwrap_or_else(PoisonError::into_inner) = seam;
    }

    /// Awaits the test hook at `point`, when one is set, and answers its value (false when
    /// none is set).
    pub(crate) async fn seam(&self, point: &'static str) -> bool {
        let hook = self
            .inner
            .seam
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match hook {
            Some(hook) => hook(point).await,
            None => false,
        }
    }

    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        &self.inner.pool
    }

    pub(crate) fn accounts(&self) -> &sn_accounts::Accounts {
        &self.inner.accounts
    }

    pub(crate) fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub(crate) fn count_limited(&self, action: sn_core::RateAction) {
        match action {
            sn_core::RateAction::Follow => self.inner.limited_follow.inc(),
            sn_core::RateAction::FollowNewUser => self.inner.limited_follow_new.inc(),
            sn_core::RateAction::Block => self.inner.limited_block.inc(),
            sn_core::RateAction::Search => self.inner.limited_search.inc(),
            _ => self.inner.limited_read.inc(),
        }
    }
}
