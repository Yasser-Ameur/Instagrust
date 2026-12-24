//! Stage 2 ranking behind the feeds (DESIGN 4.7.3, 4.8.5) against PostgreSQL: the model orders
//! what the plain feed would show, and everything the plain feed refuses is refused after it.
//!
//! The scorer here reads one feature of `FEATURES_V1` (likes, feature 1), so a test says which
//! post must win by giving it likes. The posts of these tests have nothing in common with data
//! from users.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sn_core::{FeedMode, Id, PostKind};
use sn_feed::Stage2;
use sn_rank::{
    Event, EventScorers, ExactIndex, RankError, Ranker, Retriever, Scorer, ValueModel, VectorSet,
};
use support::*;

macro_rules! db_app {
    ($cfg:expr, $rules:expr) => {{
        let Some(db) = sn_db::testing::test_db(concat!(module_path!(), ":", line!())).await else {
            return;
        };
        app(db, &$cfg, &$rules).await
    }};
}

macro_rules! db_counting {
    ($cfg:expr, $rules:expr) => {{
        let Some(db) = sn_db::testing::test_db(concat!(module_path!(), ":", line!())).await else {
            return;
        };
        app_counting(db, &$cfg, &$rules).await
    }};
}

/// Reads feature `idx` of a row as the probability of the event it stands for.
struct ByFeature {
    idx: usize,
    width: usize,
    calls: Arc<AtomicUsize>,
}

impl Scorer for ByFeature {
    fn n_features(&self) -> usize {
        self.width
    }
    fn predict(&self, row: &[f32]) -> f64 {
        self.calls.fetch_add(1, Ordering::SeqCst);
        f64::from(row.get(self.idx).copied().unwrap_or(0.0))
    }
}

/// Only completion is weighted, so the score of a post is its feature `idx`.
fn ranker(idx: usize, width: usize, calls: &Arc<AtomicUsize>) -> Ranker {
    let value = ValueModel::new(&[
        (Event::Completion, 1.0),
        (Event::Rewatch, 0.0),
        (Event::Share, 0.0),
        (Event::Comment, 0.0),
        (Event::FastSkip, 0.0),
        (Event::NotInterested, 0.0),
    ])
    .unwrap();
    let scorers = EventScorers::new().with(
        Event::Completion,
        Box::new(ByFeature {
            idx,
            width,
            calls: calls.clone(),
        }),
    );
    Ranker::new(value, scorers).unwrap()
}

const LIKES: usize = 1;

fn stage2(budget_ms: u64, retriever: Option<Retriever>, calls: &Arc<AtomicUsize>) -> Stage2 {
    Stage2::new(
        ranker(LIKES, 13, calls),
        retriever,
        Duration::from_millis(budget_ms),
        "ranked-test",
    )
}

fn calls() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

async fn likes(app: &App, post: &Post, n: i64) {
    exec(
        app,
        &format!(
            "INSERT INTO post_counters (post_id, like_count) VALUES ({}, {n}) \
             ON CONFLICT (post_id) DO UPDATE SET like_count = {n}",
            post.id
        ),
    )
    .await;
}

fn hours(h: u64) -> PostOpts {
    PostOpts {
        ago: Duration::from_secs(3600 * h),
        ..PostOpts::default()
    }
}

fn reel(h: u64) -> PostOpts {
    PostOpts {
        kind: PostKind::Reel,
        ..hours(h)
    }
}

fn result(app: &App, what: &str) -> u64 {
    metric(app, &format!("sn_rank_requests_total{{result=\"{what}\"}}"))
}

async fn home(
    app: &App,
    viewer: &User,
    mode: FeedMode,
    cursor: Option<&str>,
    limit: u32,
) -> sn_feed::FeedPage {
    app.feed
        .home(&viewer.current(), mode, cursor, limit)
        .await
        .unwrap()
}

async fn reels(
    app: &App,
    viewer: &User,
    mode: FeedMode,
    cursor: Option<&str>,
    limit: u32,
) -> sn_feed::FeedPage {
    app.feed
        .reels(&viewer.current(), mode, cursor, limit)
        .await
        .unwrap()
}

/// Every post of `viewer`'s ranked home, page by page from the first request.
async fn ranked_pages(app: &App, viewer: &User, limit: u32) -> Vec<i64> {
    all_pages(app, viewer, FeedMode::Ranked, limit).await
}

