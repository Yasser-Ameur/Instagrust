//! The in-memory side of the feed (DESIGN 4.7.1): timelines per viewer, the lists of big
//! authors, the recent publish ring and the follower bitmaps the fan-out reads, kept current by
//! the bus.
//!
//! Every structure that a build fills is a `Store`: a cache of timelines and the builds in
//! flight. A build registers its slot before it reads anything; every event that would touch the
//! timeline while the build runs is queued on the slot under the same lock and replayed once the
//! build has read, so no publish, unfollow or deletion that lands during a build is lost. A
//! follow of the viewer during the build, or a lagged bus, marks the build stale: it serves its
//! request and is not cached.
//!
//! Events reach a cached timeline through the store's index, not through the cache: a read of
//! the cache counts as a use and would keep a timeline that only the fan-out touches from ever
//! idling out, and it costs more than the insert itself.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use roaring::RoaringBitmap;
use sn_core::{Id, PostKind, SocialEvent};
use sn_social::PostMeta;
use tokio::sync::watch;

use crate::source::Source;
use crate::timeline::{Entry, Timeline};

/// How long and how many publishes the recent publish ring keeps (design choices).
const RING_SPAN_MS: i64 = 10 * 60 * 1000;
const RING_MAX: usize = 100_000;
/// How far before its start a build merges ring entries in.
const RING_LOOKBACK_MS: i64 = 5_000;
/// Entries may reach the ring a little out of feed id order; a scan from the newest end stops
/// this far below the time it looks for.
const RING_DISORDER_MS: i64 = 60_000;
/// Big author lists kept at once (design choice).
const AUTHOR_LISTS: u64 = 10_000;
/// The heap the feed side follower bitmaps may weigh, and how long one lives from its load,
/// patches included (design choices). Only authors at or under the fan-out threshold are held.
const FOLLOWERS_CACHE_BYTES: u64 = 8 * 1024 * 1024;
const FOLLOWERS_TTL: Duration = Duration::from_secs(600);
/// A fan-out read that fails is tried this many times in all, after these pauses.
const FANOUT_ATTEMPTS: usize = 3;
const FANOUT_RETRY_PAUSE: Duration = Duration::from_millis(50);
/// What a timeline costs besides its entries: the cache entry, the Arc, the mutex and the deque.
const TIMELINE_OVERHEAD: usize = 160;
const ENTRY_BYTES: usize = std::mem::size_of::<Entry>();

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Milliseconds since the Unix epoch, UTC.
pub fn now_ms() -> i64 {
    let now = time::OffsetDateTime::now_utc();
    i64::try_from(now.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

/// The entry of a published post.
pub(crate) fn entry_of(p: &PostMeta) -> Entry {
    Entry {
        feed_id: p.feed_id.as_i64(),
        post_id: p.post_id.as_i64(),
        author_id: p.author_id.as_i64(),
    }
}

/// What a build in flight must replay, in arrival order.
#[derive(Clone, Copy)]
enum Op {
    Insert(Entry),
    RemoveAuthor(i64),
    RemovePost(i64),
}

struct Slot {
    ops: Vec<Op>,
    stale: bool,
    /// Some(true) once the build is cached, Some(false) when it ended without being cached.
    done: watch::Sender<Option<bool>>,
}

type Shared = Arc<Mutex<Timeline>>;

/// A cache of timelines and the builds in flight, keyed by viewer dense id or by author.
#[doc(hidden)]
pub struct Store<K> {
    cache: moka::sync::Cache<K, Shared>,
    /// Every timeline the cache holds, for the events; the cache's eviction removes its entry.
    /// Lock order: `slots`, then `index`; nothing calls the cache while holding `index`.
    index: Arc<Mutex<HashMap<K, Shared>>>,
    slots: Mutex<HashMap<K, Slot>>,
}

/// Leaves a build's slot on every path but success, so a dropped or failed build never leaves
/// its waiters waiting.
struct Leave<'a, K: Hash + Eq + Copy + Send + Sync + 'static> {
    store: &'a Store<K>,
    key: K,
    armed: bool,
}

impl<K: Hash + Eq + Copy + Send + Sync + 'static> Drop for Leave<'_, K> {
    fn drop(&mut self) {
        if self.armed
            && let Some(slot) = lock(&self.store.slots).remove(&self.key)
        {
            slot.done.send_replace(Some(false));
        }
    }
}

impl<K: Hash + Eq + Copy + Send + Sync + 'static> Store<K> {
    pub fn new(
        builder: moka::sync::CacheBuilder<K, Shared, moka::sync::Cache<K, Shared>>,
    ) -> Store<K> {
        let index: Arc<Mutex<HashMap<K, Shared>>> = Arc::default();
        let gone = index.clone();
        let cache = builder
            .eviction_listener(move |k: Arc<K>, t: Shared, _| {
                let mut index = lock(&gone);
                // A rebuild may already have put its own timeline under the key.
                if index.get(&*k).is_some_and(|held| Arc::ptr_eq(held, &t)) {
                    index.remove(&*k);
                }
            })
            .build();
        Store {
            cache,
            index,
            slots: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, key: &K) -> Option<Arc<Mutex<Timeline>>> {
        self.cache.get(key)
    }

    pub fn entry_count(&self) -> u64 {
        self.cache.run_pending_tasks();
        self.cache.entry_count()
    }

    /// The cached timeline, or one built by `build`. Concurrent callers for one key wait for a
    /// single build; when it ends uncached (stale, failed or dropped) the next of them builds.
    pub async fn get_or_build<F, Fut>(
        &self,
        key: K,
        epoch: &AtomicU64,
        build: F,
    ) -> Result<Arc<Mutex<Timeline>>, sqlx::Error>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Timeline, sqlx::Error>>,
    {
        let mut build = Some(build);
        loop {
            if let Some(t) = self.cache.get(&key) {
                return Ok(t);
            }
            let waiting = {
                let mut slots = lock(&self.slots);
                // Read again under the lock: a build may have finished since.
                if let Some(t) = self.cache.get(&key) {
                    return Ok(t);
                }
                match slots.get(&key) {
                    Some(slot) => Some(slot.done.subscribe()),
                    None => {
                        slots.insert(
                            key,
                            Slot {
                                ops: Vec::new(),
                                stale: false,
                                done: watch::Sender::new(None),
                            },
                        );
                        None
                    }
                }
            };
            if let Some(mut rx) = waiting {
                // Any outcome sends us round again: the cache answers or we build.
                let _ = rx.wait_for(Option::is_some).await;
                continue;
            }
            let Some(build) = build.take() else {
                // Unreachable: a caller leads at most once, since leading always returns.
                return Err(sqlx::Error::Protocol("a build was led twice".into()));
            };
            let mut leave = Leave {
                store: self,
                key,
                armed: true,
            };
            let start = epoch.load(Ordering::Acquire);
            let mut tl = build().await?;
            let mut slots = lock(&self.slots);
            let mut stale = epoch.load(Ordering::Acquire) != start;
            if let Some(slot) = slots.remove(&key) {
                for op in slot.ops {
                    match op {
                        Op::Insert(e) => {
                            tl.insert(e);
                        }
                        Op::RemoveAuthor(a) => tl.remove_author(a),
                        Op::RemovePost(p) => tl.remove_post(p),
                    }
                }
                stale |= slot.stale;
                slot.done.send_replace(Some(!stale));
            } else {
                // The slot went with a clear of everything.
                stale = true;
            }
            leave.armed = false;
            let tl = Arc::new(Mutex::new(tl));
            if !stale {
                // Index first, so an eviction that follows the insert at once finds it there.
                lock(&self.index).insert(key, tl.clone());
                self.cache.insert(key, tl.clone());
            }
            drop(slots);
            return Ok(tl);
        }
    }

    /// Adds `e` to the timeline of every key that has one cached or building. Returns how many
    /// timelines took it.
    pub fn deliver_many(&self, keys: impl Iterator<Item = K>, e: Entry) -> u64 {
        let mut slots = lock(&self.slots);
        let index = lock(&self.index);
        let mut added = 0;
        for k in keys {
            if let Some(slot) = slots.get_mut(&k) {
                slot.ops.push(Op::Insert(e));
                added += 1;
            } else if let Some(t) = index.get(&k)
                && lock(t).insert(e)
            {
                added += 1;
            }
        }
        added
    }

    pub fn remove_author(&self, key: K, author: i64) {
        let mut slots = lock(&self.slots);
        if let Some(slot) = slots.get_mut(&key) {
            slot.ops.push(Op::RemoveAuthor(author));
        }
        if let Some(t) = lock(&self.index).get(&key) {
            lock(t).remove_author(author);
        }
    }

    /// Removes a post from the one timeline of `key`.
    pub fn remove_post(&self, key: K, post: i64) {
        let mut slots = lock(&self.slots);
        if let Some(slot) = slots.get_mut(&key) {
            slot.ops.push(Op::RemovePost(post));
        }
        if let Some(t) = lock(&self.index).get(&key) {
            lock(t).remove_post(post);
        }
    }

    /// The sweep of a deleted post through every timeline in memory.
    pub fn remove_post_everywhere(&self, post: i64) {
        let mut slots = lock(&self.slots);
        for slot in slots.values_mut() {
            slot.ops.push(Op::RemovePost(post));
        }
        for t in lock(&self.index).values() {
            lock(t).remove_post(post);
        }
    }

    /// Drops the key's timeline; a build in flight for it is not cached.
    pub fn invalidate(&self, key: K) {
        let mut slots = lock(&self.slots);
        if let Some(slot) = slots.get_mut(&key) {
            slot.stale = true;
        }
        lock(&self.index).remove(&key);
        self.cache.invalidate(&key);
    }

    /// Drops every timeline; no build in flight is cached.
    pub fn clear(&self) {
        let mut slots = lock(&self.slots);
        for slot in slots.values_mut() {
            slot.stale = true;
        }
        lock(&self.index).clear();
        self.cache.invalidate_all();
    }
}

/// The publishes of the last 10 minutes, at most 100,000, oldest first.
#[derive(Default)]
struct Ring {
    q: VecDeque<(i64, Entry)>,
}

impl Ring {
    fn push(&mut self, at_ms: i64, e: Entry, now: i64) {
        self.q.push_back((at_ms, e));
        while self.q.len() > RING_MAX
            || self.q.front().is_some_and(|(t, _)| *t < now - RING_SPAN_MS)
        {
            self.q.pop_front();
        }
    }

    fn since(&self, from_ms: i64) -> Vec<Entry> {
        self.q
            .iter()
            .rev()
            .take_while(|(t, _)| *t >= from_ms - RING_DISORDER_MS)
            .filter(|(t, _)| *t >= from_ms)
            .map(|(_, e)| *e)
            .collect()
    }
}

/// Entries expire a fixed time after their load; a patch in place keeps that deadline.
struct LoadedFor(Duration);

impl<K, V> moka::Expiry<K, V> for LoadedFor {
    fn expire_after_create(&self, _: &K, _: &V, _: std::time::Instant) -> Option<Duration> {
        Some(self.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cfg {
    pub capacity: usize,
    pub threshold: u64,
}

pub(crate) struct EngineMetrics {
    pub builds_timeline: sn_core::Counter,
    pub builds_list: sn_core::Counter,
    pub fanout_inserts: sn_core::Counter,
    pub fanout_failures: sn_core::Counter,
    pub lagged: sn_core::Counter,
    pub follower_hits: sn_core::Counter,
    pub follower_misses: sn_core::Counter,
    pub follower_big: sn_core::Counter,
    pub timelines_cached: sn_core::Gauge,
}

impl EngineMetrics {
    pub fn new(m: &sn_core::Metrics) -> EngineMetrics {
        EngineMetrics {
            builds_timeline: m.counter("sn_feed_build_total", &[("source", "timeline")]),
            builds_list: m.counter("sn_feed_build_total", &[("source", "author_list")]),
            fanout_inserts: m.counter("sn_feed_fanout_inserts_total", &[]),
            fanout_failures: m.counter("sn_feed_fanout_failures_total", &[]),
            lagged: m.counter("sn_feed_bus_lagged_total", &[]),
            follower_hits: m.counter("sn_feed_follower_cache_total", &[("outcome", "hit")]),
            follower_misses: m.counter("sn_feed_follower_cache_total", &[("outcome", "miss")]),
            follower_big: m.counter("sn_feed_follower_cache_total", &[("outcome", "big")]),
            timelines_cached: m.gauge("sn_feed_timelines_cached", &[]),
        }
    }
}

#[doc(hidden)]
pub struct Engine {
    pub(crate) source: Arc<dyn Source>,
    pub(crate) cfg: Cfg,
    pub(crate) timelines: Store<u32>,
    pub(crate) lists: Store<i64>,
    ring: Mutex<Ring>,
    /// Follower bitmaps of authors at or under the threshold, patched in place by `Followed`
    /// and `Unfollowed`. Only the listener task loads, patches and clears them, so events are
    /// applied in bus order to the state the last load saw.
    followers: moka::sync::Cache<i64, Arc<RoaringBitmap>>,
    /// Moves on every clear, so a build that began before one is not cached.
    epoch: AtomicU64,
    /// Every author found over the threshold, by a build or a publish, since the last clear, and
    /// a version that moves when one joins. It is the one classification both paths use: an
    /// author in it is never fanned out, and every timeline of a follower merges its list, so
    /// one that crosses upward, or hovers, loses no post. It only grows until a clear.
    big: Mutex<(HashSet<i64>, u64)>,
    pub(crate) m: EngineMetrics,
}

impl Engine {
    pub(crate) fn new(
        source: Arc<dyn Source>,
        cfg: Cfg,
        timeline_cache_bytes: u64,
        timeline_idle: Duration,
        m: EngineMetrics,
    ) -> Engine {
        let capacity = cfg.capacity;
        let timelines = moka::sync::Cache::builder()
            .max_capacity(timeline_cache_bytes)
            .weigher(move |_: &u32, t: &Arc<Mutex<Timeline>>| {
                let big = lock(t).big_authors.len();
                u32::try_from(TIMELINE_OVERHEAD + capacity * ENTRY_BYTES + big * 8)
                    .unwrap_or(u32::MAX)
            })
            .time_to_idle(timeline_idle);
        let lists = moka::sync::Cache::builder().max_capacity(AUTHOR_LISTS);
        let followers = moka::sync::Cache::builder()
            .max_capacity(FOLLOWERS_CACHE_BYTES)
            .weigher(|_: &i64, b: &Arc<RoaringBitmap>| {
                u32::try_from(b.serialized_size() + 1024).unwrap_or(u32::MAX)
            })
            .expire_after(LoadedFor(FOLLOWERS_TTL))
            .build();
        Engine {
            source,
            cfg,
            timelines: Store::new(timelines),
            lists: Store::new(lists),
            ring: Mutex::new(Ring::default()),
            followers,
            epoch: AtomicU64::new(0),
            big: Mutex::new((HashSet::new(), 0)),
            m,
        }
    }

    fn ring_since(&self, from_ms: i64) -> Vec<Entry> {
        lock(&self.ring).since(from_ms)
    }

    /// The viewer's timeline, built on first need (DESIGN 4.7.1 "Building a timeline").
    pub async fn timeline(
        &self,
        viewer: Id,
        dense: u32,
    ) -> Result<Arc<Mutex<Timeline>>, sqlx::Error> {
        let t = self
            .timelines
            .get_or_build(dense, &self.epoch, || self.build_timeline(viewer))
            .await?;
        self.m
            .timelines_cached
            .set(i64::try_from(self.timelines.cache.entry_count()).unwrap_or(i64::MAX));
        Ok(t)
    }

    async fn build_timeline(&self, viewer: Id) -> Result<Timeline, sqlx::Error> {
        self.m.builds_timeline.inc();
        let t0 = now_ms();
        let seen = lock(&self.big).1;
        let followees = self.source.followee_ids(viewer).await?;
        let counts = self.source.follower_counts(&followees).await?;
        let (big, big_seen) = {
            let mut known = lock(&self.big);
            let before = known.1;
            for (a, n) in &counts {
                if *n > self.cfg.threshold && known.0.insert(a.as_i64()) {
                    known.1 += 1;
                }
            }
            let big: HashSet<i64> = followees
                .iter()
                .map(|f| f.as_i64())
                .filter(|f| known.0.contains(f))
                .collect();
            // Only this build's own joins moved the version since it began: nothing else to
            // take in.
            (big, if before == seen { known.1 } else { seen })
        };
        let ordinary: HashSet<i64> = followees
            .iter()
            .map(|f| f.as_i64())
            .filter(|f| !big.contains(f))
            .collect();
        let want = i64::try_from(self.cfg.capacity).unwrap_or(i64::MAX);
        let posts = self.source.followee_posts(viewer, None, want).await?;
        let mut tl = Timeline::new(self.cfg.capacity);
        if i64::try_from(posts.len()).unwrap_or(i64::MAX) >= want {
            // A full answer may have left older posts out: below its oldest the timeline
            // cannot say what exists.
            tl.floor = posts
                .iter()
                .map(|p| p.feed_id.as_i64())
                .min()
                .unwrap_or(i64::MIN);
        }
        for p in &posts {
            if ordinary.contains(&p.author_id.as_i64())
                && !p.restricted
                && p.kind != PostKind::Story
            {
                tl.insert(entry_of(p));
            }
        }
        for e in self.ring_since(t0 - RING_LOOKBACK_MS) {
            if ordinary.contains(&e.author_id) {
                tl.insert(e);
            }
        }
        let mut big: Vec<i64> = big.into_iter().collect();
        big.sort_unstable();
        tl.big_authors = big;
        tl.big_seen = big_seen;
        Ok(tl)
    }

    /// A big author's newest posts, built lazily under the author's single flight.
    pub async fn author_list(&self, author: i64) -> Result<Arc<Mutex<Timeline>>, sqlx::Error> {
        self.lists
            .get_or_build(author, &self.epoch, || async move {
                self.m.builds_list.inc();
                let t0 = now_ms();
                let want = i64::try_from(self.cfg.capacity).unwrap_or(i64::MAX);
                let posts = self
                    .source
                    .author_posts(Id::from_i64(author), None, want)
                    .await?;
                let mut tl = Timeline::new(self.cfg.capacity);
                if i64::try_from(posts.len()).unwrap_or(i64::MAX) >= want {
                    tl.floor = posts
                        .iter()
                        .map(|p| p.feed_id.as_i64())
                        .min()
                        .unwrap_or(i64::MIN);
                }
                for p in posts.iter().filter(|p| !p.restricted) {
                    tl.insert(entry_of(p));
                }
                for e in self.ring_since(t0 - RING_LOOKBACK_MS) {
                    if e.author_id == author {
                        tl.insert(e);
                    }
                }
                Ok(tl)
            })
            .await
    }

    /// The lists a home read merges: the timeline, then each followed big author's list, and
    /// the feed id at and above which the merge is complete.
    pub async fn home_lists(
        &self,
        viewer: Id,
        dense: u32,
    ) -> Result<(Vec<Vec<Entry>>, i64), sqlx::Error> {
        let tl = self.timeline(viewer, dense).await?;
        let version = lock(&self.big).1;
        if lock(&tl).big_seen != version {
            self.take_in_big(viewer, &tl, version).await?;
        }
        let (entries, big, mut floor) = {
            let t = lock(&tl);
            (t.entries(), t.big_authors.clone(), t.floor)
        };
        let mut lists = Vec::with_capacity(1 + big.len());
        lists.push(entries);
        for a in big {
            let l = self.author_list(a).await?;
            let l = lock(&l);
            floor = floor.max(l.floor);
            lists.push(l.entries());
        }
        Ok((lists, floor))
    }

    /// Adds to a timeline the followed authors that joined the big set since it last looked,
    /// whose posts no longer reach it by fan-out. One read of the viewer's followees.
    async fn take_in_big(
        &self,
        viewer: Id,
        tl: &Mutex<Timeline>,
        version: u64,
    ) -> Result<(), sqlx::Error> {
        let followees = self.source.followee_ids(viewer).await?;
        let joined: Vec<i64> = {
            let known = lock(&self.big);
            followees
                .iter()
                .map(|f| f.as_i64())
                .filter(|f| known.0.contains(f))
                .collect()
        };
        let mut t = lock(tl);
        t.big_authors.extend(joined);
        t.big_authors.sort_unstable();
        t.big_authors.dedup();
        t.big_seen = t.big_seen.max(version);
        Ok(())
    }

    /// Whether the author is big: in the big set, or over the threshold by its follower count,
    /// in which case it joins the set.
    fn classify(&self, author: i64, count: Option<u64>) -> bool {
        let mut known = lock(&self.big);
        if known.0.contains(&author) {
            return true;
        }
        if count.is_some_and(|n| n > self.cfg.threshold) {
            known.0.insert(author);
            known.1 += 1;
            return true;
        }
        false
    }

    /// The author's followers when it is not big, None for a big author. The follower count
    /// decides, as in a build; the bitmap is only who to deliver to.
    async fn followers_of(&self, author: i64) -> Result<Option<Arc<RoaringBitmap>>, sqlx::Error> {
        if self.classify(author, None) {
            self.m.follower_big.inc();
            return Ok(None);
        }
        let id = Id::from_i64(author);
        let counts = self.source.follower_counts(&[id]).await?;
        if self.classify(author, counts.get(&id).copied()) {
            self.followers.invalidate(&author);
            self.m.follower_big.inc();
            return Ok(None);
        }
        if let Some(b) = self.followers.get(&author) {
            self.m.follower_hits.inc();
            return Ok(Some(b));
        }
        self.m.follower_misses.inc();
        let b = self.source.followers_dense(id).await?;
        self.followers.insert(author, b.clone());
        Ok(Some(b))
    }

    fn patch_followers(&self, author: i64, dense: u32, add: bool) {
        if let Some(b) = self.followers.get(&author) {
            let mut b = (*b).clone();
            if add {
                b.insert(dense);
            } else {
                b.remove(dense);
            }
            self.followers.insert(author, Arc::new(b));
        }
    }

    /// One bus event (DESIGN 4.7.1 "Events").
    pub async fn apply(&self, ev: SocialEvent) {
        match ev {
            SocialEvent::PostPublished {
                post_id,
                feed_id,
                author_id,
                kind,
                restricted,
                ..
            } => {
                if restricted || kind == PostKind::Story {
                    return;
                }
                let e = Entry {
                    feed_id: feed_id.as_i64(),
                    post_id: post_id.as_i64(),
                    author_id: author_id.as_i64(),
                };
                self.publish(e).await;
            }
            SocialEvent::PostGone { post_id, author_id } => {
                self.lists.remove_post(author_id.as_i64(), post_id.as_i64());
                self.timelines.remove_post_everywhere(post_id.as_i64());
            }
            SocialEvent::Followed {
                follower_dense,
                followee_id,
                ..
            } => {
                self.timelines.invalidate(follower_dense);
                self.patch_followers(followee_id.as_i64(), follower_dense, true);
            }
            SocialEvent::Unfollowed {
                follower_dense,
                followee_id,
                ..
            } => {
                self.timelines
                    .remove_author(follower_dense, followee_id.as_i64());
                self.patch_followers(followee_id.as_i64(), follower_dense, false);
            }
            // A mute or block of an author hides its posts through the hidden set read on every
            // page, and a not interested mark through the set read on every page too, so no
            // timeline needs rebuilding; only an unmute can bring posts back (`HiddenLifted`).
            SocialEvent::HiddenChanged { .. } => {}
            // An unmute: the posts the timeline was built without may show again.
            SocialEvent::HiddenLifted { user_dense, .. } => self.timelines.invalidate(user_dense),
            // The not interested set is read on every page: nothing here holds it.
            SocialEvent::Engaged { .. } => {}
        }
    }

    /// A published post of a home kind: into the ring, into the author's list when one is in
    /// memory, and into every follower timeline in memory when the author is not big.
    pub async fn publish(&self, e: Entry) {
        let now = now_ms();
        lock(&self.ring).push(Id::from_i64(e.feed_id).unix_ms(), e, now);
        self.lists.deliver_many(std::iter::once(e.author_id), e);
        let mut attempt = 1;
        loop {
            match self.followers_of(e.author_id).await {
                Ok(Some(followers)) => {
                    let n = self.timelines.deliver_many(followers.iter(), e);
                    self.m.fanout_inserts.add(n);
                    return;
                }
                Ok(None) => return,
                Err(err) if attempt < FANOUT_ATTEMPTS => {
                    tracing::debug!(error = %err, attempt, "fan-out read failed; trying again");
                    tokio::time::sleep(FANOUT_RETRY_PAUSE * u32::try_from(attempt).unwrap_or(1))
                        .await;
                    attempt += 1;
                }
                Err(err) => {
                    // Which timelines lack the post is unknown: drop them all, and any build in
                    // flight, so the next reads rebuild with it from PostgreSQL.
                    self.m.fanout_failures.inc();
                    tracing::warn!(error = %err, post_id = e.post_id, "fan-out failed; timelines dropped");
                    self.epoch.fetch_add(1, Ordering::AcqRel);
                    self.timelines.clear();
                    return;
                }
            }
        }
    }

    /// Applies the bus's events in order until it closes; a lag clears everything.
    pub async fn listen(&self, mut rx: tokio::sync::broadcast::Receiver<SocialEvent>) {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match rx.recv().await {
                Ok(ev) => self.apply(ev).await,
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "the feed listener lagged; feed state cleared");
                    self.clear();
                }
                Err(RecvError::Closed) => break,
            }
        }
    }

    /// A lagged bus: nothing in memory can be trusted, so everything is rebuilt on demand.
    pub fn clear(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.timelines.clear();
        self.lists.clear();
        self.followers.invalidate_all();
        {
            // Every timeline goes, so the set starts again from what builds and publishes see.
            let mut known = lock(&self.big);
            known.0.clear();
            known.1 += 1;
        }
        self.m.lagged.inc();
    }

    #[cfg(test)]
    pub(crate) fn followers_cached(&self, author: i64) -> bool {
        self.followers.get(&author).is_some()
    }
}
