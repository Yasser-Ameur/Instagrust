//! Measurements through the assembled application, ignored by default; run alone, in release:
//!
//! ```text
//! SN_TEST_DATABASE_URL=... cargo test --release -p sn-server --test measure -- --ignored --nocapture --test-threads 1
//! ```
//!
//! - `home_at_the_follow_cap`: `GET /api/v1/feed/home` at the 7,500 follow cap, 8 viewers in
//!   parallel on the pool of 16, every layer of the application included (PERFORMANCE P17).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "a measurement fails loudly"
)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, header};
use http_body_util::BodyExt;
use sn_core::{Config, Id, RateRule};
use tower::ServiceExt;

const FOLLOWS: i64 = 7_500;
const VIEWERS: i64 = 8;
const PAGES: usize = 100;

async fn exec(pool: &sqlx::PgPool, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await
        .unwrap();
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// One page of `sid`'s chronological home through the whole application; its item count.
async fn page(app: &sn_api::App, sid: &str) -> usize {
    let mut req = Request::builder()
        .uri("/api/v1/feed/home?mode=chronological")
        .header(header::COOKIE, format!("sid={sid}"))
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let resp = app.clone().into_service().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["items"].as_array().unwrap().len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement: run by hand with --ignored"]
async fn home_at_the_follow_cap() {
    let Some(db) = sn_db::testing::test_db("sn-server/measure/home").await else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect_with((*db.app.connect_options()).clone())
        .await
        .unwrap();
    let owner = &db.owner;
    let authors = 7_000_000_000_i64;
    let viewers = 7_100_000_000_i64;
    for (first, n, prefix) in [(authors, FOLLOWS, "author"), (viewers, VIEWERS, "viewer")] {
        exec(
            owner,
            &format!(
                "INSERT INTO users (id, username, is_private, show_activity, adult_from, state, \
                 feed_mode_default, reels_mode_default, terms_version) \
                 SELECT {first} + g, '{prefix}' || g, false, false, current_date - 7000, 0, 3, 3, 1 \
                 FROM generate_series(0, {n} - 1) g"
            ),
        )
        .await;
    }
    exec(
        owner,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {viewers} + v, {authors} + a \
             FROM generate_series(0, {VIEWERS} - 1) v, generate_series(0, {FOLLOWS} - 1) a"
        ),
    )
    .await;
    // One post per followee, a day old, then 3,000 newer posts by an author nobody follows.
    let day_ago = Id::min_at(now_ms() - 86_400_000).as_i64();
    exec(
        owner,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
             SELECT 6000000000 + a, {day_ago} + a, {authors} + a, 1, 1, now() \
             FROM generate_series(0, {FOLLOWS} - 1) a"
        ),
    )
    .await;
    let loner = 7_200_000_000_i64;
    exec(
        owner,
        &format!(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, state, \
             feed_mode_default, reels_mode_default, terms_version) \
             VALUES ({loner}, 'loner', false, false, current_date - 7000, 0, 3, 3, 1)"
        ),
    )
    .await;
    let hour_ago = Id::min_at(now_ms() - 3_600_000).as_i64();
    exec(
        owner,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
             SELECT 6100000000 + g, {hour_ago} + g, {loner}, 1, 1, now() \
             FROM generate_series(0, 2999) g"
        ),
    )
    .await;
    exec(
        owner,
        "INSERT INTO post_counters (post_id) SELECT id FROM posts ON CONFLICT DO NOTHING",
    )
    .await;
    exec(
        owner,
        &format!(
            "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             SELECT u.id + 1000000000000, u.id, \
               sha256(convert_to('vwr' || lpad((u.id - {viewers})::text, 40, '0'), 'UTF8')), \
               now() + interval '30 days' \
             FROM users u WHERE u.id >= {viewers} AND u.id < {viewers} + {VIEWERS}"
        ),
    )
    .await;
    exec(owner, "ANALYZE").await;
    let sids: Vec<String> = (0..VIEWERS).map(|i| format!("vwr{i:040}")).collect();

    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("measure-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut cfg: Config = Config::for_tests();
    cfg.storage.root = root.clone();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.limits = cfg
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 1_000_000_000,
            burst: 1_000_000,
            ..r
        })
        .collect();
    let built = sn_api::build(cfg, pool).await.unwrap();
    let app = built.app.clone();

    let mut cold = Vec::new();
    for sid in &sids {
        let t = Instant::now();
        assert_eq!(page(&app, sid).await, 20);
        cold.push(t.elapsed());
    }
    println!("cold builds at {FOLLOWS} follows: {cold:?}");
    for run in ["first", "second"] {
        let mut tasks = Vec::new();
        for sid in &sids {
            let (app, sid) = (app.clone(), sid.clone());
            tasks.push(tokio::spawn(async move {
                let mut times = Vec::with_capacity(PAGES);
                for _ in 0..PAGES {
                    let t = Instant::now();
                    assert_eq!(page(&app, &sid).await, 20);
                    times.push(t.elapsed());
                }
                times
            }));
        }
        let mut all: Vec<Duration> = Vec::new();
        for t in tasks {
            all.extend(t.await.unwrap());
        }
        all.sort();
        let at = |q: f64| all[((all.len() as f64 - 1.0) * q) as usize];
        println!(
            "home over the application, {run} run: {} pages, 8 viewers in parallel, \
             p50 {:.1} ms, p99 {:.1} ms, max {:.1} ms",
            all.len(),
            at(0.5).as_secs_f64() * 1e3,
            at(0.99).as_secs_f64() * 1e3,
            all[all.len() - 1].as_secs_f64() * 1e3
        );
    }
    let _ = built.shutdown.send(true);
    for task in built.background {
        let _ = task.await;
    }
    let _ = std::fs::remove_dir_all(&root);
}