async fn impression_count(app: &App) -> i64 {
    app.events.flush_now().await;
    sqlx::query_scalar("SELECT count(*) FROM feed_impressions")
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// The ranked home follows the model: a post of 40 hours with 30 likes beats a post of an hour
/// with 5, which the stage 1 formula would put first. The impressions carry the model version,
/// the model's score and the features of the position served.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ranked_home_follows_the_model_and_logs_it() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let (a, b, c) = (
        seed(&app, "alice").await,
        seed(&app, "bobby").await,
        seed(&app, "carol").await,
    );
    for u in [&a, &b, &c] {
        follow_row(&app, &viewer, u).await;
    }
    recount(&app).await;
    let old = post_with(&app, &a, hours(40)).await;
    let fresh = post_with(&app, &b, hours(1)).await;
    let mid = post_with(&app, &c, hours(2)).await;
    likes(&app, &old, 30).await;
    likes(&app, &fresh, 5).await;
    likes(&app, &mid, 12).await;
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked);
    assert_eq!(
        ids(&page),
        vec![old.id, mid.id, fresh.id],
        "by likes, not by age"
    );
    app.events.flush_now().await;
    let rows: Vec<(i16, String, Option<f32>, Vec<f32>)> = sqlx::query_as(
        "SELECT position, model_version, score, features FROM feed_impressions ORDER BY position",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.1 == "ranked-test"), "{rows:?}");
    assert_eq!(rows[0].2, Some(30.0), "the model's score is logged");
    assert_eq!(rows[0].3[1], 30.0, "the likes feature");
    assert_eq!(
        rows[2].3[12], 2.0,
        "the position served, not the 0 it was scored at"
    );
    assert_eq!(result(&app, "ranked"), 1);
}

/// Ranking never widens who may see what. Every source the plain feed refuses is refused after
/// the model has put its posts on top: a blocked author, a muted one, a private author the
/// viewer does not follow or has only asked to follow, an author who blocked the viewer, accounts
/// pending deletion, suspended or restricted, a removed post, a restricted one and one marked not
/// interested.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_the_plain_feed_refuses_comes_back_through_ranking() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let good = seed(&app, "good").await;
    let blocked = seed(&app, "blocked").await;
    let muted = seed(&app, "muted").await;
    let pending = seed(&app, "pending").await;
    let private = seed(&app, "private").await;
    let private = {
        exec(
            &app,
            &format!(
                "UPDATE users SET is_private = true WHERE id = {}",
                private.id
            ),
        )
        .await;
        private
    };
    let blocker = seed(&app, "blocker").await;
    let suspended = seed(&app, "suspended").await;
    let limited = seed(&app, "limited").await;
    let asked = seed(&app, "asked").await;
    exec(
        &app,
        &format!("UPDATE users SET is_private = true WHERE id = {}", asked.id),
    )
    .await;
    for u in [
        &good, &blocked, &muted, &pending, &blocker, &suspended, &limited,
    ] {
        follow_row(&app, &viewer, u).await;
    }
    recount(&app).await;
    let mut barred = HashSet::new();
    let mut kept = HashSet::new();
    for kind in [PostKind::Photo, PostKind::Reel] {
        let o = |h| PostOpts { kind, ..hours(h) };
        kept.insert(post_with(&app, &good, o(3)).await.id);
        for who in [
            &blocked, &muted, &pending, &private, &blocker, &suspended, &limited, &asked,
        ] {
            let p = post_with(&app, who, o(2)).await;
            likes(&app, &p, 900).await;
            barred.insert(p.id);
        }
        let removed = post_with(&app, &good, o(1)).await;
        likes(&app, &removed, 950).await;
        exec(
            &app,
            &format!("UPDATE posts SET state = 2 WHERE id = {}", removed.id),
        )
        .await;
        barred.insert(removed.id);
        let restricted = post_with(
            &app,
            &good,
            PostOpts {
                restricted: true,
                ..o(1)
            },
        )
        .await;
        likes(&app, &restricted, 960).await;
        barred.insert(restricted.id);
        let unwanted = post_with(&app, &good, o(1)).await;
        likes(&app, &unwanted, 970).await;
        exec(
            &app,
            &format!(
                "INSERT INTO not_interested (user_id, post_id) VALUES ({}, {})",
                viewer.id, unwanted.id
            ),
        )
        .await;
        barred.insert(unwanted.id);
    }
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({v}, {b}), ({k}, {v}); \
             INSERT INTO mutes (muter_id, muted_id) VALUES ({v}, {m}); \
             INSERT INTO follow_requests (requester_id, target_id) VALUES ({v}, {a}); \
             UPDATE users SET state = 2 WHERE id = {p}; \
             UPDATE users SET state = 1 WHERE id = {s}; \
             UPDATE users SET restricted = true WHERE id = {l}",
            v = viewer.id,
            b = blocked.id,
            k = blocker.id,
            m = muted.id,
            a = asked.id,
            p = pending.id,
            s = suspended.id,
            l = limited.id
        ),
    )
    .await;
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let mut seen: Vec<(String, Vec<i64>)> = Vec::new();
    for limit in [1, 3, 50] {
        seen.push((
            format!("home {limit}"),
            ranked_pages(&app, &viewer, limit).await,
        ));
        seen.push((
            format!("reels {limit}"),
            all_reels(&app, &viewer, FeedMode::Ranked, None, limit).await,
        ));
    }
    let leaks: Vec<String> = seen
        .iter()
        .flat_map(|(what, got)| {
            got.iter()
                .filter(|i| barred.contains(i))
                .map(move |i| format!("{what}: {i}"))
        })
        .collect();
    assert!(leaks.is_empty(), "served after ranking: {leaks:?}");
    for (what, got) in &seen {
        let got: HashSet<i64> = got.iter().copied().collect();
        assert!(!got.is_empty(), "{what} served nothing");
        assert!(got.is_subset(&kept), "{what}: {got:?}");
    }
    assert!(result(&app, "ranked") > 0, "the model did the ordering");
}

