//! The in-memory core against a fake source: fan-out, builds racing publishes, big author lists
//! and the lagged bus.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use roaring::{RoaringBitmap, RoaringTreemap};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, BoxFut, Id, PostKind, SocialEvent};
use sn_social::{Counts, PostMeta, PostView};

use crate::engine::{Cfg, Engine, EngineMetrics, now_ms};
use crate::source::Source;
use crate::timeline::Entry;

#[derive(Default)]
struct Calls {
    followee_ids: AtomicUsize,
    followee_posts: AtomicUsize,
    author_posts: AtomicUsize,
    followers_dense: AtomicUsize,
}

/// Users, follows and posts in memory. A held read announces itself on `entered` and waits for
/// `release`, so a test can act while a build is reading.
struct Fake {
    follows: Mutex<Vec<(i64, i64)>>,
    dense: Mutex<HashMap<i64, u32>>,
    posts: Mutex<Vec<PostMeta>>,
    hold: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
    calls: Calls,
    /// How many of the next follower count reads fail, as a pool timeout would.
    fail: AtomicUsize,
    /// Authors `visible_authors` refuses, as a block or a private unfollowed author would be.
    invisible: Mutex<HashSet<i64>>,
}

type Db<'a, T> = BoxFut<'a, Result<T, sqlx::Error>>;

impl Default for Fake {
    fn default() -> Fake {
        Fake {
            follows: Mutex::default(),
            dense: Mutex::default(),
            posts: Mutex::default(),
            hold: AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            calls: Calls::default(),
            fail: AtomicUsize::new(0),
            invisible: Mutex::default(),
        }
    }
}

impl Fake {
    fn user(&self, id: i64, dense: u32) {
        self.dense.lock().unwrap().insert(id, dense);
    }
    fn follow(&self, follower: i64, followee: i64) {
        self.follows.lock().unwrap().push((follower, followee));
    }
    fn unfollow(&self, follower: i64, followee: i64) {
        self.follows
            .lock()
            .unwrap()
            .retain(|f| *f != (follower, followee));
    }
    fn followees(&self, viewer: i64) -> Vec<i64> {
        let f = self.follows.lock().unwrap();
        f.iter()
            .filter(|(a, _)| *a == viewer)
            .map(|(_, b)| *b)
            .collect()
    }
    fn add_post(&self, p: PostMeta) {
        self.posts.lock().unwrap().push(p);
    }
    async fn maybe_hold(&self) {
        if self.hold.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.acquire().await.unwrap().forget();
        }
    }
    fn newest(
        &self,
        keep: impl Fn(&PostMeta) -> bool,
        before: Option<Id>,
        limit: i64,
    ) -> Vec<PostMeta> {
        let mut v: Vec<PostMeta> = self
            .posts
            .lock()
            .unwrap()
            .iter()
            .filter(|p| keep(p) && before.is_none_or(|b| p.feed_id < b))
            .copied()
            .collect();
        v.sort_by_key(|p| std::cmp::Reverse(p.feed_id));
        v.truncate(usize::try_from(limit).unwrap());
        v
    }
}

