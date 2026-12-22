//! Measurements, ignored by default; each opens a pool of 16 and runs alone:
//!
//! ```text
//! SN_TEST_DATABASE_URL=... cargo test --release -p sn-feed --test measure -- --ignored --nocapture --test-threads 1
//! ```
//!
//! - `hot_account_hit_rate`: the feed's follower bitmap hit rate for an author gaining 500
//!   followers a second while publishing, beside what sn-graph's
//!   own cache gives under the same writes.
//! - `home_p99_against_sql_pull`: home pages at the 7,500 follow cap, 8 viewers in parallel on
//!   the pool of 16, against the SQL pull (PERFORMANCE P17).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a measurement fails loudly"
)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sn_core::{FeedMode, Id};
use support::*;

/// A value of `name` in the rendered metrics, 0 when absent.
fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
        .unwrap_or(0)
}

/// Users `first..first + n` with plain names, straight into the table, and a session each.
async fn bulk_users(app: &App, first: i64, n: i64, prefix: &str) {
    exec(
        app,
        &format!(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, state, \
             feed_mode_default, reels_mode_default, terms_version) \
             SELECT {first} + g, '{prefix}' || g, false, false, current_date - 7000, 0, 3, 3, 1 \
             FROM generate_series(0, {n} - 1) g"
        ),
    )
    .await;
}

/// A session for each of users `first..first + n`, in one statement.
async fn sessions(app: &App, first: i64, n: i64, tag: &str) -> Vec<User> {
    exec(
        app,
        &format!(
            "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             SELECT u.id + 1000000000000, u.id, \
               sha256(convert_to('{tag}' || lpad((u.id - {first})::text, 40, '0'), 'UTF8')), \
               now() + interval '30 days' \
             FROM users u WHERE u.id >= {first} AND u.id < {first} + {n}"
        ),
    )
    .await;
    let rows: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT id, dense_id FROM users WHERE id >= $1 AND id < $1 + $2 ORDER BY id",
    )
    .bind(first)
    .bind(n)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(id, dense)| User {
            id,
            dense: u32::try_from(dense).unwrap(),
            sid: format!("{tag}{:040}", id - first),
            session: id + 1_000_000_000_000,
            minor: false,
        })
        .collect()
}