/// What changes after the first page of a ranked snapshot is refused on the pages that follow:
/// the snapshot lists a post, and the state of its author or of the post is read again when the
/// page is served.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_changes_between_two_ranked_pages_is_not_served_on_the_next() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let v = viewer.id;
    let mut good_posts = HashSet::new();
    let mut good_reels = HashSet::new();
    for i in 0..12i64 {
        let a = seed(&app, &format!("good{i}")).await;
        follow_row(&app, &viewer, &a).await;
        for kind in [PostKind::Photo, PostKind::Reel] {
            let p = post_with(&app, &a, PostOpts { kind, ..hours(30) }).await;
            likes(&app, &p, 100 + i).await;
            good_posts.insert(p.id);
            if kind == PostKind::Reel {
                good_reels.insert(p.id);
            }
        }
    }
    // One author per change, each with a photo and a reel the model puts after the good ones.
    let names = [
        "blocked_by_viewer",
        "blocked_by_author",
        "muted",
        "pending_deletion",
        "suspended",
        "restricted_account",
        "pending_follow_request",
        "post_removed",
        "post_restricted",
        "not_interested",
    ];
    let mut changed = Vec::new();
    for name in names {
        let a = seed(&app, name).await;
        follow_row(&app, &viewer, &a).await;
        let mut posts = Vec::new();
        for kind in [PostKind::Photo, PostKind::Reel] {
            let p = post_with(&app, &a, PostOpts { kind, ..hours(30) }).await;
            likes(&app, &p, 1).await;
            posts.push(p.id);
        }
        changed.push((name, a, posts));
    }
    recount(&app).await;
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let home_first = home(&app, &viewer, FeedMode::Ranked, None, 2).await;
    let reels_first = reels(&app, &viewer, FeedMode::Ranked, None, 2).await;
    assert_eq!(
        (home_first.mode, reels_first.mode),
        (FeedMode::Ranked, FeedMode::Ranked)
    );
    let served: HashSet<i64> = ids(&home_first)
        .into_iter()
        .chain(ids(&reels_first))
        .collect();
    assert!(
        served.is_subset(&good_posts),
        "the first pages hold the good posts only: {served:?}"
    );
    for (name, a, posts) in &changed {
        let id = a.id;
        let sql = match *name {
            // Through the routes, as a person does, so the cached sets move with them.
            "blocked_by_viewer" | "blocked_by_author" | "muted" => {
                let (who, path) = match *name {
                    "blocked_by_viewer" => (&viewer, format!("/api/v1/me/blocks/{id}")),
                    "blocked_by_author" => (a, format!("/api/v1/me/blocks/{v}")),
                    _ => (&viewer, format!("/api/v1/me/mutes/{id}")),
                };
                let r = call(&app.router, who, "PUT", &path).await;
                assert_eq!(r.status, 204, "{name}: {}", r.json);
                continue;
            }
            "pending_deletion" => format!("UPDATE users SET state = 2 WHERE id = {id}"),
            "suspended" => format!("UPDATE users SET state = 1 WHERE id = {id}"),
            "restricted_account" => format!("UPDATE users SET restricted = true WHERE id = {id}"),
            "pending_follow_request" => format!(
                "UPDATE users SET is_private = true WHERE id = {id}; \
                 DELETE FROM follows WHERE follower_id = {v} AND followee_id = {id}; \
                 INSERT INTO follow_requests (requester_id, target_id) VALUES ({v}, {id})"
            ),
            "post_removed" => format!("UPDATE posts SET state = 2 WHERE author_id = {id}"),
            "post_restricted" => {
                format!("UPDATE posts SET restricted = true WHERE author_id = {id}")
            }
            _ => format!(
                "INSERT INTO not_interested (user_id, post_id) VALUES ({v}, {}), ({v}, {})",
                posts[0], posts[1]
            ),
        };
        exec(&app, &sql).await;
    }
    let mut later_home = Vec::new();
    let mut cursor = home_first.next_cursor.clone();
    while let Some(c) = cursor {
        let page = home(&app, &viewer, FeedMode::Ranked, Some(&c), 2).await;
        later_home.extend(ids(&page));
        cursor = page.next_cursor;
    }
    let mut later_reels = Vec::new();
    let mut cursor = reels_first.next_cursor.clone();
    while let Some(c) = cursor {
        let page = reels(&app, &viewer, FeedMode::Ranked, Some(&c), 2).await;
        later_reels.extend(ids(&page));
        cursor = page.next_cursor;
    }
    for (name, _, posts) in &changed {
        for (what, got) in [("home", &later_home), ("reels", &later_reels)] {
            let leaked: Vec<&i64> = got.iter().filter(|i| posts.contains(i)).collect();
            assert!(leaked.is_empty(), "{name} served on {what}: {leaked:?}");
        }
    }
    let home_all: HashSet<i64> = later_home.iter().copied().chain(ids(&home_first)).collect();
    let reels_all: HashSet<i64> = later_reels
        .iter()
        .copied()
        .chain(ids(&reels_first))
        .collect();
    assert_eq!(home_all, good_posts, "the good posts all come through");
    assert_eq!(reels_all, good_reels, "the good reels all come through");
}