impl Source for Fake {
    fn followee_ids(&self, viewer: Id) -> Db<'_, Vec<Id>> {
        self.calls.followee_ids.fetch_add(1, Ordering::SeqCst);
        let v = self
            .followees(viewer.as_i64())
            .into_iter()
            .map(Id::from_i64)
            .collect();
        Box::pin(async move { Ok(v) })
    }
    fn follower_counts<'a>(&'a self, authors: &'a [Id]) -> Db<'a, HashMap<Id, u64>> {
        let failing = self
            .fail
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if failing {
            return Box::pin(async { Err(sqlx::Error::PoolTimedOut) });
        }
        let f = self.follows.lock().unwrap().clone();
        let out = authors
            .iter()
            .map(|a| {
                (
                    *a,
                    f.iter().filter(|(_, b)| *b == a.as_i64()).count() as u64,
                )
            })
            .collect();
        Box::pin(async move { Ok(out) })
    }
    fn followers_dense(&self, author: Id) -> Db<'_, Arc<RoaringBitmap>> {
        self.calls.followers_dense.fetch_add(1, Ordering::SeqCst);
        let f = self.follows.lock().unwrap().clone();
        let d = self.dense.lock().unwrap().clone();
        let b: RoaringBitmap = f
            .iter()
            .filter(|(_, b)| *b == author.as_i64())
            .filter_map(|(a, _)| d.get(a).copied())
            .collect();
        Box::pin(async move { Ok(Arc::new(b)) })
    }
    fn followee_posts(&self, viewer: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        self.calls.followee_posts.fetch_add(1, Ordering::SeqCst);
        // The snapshot is taken when the read begins, as a transaction's would be.
        let followees: HashSet<i64> = self.followees(viewer.as_i64()).into_iter().collect();
        let v = self.newest(|p| followees.contains(&p.author_id.as_i64()), before, limit);
        Box::pin(async move {
            self.maybe_hold().await;
            Ok(v)
        })
    }
    fn author_posts(&self, author: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        self.calls.author_posts.fetch_add(1, Ordering::SeqCst);
        let v = self.newest(|p| p.author_id == author, before, limit);
        Box::pin(async move {
            self.maybe_hold().await;
            Ok(v)
        })
    }
    fn hidden_set(&self, _: Id) -> Db<'_, Arc<RoaringTreemap>> {
        Box::pin(async { Ok(Arc::new(RoaringTreemap::new())) })
    }
    fn not_interested(&self, _: Id) -> Db<'_, Arc<RoaringTreemap>> {
        Box::pin(async { Ok(Arc::new(RoaringTreemap::new())) })
    }
    fn visible_authors<'a>(&'a self, _: Id, authors: &'a [Id]) -> Db<'a, HashSet<Id>> {
        let invisible = self.invisible.lock().unwrap().clone();
        Box::pin(async move {
            Ok(authors
                .iter()
                .copied()
                .filter(|a| !invisible.contains(&a.as_i64()))
                .collect())
        })
    }
    fn post_meta<'a>(&'a self, ids: &'a [Id]) -> Db<'a, Vec<PostMeta>> {
        let p = self.posts.lock().unwrap().clone();
        let v = ids
            .iter()
            .filter_map(|i| p.iter().find(|m| m.post_id == *i).copied())
            .collect();
        Box::pin(async move { Ok(v) })
    }
    fn load_counts<'a>(&'a self, _: &'a [Id]) -> Db<'a, HashMap<Id, Counts>> {
        Box::pin(async { Ok(HashMap::new()) })
    }
    fn recent_public_reels(&self, since: Id, limit: i64) -> Db<'_, Vec<PostMeta>> {
        let v = self.newest(
            |p| p.kind == PostKind::Reel && p.feed_id >= since,
            None,
            limit,
        );
        Box::pin(async move { Ok(v) })
    }
    /// Every id the fake knows, with no visibility rule of its own: what a page returns is
    /// what the feed's own checks let through.
    fn hydrate<'a>(
        &'a self,
        _: &'a CurrentUser,
        ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<PostView>, ApiError>> {
        let posts = self.posts.lock().unwrap().clone();
        let views = ids
            .iter()
            .filter_map(|i| posts.iter().find(|p| p.post_id == *i))
            .map(|p| PostView {
                id: p.post_id,
                author: sn_accounts::UserBrief {
                    id: p.author_id,
                    username: String::new(),
                    display_name: String::new(),
                    avatar: None,
                    is_private: false,
                },
                kind: if p.kind == PostKind::Reel {
                    "reel"
                } else {
                    "photo"
                }
                .into(),
                state: "published".into(),
                caption: String::new(),
                media: Vec::new(),
                created_at: String::new(),
                published_at: None,
                expires_at: None,
                counts: sn_social::PostCounts {
                    likes: 0,
                    comments: 0,
                },
                liked: false,
            })
            .collect();
        Box::pin(async move { Ok(views) })
    }
}

