#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The follower cache soak of DESIGN 4.7.1 through the assembled server: batches of 16 parallel
//! loads of the memory test's 263 large authors, spanning at least 10 expiry waves of the
//! cache's 600 s entries, with this process's resident memory read after each batch. The
//! acceptance is a plateau. It runs for at least 101 minutes, on Linux with the release profile
//! (the production allocator), so it is ignored and started on its own:
//! `cargo test --release --locked -p sn-server --test soak -- --ignored --nocapture`.
//! `SN_SOAK_BATCHES`, `SN_SOAK_PACE_MS` and `SN_SOAK_USERS` shrink it for a dry run of the
//! harness, which proves nothing about memory.

use std::path::Path;
use std::time::{Duration, Instant};

use sn_core::{Config, Id};

/// Batches of the soak: 600, one every `PACE`, so 600 batches span 6,060 s, past 10 lifetimes
/// of a follower cache entry (600 s).
const BATCHES: usize = 600;
const PACE: Duration = Duration::from_millis(10_100);
/// Users of the seed: the memory test's large authors (1 to 3 followed by every user from 4,
/// 10 to 269 by every 15th) over 1,000,000 users.
const USERS: i64 = 1_000_000;
/// Loads in parallel per batch.
const PARALLEL: usize = 16;
/// The plateau: the largest reading of the last third of the batches is at most this many
/// times the largest of the middle third.
const PLATEAU: f64 = 1.02;

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// This process's resident set in bytes, from `/proc/self/status`; None elsewhere.
fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib: u64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kib * 1024)
}

fn large_authors() -> Vec<i64> {
    (1..=3).chain(10..270).collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs for at least 101 minutes; started on its own on Linux"]
async fn followers_cache_soak() {
    let batches = env_or("SN_SOAK_BATCHES", BATCHES);
    let pace = Duration::from_millis(env_or(
        "SN_SOAK_PACE_MS",
        u64::try_from(PACE.as_millis()).unwrap(),
    ));
    let users = env_or("SN_SOAK_USERS", USERS);
    let Some(db) = sn_db::testing::test_db("sn-server/soak/followers_cache_soak").await else {
        return;
    };
    let seeded = Instant::now();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SET maintenance_work_mem = '512MB'; \
         INSERT INTO users (id, username, is_private, show_activity, adult_from, \
           feed_mode_default, reels_mode_default, terms_version) \
         SELECT g, 'soak' || g, false, true, current_date - 7000, 3, 3, 1 \
         FROM generate_series(1, {users}) g; \
         ALTER TABLE follows DROP CONSTRAINT follows_pkey; DROP INDEX follows_followee; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, a FROM generate_series(1, 3) a, generate_series(4, {users}) g; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, a FROM generate_series(10, 269) a, generate_series(300, {users}) g \
         WHERE (g + a) % 15 = 0; \
         ALTER TABLE follows ADD PRIMARY KEY (follower_id, followee_id); \
         CREATE INDEX follows_followee ON follows (followee_id, follower_id); \
         RESET maintenance_work_mem"
    )))
    .execute(&db.owner)
    .await
    .unwrap();
    for table in ["follows", "users"] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("VACUUM ANALYZE {table}")))
            .execute(&db.owner)
            .await
            .unwrap();
    }
    println!("SOAK seeded {users} users in {:?}", seeded.elapsed());

    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("soak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut cfg = Config::for_tests();
    cfg.storage.root = root.clone();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    // The pool of the test database holds 4 connections; the loads of a batch get their own.
    let opts = db.app.connect_options();
    let url = format!(
        "postgres://snd_app_test:snd_test@{}:{}/{}",
        opts.get_host(),
        opts.get_port(),
        db.name
    );
    let mut db_cfg = cfg.database.clone();
    db_cfg.max_connections = u32::try_from(PARALLEL).unwrap();
    let pool = sn_db::connect(&url, &db_cfg).await.unwrap();
    let built = sn_api::build(cfg, pool.clone()).await.unwrap();
    let graph = built.state.graph.clone();

    let authors = large_authors();
    let part = authors.len().div_ceil(PARALLEL);
    let mut readings: Vec<u64> = Vec::with_capacity(batches);
    let started = Instant::now();
    for batch in 0..batches {
        let due = started + pace * u32::try_from(batch).unwrap();
        tokio::time::sleep_until(due.into()).await;
        let mut set = tokio::task::JoinSet::new();
        for chunk in authors.chunks(part) {
            let (graph, chunk) = (graph.clone(), chunk.to_vec());
            set.spawn(async move {
                for a in chunk {
                    drop(graph.followers_dense(Id::from_i64(a)).await.unwrap());
                }
            });
        }
        while let Some(done) = set.join_next().await {
            done.unwrap();
        }
        let rss = resident_bytes();
        readings.push(rss.unwrap_or(0));
        println!(
            "SOAK batch={batch} t_s={:.1} rss_bytes={} cache_weight={}",
            started.elapsed().as_secs_f64(),
            rss.map_or_else(|| "unmeasured".to_owned(), |b| b.to_string()),
            graph.cached_followers_weight()
        );
    }
    let _ = built.shutdown.send(true);
    for task in built.background {
        task.await.unwrap();
    }
    drop(graph);
    drop(built.state);
    pool.close().await;
    let _ = std::fs::remove_dir_all(&root);

    if resident_bytes().is_none() {
        println!("SOAK resident memory is read from /proc; this platform has none, no verdict");
        return;
    }
    let third = readings.len() / 3;
    let middle = readings[third..2 * third]
        .iter()
        .max()
        .copied()
        .unwrap_or(0);
    let last = readings[2 * third..].iter().max().copied().unwrap_or(0);
    let ratio = last as f64 / middle.max(1) as f64;
    println!("SOAK middle_max={middle} last_max={last} ratio={ratio:.4} plateau<={PLATEAU}");
    assert!(
        ratio <= PLATEAU,
        "no plateau: the last third peaked at {last} bytes, {ratio:.4} times the middle third's {middle}"
    );
}