/// A model that cannot score what the feed gives it (it takes 5 features, the feed has 13)
/// fails the request, and the viewer gets the chronological page, counted and unprofiled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ranker_error_serves_the_chronological_feed_and_is_counted() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    let b = seed(&app, "bobby").await;
    follow_row(&app, &viewer, &a).await;
    follow_row(&app, &viewer, &b).await;
    recount(&app).await;
    let first = post_with(&app, &a, hours(5)).await;
    let second = post_with(&app, &b, hours(3)).await;
    likes(&app, &first, 99).await;
    let calls = calls();
    app.feed.enable_stage2(Ok(Stage2::new(
        ranker(LIKES, 5, &calls),
        None,
        Duration::from_secs(2),
        "ranked-test",
    )));
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Chronological);
    assert_eq!(
        ids(&page),
        vec![second.id, first.id],
        "newest first, whatever the model says"
    );
    assert_eq!(result(&app, "error"), 1);
    assert_eq!(result(&app, "ranked"), 0);
    assert_eq!(
        impression_count(&app).await,
        0,
        "nothing profiled was logged"
    );
    // The reels have no chronological order: the plain mode of that surface answers.
    let r = post_with(&app, &a, reel(2)).await;
    let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Popular);
    assert_eq!(ids(&page), vec![r.id]);
    assert_eq!(result(&app, "error"), 2);
}

/// A source that answers later than the budget costs the viewer the budget and no more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_source_hits_the_budget_and_serves_the_chronological_feed() {
    let _slot = db_slot().await;
    let (app, probe) = db_counting!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    follow_row(&app, &viewer, &a).await;
    recount(&app).await;
    let older = post_with(&app, &a, hours(5)).await;
    let newer = post_with(&app, &a, hours(1)).await;
    likes(&app, &older, 40).await;
    app.feed.enable_stage2(Ok(stage2(100, None, &calls())));
    // Warm the timeline so the clock below measures the ranking and not the first build.
    let _ = home(&app, &viewer, FeedMode::Chronological, None, 10).await;
    probe
        .counts_delay_ms
        .store(5_000, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    let took = started.elapsed();
    assert!(
        took < Duration::from_millis(2_000),
        "took {took:?} against a 100 ms budget"
    );
    assert_eq!(page.mode, FeedMode::Chronological);
    assert_eq!(ids(&page), vec![newer.id, older.id]);
    assert_eq!(result(&app, "timeout"), 1);
    assert_eq!(result(&app, "error"), 0);
    // A source that fails is an error, not a timeout.
    probe
        .counts_delay_ms
        .store(0, std::sync::atomic::Ordering::SeqCst);
    probe
        .counts_fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Chronological);
    assert_eq!(result(&app, "error"), 1);
}

/// Ranking switched on with no model loaded changes nothing for the viewer but the counter.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_model_serves_the_plain_feeds_and_is_counted() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    follow_row(&app, &viewer, &a).await;
    recount(&app).await;
    let p = post_with(&app, &a, hours(1)).await;
    let r = post_with(&app, &a, reel(1)).await;
    app.feed
        .enable_stage2(Err(RankError::Model("no such file".to_owned())));
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(
        (page.mode, ids(&page)),
        (FeedMode::Chronological, vec![r.id, p.id])
    );
    let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!((page.mode, ids(&page)), (FeedMode::Popular, vec![r.id]));
    assert_eq!(result(&app, "no_model"), 2);
    assert_eq!(impression_count(&app).await, 0);
}

/// The lines logged since `start_capture`, while a test holds every database slot.
static LOGGED: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);

struct ToLogged;

impl std::io::Write for ToLogged {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(lines) = LOGGED.lock().unwrap().as_mut() {
            lines.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Starts keeping what every thread logs from WARN up. The subscriber is global, since one set
/// for this thread misses blocking threads and can be refused a call site that a test on another
/// thread reached first. The caller holds `db_slot_alone`, so no other test logs meanwhile.
fn start_capture() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(|| ToLogged)
            .init();
    });
    *LOGGED.lock().unwrap() = Some(Vec::new());
    std::thread::spawn(|| tracing::warn!("canary from another thread"))
        .join()
        .unwrap();
    let seen = LOGGED.lock().unwrap().clone().unwrap();
    assert!(
        String::from_utf8_lossy(&seen).contains("canary from another thread"),
        "the capture misses other threads"
    );
}

fn end_capture() -> String {
    String::from_utf8(LOGGED.lock().unwrap().take().unwrap()).unwrap()
}