/// A feed id minted `ago_ms` before now; `n` keeps ids of one millisecond apart.
fn feed_id(ago_ms: i64, n: i64) -> Id {
    Id::from_i64(Id::min_at(now_ms() - ago_ms).as_i64() + n)
}

fn post(author: i64, feed: Id) -> PostMeta {
    PostMeta {
        post_id: Id::from_i64(feed.as_i64() + 7),
        feed_id: feed,
        author_id: Id::from_i64(author),
        kind: PostKind::Photo,
        restricted: false,
        is_video: false,
        caption_chars: 0,
    }
}

fn entry(p: &PostMeta) -> Entry {
    crate::engine::entry_of(p)
}

fn engine(fake: Arc<Fake>, threshold: u64) -> Arc<Engine> {
    Arc::new(Engine::new(
        fake,
        Cfg {
            capacity: 300,
            threshold,
        },
        64 * 1024 * 1024,
        Duration::from_secs(3600),
        EngineMetrics::new(&sn_core::Metrics::new()),
    ))
}

async fn post_ids(e: &Engine, viewer: i64, dense: u32) -> Vec<i64> {
    let (lists, _) = e.home_lists(Id::from_i64(viewer), dense).await.unwrap();
    crate::timeline::Merge::new(lists, None)
        .map(|x| x.post_id)
        .collect()
}

const VIEWER: i64 = 100;
const VIEWER_DENSE: u32 = 1;
const SMALL: i64 = 200;
const BIG: i64 = 300;

/// The viewer and two more users follow SMALL (3 followers) and BIG has 4 followers, with a
/// threshold of 3.
fn graph() -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    fake.user(VIEWER, VIEWER_DENSE);
    for (u, d) in [(101, 2), (102, 3), (103, 4)] {
        fake.user(u, d);
    }
    for u in [VIEWER, 101, 102] {
        fake.follow(u, SMALL);
    }
    for u in [VIEWER, 101, 102, 103] {
        fake.follow(u, BIG);
    }
    fake
}

#[tokio::test]
async fn fanout_threshold() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    assert!(post_ids(&e, VIEWER, VIEWER_DENSE).await.is_empty());
    let small = post(SMALL, feed_id(0, 1));
    fake.add_post(small);
    e.publish(entry(&small)).await;
    let tl = e.timelines.get(&VIEWER_DENSE).unwrap();
    assert_eq!(
        tl.lock().unwrap().entries(),
        vec![entry(&small)],
        "an author at the threshold is fanned out"
    );
    let big = post(BIG, feed_id(0, 2));
    fake.add_post(big);
    e.publish(entry(&big)).await;
    let t = tl.lock().unwrap().clone();
    assert_eq!(
        t.entries(),
        vec![entry(&small)],
        "a big author is not fanned out"
    );
    assert_eq!(t.big_authors, vec![BIG]);
    assert_eq!(
        post_ids(&e, VIEWER, VIEWER_DENSE).await,
        vec![big.post_id.as_i64(), small.post_id.as_i64()],
        "the big author's post comes from its list at read time"
    );
    let later = post(SMALL, feed_id(0, 3));
    fake.add_post(later);
    e.publish(entry(&later)).await;
    assert_eq!(
        fake.calls.followers_dense.load(Ordering::SeqCst),
        1,
        "the big author's followers are never loaded and the small author's once"
    );
    assert!(e.followers_cached(SMALL));
    assert!(!e.followers_cached(BIG));
}