const RATE: u64 = 500;
const SECONDS: u64 = 10;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement: run by hand with --ignored"]
async fn hot_account_hit_rate() {
    let _alone = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db("measure::hot_account_hit_rate").await else {
        return;
    };
    let pool = app_pool(&db, 16).await;
    let app = app_on(db, pool, &feed_cfg(), &open_rules()).await;
    let star = seed(&app, "star").await;
    // 2,000 followers already, 200 of them with a timeline in memory.
    let base = 8_000_000_000_i64;
    bulk_users(&app, base, 2_000, "old").await;
    exec(&app, &format!("INSERT INTO follows (follower_id, followee_id) SELECT {base} + g, {} FROM generate_series(0, 1999) g", star.id)).await;
    let fans = 2 * RATE * SECONDS;
    let new_base = 8_100_000_000_i64;
    bulk_users(&app, new_base, i64::try_from(fans).unwrap(), "new").await;
    recount(&app).await;
    let readers = sessions(&app, base, 200, "old").await;
    for u in &readers {
        app.feed
            .home(&u.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
    }
    let followers = Arc::new(sessions(&app, new_base, i64::try_from(fans).unwrap(), "new").await);
    let before = app.metrics.render();

    // Phase 1: the feed. 500 follows a second, open loop, and a post every 50 ms.
    let (done, published) = run_load(&app, &star, followers.clone(), 0, true).await;
    let after = app.metrics.render();
    let hits = metric(&after, "sn_feed_follower_cache_total{outcome=\"hit\"}")
        - metric(&before, "sn_feed_follower_cache_total{outcome=\"hit\"}");
    let misses = metric(&after, "sn_feed_follower_cache_total{outcome=\"miss\"}")
        - metric(&before, "sn_feed_follower_cache_total{outcome=\"miss\"}");
    let rebuilds = metric(&after, "sn_graph_bitmap_rebuilds_total")
        - metric(&before, "sn_graph_bitmap_rebuilds_total");
    let rate = hits as f64 / (hits + misses).max(1) as f64;
    println!(
        "feed: {done} follows in {SECONDS} s ({:.0}/s), {published} publishes, follower bitmap hits {hits}, misses {misses}, hit rate {:.4}, sn-graph rebuilds {rebuilds}",
        done as f64 / SECONDS as f64,
        rate
    );

    // The patched bitmap is right: followers who followed during the load, their timelines
    // built now, each get the next post without a reload.
    let late: Vec<User> = followers.iter().take(20).cloned().collect();
    for u in &late {
        app.feed
            .home(&u.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
    }
    let last = post_with(
        &app,
        &star,
        PostOpts {
            emit: true,
            ..PostOpts::default()
        },
    )
    .await;
    for u in &late {
        let ok = eventually(|| async {
            let page = app
                .feed
                .home(&u.current(), FeedMode::Chronological, None, 1)
                .await
                .unwrap();
            ids(&page) == vec![last.id]
        })
        .await;
        assert!(ok, "a follower from the load misses the last post");
    }
    let end = app.metrics.render();
    assert_eq!(
        metric(&end, "sn_feed_follower_cache_total{outcome=\"miss\"}"),
        metric(&after, "sn_feed_follower_cache_total{outcome=\"miss\"}"),
        "the last publish reloaded the bitmap"
    );

    // Phase 2, for comparison: sn-graph's own cache under the same writes, read every 50 ms.
    let graph_before = metric(&app.metrics.render(), "sn_graph_bitmap_rebuilds_total");
    let (done2, loads) = run_load(&app, &star, followers.clone(), fans / 2, false).await;
    let graph_rebuilds =
        metric(&app.metrics.render(), "sn_graph_bitmap_rebuilds_total") - graph_before;
    println!(
        "sn-graph alone: {done2} follows, {loads} loads, {graph_rebuilds} rebuilds, hit rate {:.4}",
        1.0 - graph_rebuilds as f64 / loads.max(1) as f64
    );
    assert!(rate > 0.9, "feed follower bitmap hit rate {rate:.4}");
    drop(readers);
}

/// 500 follows a second for `SECONDS` by the followers from `from`, and every 50 ms either a
/// publish of the star on the bus (`publish`) or a direct follower load through sn-graph.
/// Returns the follows done and the publishes or loads made.
async fn run_load(
    app: &App,
    star: &User,
    followers: Arc<Vec<User>>,
    from: u64,
    publish: bool,
) -> (u64, u64) {
    let done = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let stop = start + Duration::from_secs(SECONDS);
    let mut tasks = Vec::new();
    let limit = Arc::new(tokio::sync::Semaphore::new(64));
    for i in 0..RATE * SECONDS {
        let at = start + Duration::from_micros(i * 1_000_000 / RATE);
        tokio::time::sleep_until(at.into()).await;
        let permit = limit.clone().acquire_owned().await.unwrap();
        let (router, followers, done, star_id) =
            (app.router.clone(), followers.clone(), done.clone(), star.id);
        tasks.push(tokio::spawn(async move {
            let u = &followers[usize::try_from(from + i).unwrap()];
            let r = call(
                &router,
                u,
                "PUT",
                &format!("/api/v1/users/{star_id}/follow"),
            )
            .await;
            assert_eq!(r.status, 200, "{}", r.json);
            done.fetch_add(1, Ordering::Relaxed);
            drop(permit);
        }));
        if i % (RATE / 20) == 0 && Instant::now() < stop {
            if publish {
                post_with(
                    app,
                    star,
                    PostOpts {
                        emit: true,
                        ..PostOpts::default()
                    },
                )
                .await;
            } else {
                let graph = app.graph.clone();
                let id = Id::from_i64(star.id);
                tasks.push(tokio::spawn(async move {
                    graph.followers_dense(id).await.unwrap();
                }));
            }
        }
    }
    for t in tasks {
        t.await.unwrap();
    }
    // Let the listener catch up before the counters are read.
    tokio::time::sleep(Duration::from_millis(500)).await;
    (done.load(Ordering::Relaxed), RATE * SECONDS / (RATE / 20))
}

/// Followees per viewer, the cap, and how many pages each viewer reads.
const FOLLOWS: i64 = 7_500;
const VIEWERS: i64 = 8;
const PAGES: usize = 100;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement: run by hand with --ignored"]
async fn home_p99_against_sql_pull() {
    let _alone = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db("measure::home_p99_against_sql_pull").await else {
        return;
    };
    let pool = app_pool(&db, 16).await;
    let app = app_on(db, pool, &feed_cfg(), &open_rules()).await;
    let authors = 7_000_000_000_i64;
    bulk_users(&app, authors, FOLLOWS, "author").await;
    let viewers_base = 7_100_000_000_i64;
    bulk_users(&app, viewers_base, VIEWERS, "viewer").await;
    exec(&app, &format!("INSERT INTO follows (follower_id, followee_id) \
         SELECT {viewers_base} + v, {authors} + a FROM generate_series(0, {VIEWERS} - 1) v, generate_series(0, {FOLLOWS} - 1) a")).await;
    // One post per author, all a day old, then 3,000 newer posts by an author nobody follows,
    // so the SQL pull's window holds none of the followees' posts and every page probes.
    let day_ago = Id::min_at(sn_feed::now_ms() - 86_400_000).as_i64();
    exec(&app, &format!("INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
         SELECT 6000000000 + a, {day_ago} + a, {authors} + a, 1, 1, now() FROM generate_series(0, {FOLLOWS} - 1) a")).await;
    let loner = seed(&app, "loner").await;
    let hour_ago = Id::min_at(sn_feed::now_ms() - 3_600_000).as_i64();
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
         SELECT 6100000000 + g, {hour_ago} + g, {}, 1, 1, now() FROM generate_series(0, 2999) g",
            loner.id
        ),
    )
    .await;
    recount(&app).await;
    exec(&app, "ANALYZE").await;
    let viewers = sessions(&app, viewers_base, VIEWERS, "vwr").await;
    // Cold builds, one viewer at a time.
    let mut cold = Vec::new();
    for v in &viewers {
        let t = Instant::now();
        let page = app
            .feed
            .home(&v.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
        cold.push(t.elapsed());
        assert_eq!(page.items.len(), 20);
    }
    println!("cold builds at {FOLLOWS} follows: {cold:?}");
    for (name, sql) in [
        ("timeline", false),
        ("sql pull", true),
        ("timeline again", false),
        ("sql pull again", true),
    ] {
        let mut tasks = Vec::new();
        for v in &viewers {
            let (feed, v) = (app.feed.clone(), v.clone());
            tasks.push(tokio::spawn(async move {
                let mut times = Vec::with_capacity(PAGES);
                for _ in 0..PAGES {
                    let t = Instant::now();
                    let page = if sql {
                        feed.home_sql_pull(&v.current(), None, 20).await.unwrap()
                    } else {
                        feed.home(&v.current(), FeedMode::Chronological, None, 20)
                            .await
                            .unwrap()
                    };
                    times.push(t.elapsed());
                    assert_eq!(page.items.len(), 20);
                }
                times
            }));
        }
        let mut all = Vec::new();
        for t in tasks {
            all.extend(t.await.unwrap());
        }
        all.sort();
        let at = |q: f64| all[((all.len() as f64 - 1.0) * q) as usize];
        println!(
            "{name}: {} pages, 8 viewers in parallel, p50 {:.1} ms, p99 {:.1} ms, max {:.1} ms",
            all.len(),
            at(0.5).as_secs_f64() * 1e3,
            at(0.99).as_secs_f64() * 1e3,
            all[all.len() - 1].as_secs_f64() * 1e3
        );
    }
}