/// Files older than the days the operator declared are not used: the plain feeds answer, the
/// requests are counted under their own result, and one warning says why however many requests
/// follow.
#[tokio::test(flavor = "current_thread")]
async fn a_stale_model_serves_the_plain_feeds_and_says_why_once() {
    let _slot = db_slot_alone().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    follow_row(&app, &viewer, &a).await;
    recount(&app).await;
    let p = post_with(&app, &a, hours(1)).await;
    let r = post_with(&app, &a, reel(1)).await;
    start_capture();
    app.feed.enable_stage2(Err(RankError::Stale(
        "the newest model file is 20 days old and rank.records_days is 14".to_owned(),
    )));
    for _ in 0..2 {
        let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
        assert_eq!(
            (page.mode, ids(&page)),
            (FeedMode::Chronological, vec![r.id, p.id])
        );
        let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
        assert_eq!((page.mode, ids(&page)), (FeedMode::Popular, vec![r.id]));
    }
    let log = end_capture();
    assert_eq!(result(&app, "stale_model"), 4);
    assert_eq!(result(&app, "no_model"), 0);
    assert_eq!(impression_count(&app).await, 0);
    let said: Vec<&str> = log.lines().filter(|l| l.contains("records_days")).collect();
    assert_eq!(
        said.len(),
        1,
        "one line for the load, none per request: {log}"
    );
    assert!(said[0].contains("WARN"), "{}", said[0]);
}

/// Files that pass `rank.records_days` while the server runs stop being used from the next
/// request, for good: the plain feeds answer, the request is counted as stale, one warning is
/// logged at the change, and the model is dropped from memory. The clock is held by the test.
#[tokio::test(flavor = "current_thread")]
async fn a_stage_2_that_ages_out_while_running_is_dropped_and_never_used_again() {
    let _slot = db_slot_alone().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    let b = seed(&app, "bobby").await;
    follow_row(&app, &viewer, &a).await;
    follow_row(&app, &viewer, &b).await;
    recount(&app).await;
    let first = post_with(&app, &a, hours(5)).await;
    let second = post_with(&app, &b, hours(3)).await;
    likes(&app, &first, 99).await;
    let r = post_with(&app, &a, reel(2)).await;
    start_capture();
    let built = std::time::SystemTime::now();
    let limit = Duration::from_secs(14 * 86_400);
    let skew = Arc::new(AtomicUsize::new(0));
    let clock = skew.clone();
    app.feed.set_clock(Arc::new(move || {
        built + Duration::from_secs(clock.load(Ordering::SeqCst) as u64)
    }));
    let calls = calls();
    app.feed
        .enable_stage2(Ok(stage2(2_000, None, &calls).dated(built, limit)));
    assert!(app.feed.stage2_in_use());
    assert_eq!(Arc::strong_count(&calls), 2, "the model holds the counter");
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked);
    assert_eq!(
        ids(&page)[0],
        first.id,
        "the model puts the liked post first"
    );
    assert_eq!(result(&app, "ranked"), 1);
    // One second before the limit the model still orders the feed.
    skew.store(14 * 86_400 - 1, Ordering::SeqCst);
    assert!(app.feed.stage2_in_use());
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked);
    // At the limit it is stale, and stays so when the clock is wound back.
    skew.store(14 * 86_400, Ordering::SeqCst);
    assert!(!app.feed.stage2_in_use());
    for _ in 0..2 {
        let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
        assert_eq!(page.mode, FeedMode::Chronological);
        assert_eq!(ids(&page), vec![r.id, second.id, first.id]);
        let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
        assert_eq!((page.mode, ids(&page)), (FeedMode::Popular, vec![r.id]));
        skew.store(0, Ordering::SeqCst);
        assert!(!app.feed.stage2_in_use(), "stale until restart");
    }
    let log = end_capture();
    assert_eq!(result(&app, "ranked"), 2);
    assert_eq!(result(&app, "stale_model"), 4);
    assert_eq!(Arc::strong_count(&calls), 1, "the model was dropped");
    let said: Vec<&str> = log.lines().filter(|l| l.contains("records_days")).collect();
    assert_eq!(said.len(), 1, "one warning at the change: {log}");
}

/// A page ordered by the model is not served from its snapshot once the model has run out: the
/// next request, with the cursor of the ranked page and with no other call in between, gets the
/// plain feed from its first page.
#[tokio::test(flavor = "current_thread")]
async fn a_ranked_snapshot_is_not_served_after_the_model_ages_out() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    let b = seed(&app, "bobby").await;
    follow_row(&app, &viewer, &a).await;
    follow_row(&app, &viewer, &b).await;
    recount(&app).await;
    let first = post_with(&app, &a, hours(5)).await;
    let second = post_with(&app, &b, hours(3)).await;
    likes(&app, &first, 99).await;
    let built = std::time::SystemTime::now();
    let limit = Duration::from_secs(14 * 86_400);
    let skew = Arc::new(AtomicUsize::new(0));
    let clock = skew.clone();
    app.feed.set_clock(Arc::new(move || {
        built + Duration::from_secs(clock.load(Ordering::SeqCst) as u64)
    }));
    app.feed
        .enable_stage2(Ok(stage2(2_000, None, &calls()).dated(built, limit)));
    let page = home(&app, &viewer, FeedMode::Ranked, None, 1).await;
    assert_eq!((page.mode, ids(&page)), (FeedMode::Ranked, vec![first.id]));
    let cursor = page.next_cursor.clone().expect("a second page follows");
    // Inside the limit the cursor continues the ranked snapshot.
    let next = home(&app, &viewer, FeedMode::Ranked, Some(&cursor), 1).await;
    assert_eq!((next.mode, ids(&next)), (FeedMode::Ranked, vec![second.id]));
    // Past the limit, nothing has asked whether the model is in use: the cursor must not be
    // answered from the snapshot.
    skew.store(14 * 86_400, Ordering::SeqCst);
    let next = home(&app, &viewer, FeedMode::Ranked, Some(&cursor), 1).await;
    assert_eq!(next.mode, FeedMode::Chronological);
    assert_eq!(
        ids(&next),
        vec![second.id],
        "the plain feed from its first page"
    );
    assert_ne!(next.next_cursor, page.next_cursor, "a fresh cursor");
}