#[tokio::test]
async fn build_does_not_lose_concurrent_publish() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    // Published before the build: in the build's snapshot, its event delivered late, after
    // the timeline is cached.
    let before = post(SMALL, feed_id(60_000, 1));
    fake.add_post(before);
    fake.hold.store(true, Ordering::SeqCst);
    let building = {
        let e = e.clone();
        tokio::spawn(async move { post_ids(&e, VIEWER, VIEWER_DENSE).await })
    };
    fake.entered.notified().await;
    // Committed after the build's snapshot, its event delivered while the build reads. Its
    // feed id is older than the build's ring window, so only the build slot can keep it.
    let during = post(SMALL, feed_id(30_000, 2));
    fake.add_post(during);
    e.publish(entry(&during)).await;
    fake.hold.store(false, Ordering::SeqCst);
    fake.release.add_permits(1);
    let first = building.await.unwrap();
    assert_eq!(
        first,
        vec![during.post_id.as_i64(), before.post_id.as_i64()],
        "the publish during the build is in the built timeline"
    );
    e.publish(entry(&before)).await;
    let after = post(SMALL, feed_id(0, 3));
    fake.add_post(after);
    e.publish(entry(&after)).await;
    assert_eq!(
        post_ids(&e, VIEWER, VIEWER_DENSE).await,
        vec![
            after.post_id.as_i64(),
            during.post_id.as_i64(),
            before.post_id.as_i64()
        ]
    );
    assert_eq!(
        fake.calls.followee_ids.load(Ordering::SeqCst),
        1,
        "one build"
    );
}

#[tokio::test]
async fn concurrent_reads_wait_for_one_build() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    fake.hold.store(true, Ordering::SeqCst);
    let readers: Vec<_> = (0..8)
        .map(|_| {
            let e = e.clone();
            tokio::spawn(async move { post_ids(&e, VIEWER, VIEWER_DENSE).await })
        })
        .collect();
    fake.entered.notified().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    fake.hold.store(false, Ordering::SeqCst);
    fake.release.add_permits(8);
    for r in readers {
        r.await.unwrap();
    }
    assert_eq!(fake.calls.followee_posts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn big_author_list_lazy_rebuild() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    let old = post(BIG, feed_id(120_000, 1));
    fake.add_post(old);
    assert_eq!(
        fake.calls.author_posts.load(Ordering::SeqCst),
        0,
        "nothing built ahead"
    );
    fake.hold.store(true, Ordering::SeqCst);
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let e = e.clone();
            tokio::spawn(async move { e.author_list(BIG).await.unwrap().lock().unwrap().entries() })
        })
        .collect();
    fake.entered.notified().await;
    // A publish while the list builds reaches it.
    let during = post(BIG, feed_id(30_000, 2));
    fake.add_post(during);
    e.publish(entry(&during)).await;
    fake.hold.store(false, Ordering::SeqCst);
    fake.release.add_permits(4);
    for r in readers {
        assert_eq!(r.await.unwrap(), vec![entry(&during), entry(&old)]);
    }
    assert_eq!(
        fake.calls.author_posts.load(Ordering::SeqCst),
        1,
        "concurrent first needs share one build"
    );
    let next = post(BIG, feed_id(0, 3));
    fake.add_post(next);
    e.publish(entry(&next)).await;
    assert_eq!(
        e.author_list(BIG).await.unwrap().lock().unwrap().entries(),
        vec![entry(&next), entry(&during), entry(&old)],
        "a cached list takes new posts in place"
    );
    assert_eq!(fake.calls.author_posts.load(Ordering::SeqCst), 1);
    e.clear();
    assert_eq!(e.author_list(BIG).await.unwrap().lock().unwrap().len(), 3);
    assert_eq!(
        fake.calls.author_posts.load(Ordering::SeqCst),
        2,
        "after a clear the list is rebuilt on its next need"
    );
}