/// Without `rank.enabled` the ranked mode is what it was before stage 2: the stage 1 formula.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_ranking_off_the_ranked_mode_is_the_stage_1_formula() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    let b = seed(&app, "bobby").await;
    follow_row(&app, &viewer, &a).await;
    follow_row(&app, &viewer, &b).await;
    recount(&app).await;
    let old = post_with(&app, &a, hours(40)).await;
    let fresh = post_with(&app, &b, hours(1)).await;
    likes(&app, &old, 30).await;
    likes(&app, &fresh, 5).await;
    let page = home(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(
        (page.mode, ids(&page)),
        (FeedMode::Ranked, vec![fresh.id, old.id])
    );
    assert_eq!(
        result(&app, "ranked") + result(&app, "error") + result(&app, "no_model"),
        0
    );
}

/// A person who chose chronological never meets the ranker, whatever the setting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_chronological_choice_never_reaches_the_ranker() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "alice").await;
    follow_row(&app, &viewer, &a).await;
    recount(&app).await;
    let mut posts = Vec::new();
    for h in [9, 7, 5, 3, 1] {
        posts.push(post_with(&app, &a, hours(h)).await);
    }
    likes(&app, &posts[0], 500).await;
    let scored = calls();
    app.feed.enable_stage2(Ok(stage2(2_000, None, &scored)));
    let got = all_pages(&app, &viewer, FeedMode::Chronological, 2).await;
    let want: Vec<i64> = posts.iter().rev().map(|p| p.id).collect();
    assert_eq!(got, want, "newest first");
    let page = home(&app, &viewer, FeedMode::Chronological, None, 10).await;
    assert_eq!(page.mode, FeedMode::Chronological);
    assert_eq!(
        scored.load(Ordering::SeqCst),
        0,
        "the ranker was never asked"
    );
    assert_eq!(result(&app, "ranked"), 0);
    // A stored default of chronological stays chronological.
    let chrono = seed_with(
        &app,
        "chronouser",
        Opts {
            home_default: 1,
            ..Opts::default()
        },
    )
    .await;
    follow_row(&app, &chrono, &a).await;
    let mode = app
        .feed
        .default_mode(&chrono.current(), sn_core::Surface::Home)
        .await
        .unwrap();
    assert_eq!(mode, FeedMode::Chronological);
    // A minor still cannot ask for ranked, with the ranker on.
    let minor = seed_with(
        &app,
        "minor",
        Opts {
            minor: true,
            ..Opts::default()
        },
    )
    .await;
    let err = app
        .feed
        .home(&minor.current(), FeedMode::Ranked, None, 10)
        .await
        .unwrap_err();
    assert_eq!(err.code, sn_core::ErrorCode::ValidationFailed);
}

/// The cursor of a ranked page names a snapshot taken once: posts that arrive between two pages
/// neither repeat nor push a post out of the pages that follow, and a fresh request sees them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pagination_does_not_repeat_or_skip_when_posts_arrive() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let mut authors = Vec::new();
    for i in 0..6 {
        let a = seed(&app, &format!("author{i}")).await;
        follow_row(&app, &viewer, &a).await;
        authors.push(a);
    }
    recount(&app).await;
    let mut originals = Vec::new();
    for i in 0..30usize {
        let p = post_with(
            &app,
            &authors[i % 6],
            hours(1 + u64::try_from(i).unwrap() % 20),
        )
        .await;
        likes(&app, &p, i64::try_from(i).unwrap() * 3 + 1).await;
        originals.push(p.id);
    }
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let first = home(&app, &viewer, FeedMode::Ranked, None, 7).await;
    let mut got = ids(&first);
    // A post with more likes than any arrives, and so does one from a new author.
    let newcomer = post_with(
        &app,
        &authors[0],
        PostOpts {
            emit: true,
            ..hours(0)
        },
    )
    .await;
    likes(&app, &newcomer, 10_000).await;
    let mut cursor = first.next_cursor.clone();
    let mut pages = 1;
    while let Some(c) = cursor {
        let page = home(&app, &viewer, FeedMode::Ranked, Some(&c), 7).await;
        assert_eq!(
            page.request_id, first.request_id,
            "one request id spans the pages"
        );
        got.extend(ids(&page));
        cursor = page.next_cursor;
        pages += 1;
        assert!(pages < 20, "the cursor never ends");
    }
    let unique: HashSet<i64> = got.iter().copied().collect();
    assert_eq!(unique.len(), got.len(), "no post twice: {got:?}");
    let mut want = originals.clone();
    want.sort_unstable();
    let mut have = got.clone();
    have.sort_unstable();
    assert_eq!(have, want, "every post that was there, none that arrived");
    // The feed applies the publisher's event on its own task, so a new request sees the post
    // a moment after it was published, not at once.
    let arrived =
        eventually(|| async { ranked_pages(&app, &viewer, 7).await.contains(&newcomer.id) }).await;
    assert!(arrived, "a new request sees the new post {}", newcomer.id);
    assert_eq!(ranked_pages(&app, &viewer, 7).await.len(), 31);
}

/// With nothing to break a tie and no author twice, the order is the model's: the same on every
/// request, and equal to the order of the likes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_order_is_the_models_and_the_same_on_every_request() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let mut posts = Vec::new();
    // 24 authors with one post each, likes in a fixed scrambled order.
    for i in 0..24i64 {
        let a = seed(&app, &format!("author{i}")).await;
        follow_row(&app, &viewer, &a).await;
        posts.push((
            post_with(&app, &a, hours(1 + u64::try_from(i).unwrap() % 5)).await,
            (i * 7) % 24 + 1,
        ));
    }
    recount(&app).await;
    for (p, n) in &posts {
        likes(&app, p, *n).await;
    }
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let mut want: Vec<(i64, i64)> = posts.iter().map(|(p, n)| (*n, p.id)).collect();
    want.sort_by_key(|a| std::cmp::Reverse(a.0));
    let want: Vec<i64> = want.into_iter().map(|w| w.1).collect();
    let one = ranked_pages(&app, &viewer, 50).await;
    let two = ranked_pages(&app, &viewer, 5).await;
    let three = ranked_pages(&app, &viewer, 50).await;
    assert_eq!(one, want);
    assert_eq!(two, want, "the page size changes nothing about the order");
    assert_eq!(one, three);
}

/// One request reads a fixed number of times from the source whatever the number of candidates.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ranked_page_costs_the_same_reads_for_12_candidates_and_for_120() {
    let _slot = db_slot().await;
    let (app, probe) = db_counting!(feed_cfg(), open_rules());
    app.feed.enable_stage2(Ok(stage2(5_000, None, &calls())));
    let small = seed(&app, "smallview").await;
    let large = seed(&app, "largeview").await;
    let few = seed(&app, "fewposts").await;
    let many = seed(&app, "manyposts").await;
    follow_row(&app, &small, &few).await;
    follow_row(&app, &large, &many).await;
    recount(&app).await;
    for i in 0..12u64 {
        let p = post_with(&app, &few, hours(1 + i % 20)).await;
        likes(&app, &p, i64::try_from(i).unwrap()).await;
    }
    for i in 0..120u64 {
        let p = post_with(&app, &many, hours(1 + i % 20)).await;
        likes(&app, &p, i64::try_from(i).unwrap()).await;
    }
    probe.reset();
    let a = home(&app, &small, FeedMode::Ranked, None, 10).await;
    let reads_small = probe.calls();
    probe.reset();
    let b = home(&app, &large, FeedMode::Ranked, None, 10).await;
    let reads_large = probe.calls();
    assert_eq!((a.mode, b.mode), (FeedMode::Ranked, FeedMode::Ranked));
    assert_eq!(
        reads_small, reads_large,
        "reads do not grow with candidates"
    );
    assert!(
        reads_large.values().sum::<usize>() <= 16,
        "a page is a handful of reads: {reads_large:?}"
    );
    assert!(
        reads_large.get("load_counts").copied().unwrap_or(0) <= 2,
        "{reads_large:?}"
    );
    // The reels too: 150 reels are ranked with one read of each kind. The popular list is
    // cached for a minute, so the first viewer warms it and the second is measured.
    let viewer = seed(&app, "reelviewer").await;
    let author = seed(&app, "reelauthor").await;
    for i in 0..150u64 {
        post_with(&app, &author, reel(1 + i % 50)).await;
    }
    let _ = reels(&app, &viewer, FeedMode::Popular, None, 10).await;
    let viewer2 = seed(&app, "reelviewertwo").await;
    probe.reset();
    let page = reels(&app, &viewer2, FeedMode::Ranked, None, 10).await;
    let by_kind = probe.calls();
    assert_eq!(page.mode, FeedMode::Ranked);
    let n = |k: &str| by_kind.get(k).copied().unwrap_or(0);
    assert!(n("load_counts") <= 2, "{by_kind:?}");
    // One read of each for the ranking and one for the features the served page logs.
    assert!(n("follower_counts") <= 2, "{by_kind:?}");
    assert!(n("followee_ids") <= 2, "{by_kind:?}");
    assert!(n("post_meta") <= 1, "{by_kind:?}");
    assert!(probe.total() <= 16, "{by_kind:?}");
}