#[tokio::test]
async fn lagged_bus_clears_state() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    e.publish(entry(&p)).await;
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    e.author_list(BIG).await.unwrap();
    assert!(e.timelines.get(&VIEWER_DENSE).is_some());
    assert!(e.followers_cached(SMALL));
    let (tx, rx) = tokio::sync::broadcast::channel(2);
    // Three events into a channel of two before the listener reads: it starts lagged.
    for _ in 0..3 {
        tx.send(SocialEvent::HiddenChanged {
            user_id: Id::from_i64(VIEWER),
        })
        .unwrap();
    }
    drop(tx);
    e.listen(rx).await;
    assert!(
        e.timelines.get(&VIEWER_DENSE).is_none(),
        "timelines cleared"
    );
    assert!(e.lists.get(&BIG).is_none(), "author lists cleared");
    assert!(!e.followers_cached(SMALL), "follower bitmaps cleared");
    assert_eq!(
        post_ids(&e, VIEWER, VIEWER_DENSE).await,
        vec![p.post_id.as_i64()],
        "the next read rebuilds"
    );
    assert_eq!(fake.calls.followee_ids.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_lag_during_a_build_leaves_it_uncached() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    fake.hold.store(true, Ordering::SeqCst);
    let building = {
        let e = e.clone();
        tokio::spawn(async move { post_ids(&e, VIEWER, VIEWER_DENSE).await })
    };
    fake.entered.notified().await;
    e.clear();
    fake.hold.store(false, Ordering::SeqCst);
    fake.release.add_permits(1);
    building.await.unwrap();
    assert!(e.timelines.get(&VIEWER_DENSE).is_none());
}

#[tokio::test]
async fn follows_patch_the_follower_bitmap_and_drop_the_timeline() {
    let fake = graph();
    let e = engine(fake.clone(), 4);
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    e.publish(entry(&p)).await;
    // User 103 follows SMALL: its bitmap takes dense 4 in place.
    fake.follow(103, SMALL);
    e.apply(SocialEvent::Followed {
        follower_id: Id::from_i64(103),
        follower_dense: 4,
        followee_id: Id::from_i64(SMALL),
        followee_dense: 9,
    })
    .await;
    post_ids(&e, 103, 4).await;
    let q = post(SMALL, feed_id(0, 2));
    fake.add_post(q);
    e.publish(entry(&q)).await;
    assert_eq!(
        e.timelines
            .get(&4)
            .unwrap()
            .lock()
            .unwrap()
            .entries()
            .first(),
        Some(&entry(&q)),
        "the new follower's timeline takes the next post"
    );
    assert_eq!(
        fake.calls.followers_dense.load(Ordering::SeqCst),
        1,
        "patched, not reloaded"
    );
    e.apply(SocialEvent::Unfollowed {
        follower_id: Id::from_i64(VIEWER),
        follower_dense: VIEWER_DENSE,
        followee_id: Id::from_i64(SMALL),
        followee_dense: 9,
    })
    .await;
    assert!(
        e.timelines
            .get(&VIEWER_DENSE)
            .unwrap()
            .lock()
            .unwrap()
            .is_empty(),
        "an unfollow removes the followee's entries"
    );
    e.apply(SocialEvent::Followed {
        follower_id: Id::from_i64(VIEWER),
        follower_dense: VIEWER_DENSE,
        followee_id: Id::from_i64(SMALL),
        followee_dense: 9,
    })
    .await;
    assert!(
        e.timelines.get(&VIEWER_DENSE).is_none(),
        "a follow drops the timeline"
    );
}

/// The fan-out writes through the store's index, so a timeline only the fan-out touches still
/// idles out of the cache, and leaves the index with it.
#[tokio::test]
async fn fanout_does_not_keep_an_idle_timeline() {
    use crate::engine::Store;
    use crate::timeline::Timeline;
    let store: Store<u32> = Store::new(
        moka::sync::Cache::builder()
            .max_capacity(100)
            .time_to_idle(Duration::from_millis(150)),
    );
    let epoch = std::sync::atomic::AtomicU64::new(0);
    store
        .get_or_build(1, &epoch, || async { Ok(Timeline::new(10)) })
        .await
        .unwrap();
    let e = |n: i64| Entry {
        feed_id: n,
        post_id: n,
        author_id: 9,
    };
    assert_eq!(store.deliver_many([1u32].into_iter(), e(1)), 1);
    for n in 2..10 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        store.deliver_many([1u32].into_iter(), e(n));
    }
    assert_eq!(store.entry_count(), 0, "the timeline idled out");
    assert_eq!(
        store.deliver_many([1u32].into_iter(), e(20)),
        0,
        "and left the index"
    );
}

fn followed(follower: i64, dense: u32, followee: i64) -> SocialEvent {
    SocialEvent::Followed {
        follower_id: Id::from_i64(follower),
        follower_dense: dense,
        followee_id: Id::from_i64(followee),
        followee_dense: 9,
    }
}

fn unfollowed(follower: i64, dense: u32, followee: i64) -> SocialEvent {
    SocialEvent::Unfollowed {
        follower_id: Id::from_i64(follower),
        follower_dense: dense,
        followee_id: Id::from_i64(followee),
        followee_dense: 9,
    }
}

/// An author who passes the threshold while a follower's timeline lives, and then hovers around
/// it, keeps every post in that timeline, each once.
#[tokio::test]
async fn an_author_crossing_the_threshold_stays_in_live_timelines() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    let mut want = Vec::new();
    let mut publish = |n: i64| {
        let p = post(SMALL, feed_id(0, n));
        fake.add_post(p);
        want.insert(0, p.post_id.as_i64());
        p
    };
    let p = publish(1);
    e.publish(entry(&p)).await;
    // A fourth follower: SMALL is over the threshold of 3.
    fake.follow(103, SMALL);
    e.apply(followed(103, 4, SMALL)).await;
    let q = publish(2);
    e.publish(entry(&q)).await;
    // Back under, then over again.
    fake.unfollow(103, SMALL);
    e.apply(unfollowed(103, 4, SMALL)).await;
    let r = publish(3);
    e.publish(entry(&r)).await;
    fake.follow(103, SMALL);
    e.apply(followed(103, 4, SMALL)).await;
    let s = publish(4);
    e.publish(entry(&s)).await;
    assert_eq!(post_ids(&e, VIEWER, VIEWER_DENSE).await, want);
}

/// A follower read that fails once is tried again, and the post reaches the timeline.
#[tokio::test]
async fn a_failed_fanout_read_is_retried() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    fake.fail.store(1, Ordering::SeqCst);
    e.publish(entry(&p)).await;
    assert_eq!(
        e.timelines
            .get(&VIEWER_DENSE)
            .expect("the timeline stays")
            .lock()
            .unwrap()
            .entries(),
        vec![entry(&p)]
    );
}

/// A fan-out that still fails after its retries drops the timelines it could not reach, so the
/// next read rebuilds with the post.
#[tokio::test]
async fn a_fanout_that_keeps_failing_drops_the_timelines() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    fake.fail.store(usize::MAX, Ordering::SeqCst);
    e.publish(entry(&p)).await;
    fake.fail.store(0, Ordering::SeqCst);
    assert!(
        e.timelines.get(&VIEWER_DENSE).is_none(),
        "the timeline is dropped"
    );
    assert_eq!(
        post_ids(&e, VIEWER, VIEWER_DENSE).await,
        vec![p.post_id.as_i64()]
    );
}

/// A store that serves every post and holds no stored defaults.
struct OpenStore;

impl crate::FeedStore for OpenStore {
    fn mode_defaults(&self, _: Id) -> Db<'_, Option<(sn_core::FeedMode, sn_core::FeedMode)>> {
        Box::pin(async { Ok(None) })
    }
    fn story_authors<'a>(&'a self, _: &'a [Id]) -> Db<'a, Vec<(Id, Id, i64)>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn servable<'a>(&'a self, ids: &'a [Id], _: Option<Id>) -> Db<'a, HashSet<Id>> {
        Box::pin(async move { Ok(ids.iter().copied().collect()) })
    }
}

/// A feed over the fake; its pool is never connected, so a page must not touch the database.
fn feed(fake: Arc<Fake>) -> crate::Feed {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let cfg = sn_core::Config::for_tests();
    let metrics = sn_core::Metrics::new();
    let accounts = sn_accounts::Accounts::new(
        pool.clone(),
        Arc::new(sn_core::IdGen::new(1).unwrap()),
        &cfg.auth,
        sn_core::RateLimiter::new(&[]),
        "",
        metrics.clone(),
    )
    .unwrap();
    let events = sn_events::EventLog::new(pool, &cfg.feed, metrics.clone());
    let f = crate::Feed::with_source(fake, events, accounts, &cfg.feed, metrics);
    f.set_store(Arc::new(OpenStore));
    f
}