/// The cap on one author and the floor for fresh posts, through the whole path: one author with
/// eight posts that the model loves does not hold the top of the page, and four new reels that
/// nobody has liked yet still reach the first page.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_author_does_not_hold_the_page_and_new_posts_get_a_place() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let busy = seed(&app, "busy").await;
    let mut others = Vec::new();
    for i in 0..6 {
        others.push(seed(&app, &format!("other{i}")).await);
    }
    let mut busy_ids = HashSet::new();
    for i in 0..8u64 {
        let p = post_with(&app, &busy, reel(30 + i)).await;
        likes(&app, &p, 1_000 + i64::try_from(i).unwrap()).await;
        busy_ids.insert(p.id);
    }
    for (i, o) in others.iter().enumerate() {
        for k in 0..2u64 {
            let p = post_with(&app, o, reel(30 + k)).await;
            likes(
                &app,
                &p,
                100 + i64::try_from(i).unwrap() * 2 + i64::try_from(k).unwrap(),
            )
            .await;
        }
    }
    let mut newest = HashSet::new();
    for i in 0..4 {
        let n = seed(&app, &format!("new{i}")).await;
        newest.insert(post_with(&app, &n, reel(1)).await.id);
    }
    app.feed.enable_stage2(Ok(stage2(2_000, None, &calls())));
    let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked);
    let got = ids(&page);
    assert_eq!(got.len(), 10);
    let busy_on_page = got.iter().filter(|i| busy_ids.contains(i)).count();
    assert!(
        busy_on_page <= 3,
        "{busy_on_page} of the page are one author's: {got:?}"
    );
    let new_on_page = got.iter().filter(|i| newest.contains(i)).count();
    assert!(
        new_on_page >= 3,
        "{new_on_page} new reels on the first page: {got:?}"
    );
}

/// A viewer with a vector gets the reels nearest to it, even one the popular list left out for
/// its age; a new account with no vector gets the popular list, ranked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retrieval_adds_the_nearest_reels_and_a_new_account_is_served_without_it() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let known = seed(&app, "known").await;
    let newcomer = seed(&app, "newcomer").await;
    let author = seed(&app, "author").await;
    let far = seed(&app, "far").await;
    // Ten days old: past the seven day window of the popular list.
    let beloved = post_with(&app, &author, reel(240)).await;
    let popular = post_with(&app, &far, reel(2)).await;
    likes(&app, &popular, 50).await;
    let mut items = VectorSet::new(2).unwrap();
    let mut rows = [
        (Id::from_i64(beloved.id), [1.0f32, 0.0]),
        (Id::from_i64(popular.id), [0.0, 1.0]),
    ];
    rows.sort_by_key(|r| r.0);
    for (id, v) in rows {
        items.push(id, &v).unwrap();
    }
    let mut users = VectorSet::new(2).unwrap();
    users.push(known.id(), &[1.0, 0.0]).unwrap();
    let retriever = Retriever::new(users, Box::new(ExactIndex::new(items))).unwrap();
    app.feed
        .enable_stage2(Ok(stage2(2_000, Some(retriever), &calls())));
    let page = reels(&app, &known, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked);
    assert_eq!(
        ids(&page),
        vec![popular.id, beloved.id],
        "the model ranks, retrieval adds"
    );
    let page = reels(&app, &newcomer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Ranked, "no vector is no failure");
    assert_eq!(ids(&page), vec![popular.id], "the popular list alone");
    // The old reel of a blocked author is not brought back by being near.
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            known.id, author.id
        ),
    )
    .await;
    let page = reels(&app, &known, FeedMode::Ranked, None, 10).await;
    assert_eq!(ids(&page), vec![popular.id]);
}

/// An index that reads until it is told to stop, and says it was.
struct UntilStopped {
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl sn_rank::ItemIndex for UntilStopped {
    fn nearest(&self, _: &[f32], _: usize) -> sn_rank::Nearest {
        sn_rank::Nearest {
            neighbours: Vec::new(),
            exact: true,
        }
    }
    fn nearest_until(
        &self,
        _: &[f32],
        _: usize,
        stop: &std::sync::atomic::AtomicBool,
    ) -> sn_rank::Nearest {
        let end = Instant::now() + Duration::from_secs(20);
        while !stop.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.stopped.store(true, Ordering::SeqCst);
        self.nearest(&[], 0)
    }
    fn len(&self) -> usize {
        1
    }
    fn dim(&self) -> usize {
        2
    }
}

/// A scan still running when the budget is spent is told to stop: the viewer gets the popular
/// reels, and the scan does not go on in the background.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scan_that_outlives_the_budget_is_told_to_stop() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    let popular = post_with(&app, &author, reel(2)).await;
    likes(&app, &popular, 5).await;
    let mut users = VectorSet::new(2).unwrap();
    users.push(viewer.id(), &[1.0, 0.0]).unwrap();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let index = UntilStopped {
        stopped: stopped.clone(),
    };
    let retriever = Retriever::new(users, Box::new(index)).unwrap();
    app.feed
        .enable_stage2(Ok(stage2(100, Some(retriever), &calls())));
    let page = reels(&app, &viewer, FeedMode::Ranked, None, 10).await;
    assert_eq!(page.mode, FeedMode::Popular, "the budget was spent");
    assert_eq!(ids(&page), vec![popular.id]);
    assert_eq!(result(&app, "timeout"), 1);
    assert!(
        eventually(|| async { stopped.load(Ordering::SeqCst) }).await,
        "the scan was told to stop"
    );
}