fn viewer() -> CurrentUser {
    CurrentUser {
        user_id: Id::from_i64(VIEWER),
        dense_id: VIEWER_DENSE,
        session_id: Id::from_i64(1),
        session_created_at: time::OffsetDateTime::now_utc(),
        role: sn_core::Role::User,
        is_minor: false,
        state: sn_accounts::UserState::Active,
    }
}

/// Authors the graph says the viewer may no longer see (a block, a private author unfollowed)
/// are dropped by the feed itself, on chronological home, popular reels and their cursors, even
/// where hydration would let them through.
#[tokio::test]
async fn pages_keep_only_authors_the_viewer_may_see() {
    let fake = graph();
    let mut kept = Vec::new();
    for n in 0..4 {
        let small = post(SMALL, feed_id(0, 3 * n));
        let reel = PostMeta {
            kind: PostKind::Reel,
            ..post(SMALL, feed_id(0, 3 * n + 1))
        };
        let big = PostMeta {
            kind: PostKind::Reel,
            ..post(BIG, feed_id(0, 3 * n + 2))
        };
        fake.add_post(small);
        fake.add_post(big);
        fake.add_post(reel);
        kept.push((small.post_id.as_i64(), reel.post_id.as_i64()));
    }
    fake.invisible.lock().unwrap().insert(BIG);
    let f = feed(fake.clone());
    let v = viewer();
    let home = f
        .home(&v, sn_core::FeedMode::Chronological, None, 2)
        .await
        .unwrap();
    let mut got: Vec<i64> = home.items.iter().map(|p| p.id.as_i64()).collect();
    let mut cursor = home.next_cursor;
    while let Some(c) = cursor {
        let page = f
            .home(&v, sn_core::FeedMode::Chronological, Some(&c), 2)
            .await
            .unwrap();
        got.extend(page.items.iter().map(|p| p.id.as_i64()));
        cursor = page.next_cursor;
    }
    let small: Vec<i64> = kept.iter().rev().map(|k| k.0).collect();
    let reels: Vec<i64> = kept.iter().rev().map(|k| k.1).collect();
    let mut want: Vec<i64> = small.iter().chain(&reels).copied().collect();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want, "home");
    let mut got = Vec::new();
    let mut cursor = None;
    loop {
        let page = f
            .reels(&v, sn_core::FeedMode::Popular, cursor.as_deref(), 2)
            .await
            .unwrap();
        got.extend(page.items.iter().map(|p| p.id.as_i64()));
        assert!(page.items.len() == 2 || page.next_cursor.is_none());
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    got.sort_unstable();
    let mut reels = reels;
    reels.sort_unstable();
    assert_eq!(got, reels, "reels");
}

/// `HiddenChanged` keeps every timeline: what it hides is filtered when a page is served.
#[tokio::test]
async fn hidden_changed_keeps_the_timelines() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    e.publish(entry(&p)).await;
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    e.apply(SocialEvent::HiddenChanged {
        user_id: Id::from_i64(VIEWER),
    })
    .await;
    assert!(e.timelines.get(&VIEWER_DENSE).is_some());
}

/// `HiddenLifted` drops the user's timeline, by the dense id it carries, and no other.
#[tokio::test]
async fn hidden_lifted_drops_the_users_timeline() {
    let fake = graph();
    let e = engine(fake.clone(), 3);
    let p = post(SMALL, feed_id(0, 1));
    fake.add_post(p);
    e.publish(entry(&p)).await;
    post_ids(&e, VIEWER, VIEWER_DENSE).await;
    post_ids(&e, 101, 2).await;
    e.apply(SocialEvent::HiddenLifted {
        user_id: Id::from_i64(VIEWER),
        user_dense: VIEWER_DENSE,
    })
    .await;
    assert!(e.timelines.get(&VIEWER_DENSE).is_none());
    assert!(e.timelines.get(&2).is_some());
}
