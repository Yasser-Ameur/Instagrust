#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_precision_loss,
    reason = "a measurement fails loudly"
)]

//! Measurements of the graph's reads and its follow write at the 7,500 follow cap, ignored by
//! default; run alone, in release:
//!
//! ```text
//! SN_TEST_DATABASE_URL=... cargo test --release -p sn-graph --test measure -- --ignored --nocapture
//! ```

mod common;

use std::time::{Duration, Instant};

use common::*;
use sn_core::Id;

const FOLLOWS: i64 = 7_500;
const RUNS: usize = 200;

fn summary_ms(name: &str, mut d: Vec<Duration>) {
    d.sort_unstable();
    let at = |q: f64| d[((d.len() - 1) as f64 * q) as usize].as_secs_f64() * 1e3;
    println!(
        "{name}: p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms over {}",
        at(0.5),
        at(0.99),
        at(1.0),
        d.len()
    );
}

/// The visibility check of a home page's authors (`visible_authors` over the 7,500 followees),
/// a hidden set load of a viewer with 50 blocks and 50 mutes, a follower bitmap load of an
/// author with 7,500 followers, and a follow and unfollow of a viewer at 7,499 followees.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement: run by hand with --ignored"]
async fn graph_at_the_follow_cap() {
    let _slot = db_slot_alone().await;
    let app = app(sn_db::db_or_skip!());
    let authors = 7_000_000_000_i64;
    bulk_users(&app, authors, FOLLOWS + 1, "author").await;
    let viewers = 7_100_000_000_i64;
    let n_viewers = i64::try_from(RUNS).unwrap();
    bulk_users(&app, viewers, n_viewers, "viewer").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT v, a FROM generate_series({viewers}, {lv}) v, \
               generate_series({authors}, {la}) a; \
             INSERT INTO blocks (blocker_id, blocked_id) \
             SELECT v, a FROM generate_series({viewers}, {lv}) v, \
               generate_series({authors}, {authors} + 49) a; \
             INSERT INTO mutes (muter_id, muted_id) \
             SELECT v, a FROM generate_series({viewers}, {lv}) v, \
               generate_series({authors} + 50, {authors} + 99) a; \
             ANALYZE",
            lv = viewers + n_viewers - 1,
            la = authors + FOLLOWS - 1,
        ),
    )
    .await;
    let author_ids: Vec<Id> = (authors..authors + FOLLOWS).map(Id::from_i64).collect();
    let viewer = Id::from_i64(viewers);

    let mut visible = Vec::new();
    for _ in 0..RUNS {
        let t = Instant::now();
        let shown = app
            .graph
            .visible_authors(Some(viewer), &author_ids)
            .await
            .unwrap();
        visible.push(t.elapsed());
        assert_eq!(shown.len(), 7_450);
    }
    summary_ms("visible_authors of 7,500 followees", visible);

    let mut hidden = Vec::new();
    for v in viewers..viewers + n_viewers {
        let t = Instant::now();
        let set = app.graph.hidden_set(Id::from_i64(v)).await.unwrap();
        hidden.push(t.elapsed());
        assert_eq!(set.len(), 100);
    }
    summary_ms("hidden_set load, 100 entries", hidden);

    let mut followers = Vec::new();
    for a in authors + 100..authors + 100 + i64::try_from(RUNS).unwrap() {
        let t = Instant::now();
        let b = app.graph.followers_dense(Id::from_i64(a)).await.unwrap();
        followers.push(t.elapsed());
        assert_eq!(b.len(), RUNS as u64);
    }
    summary_ms("followers_dense load, 200 followers", followers);

    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {viewers} AND followee_id = {}",
            authors + FOLLOWS - 1
        ),
    )
    .await;
    let me = bulk_user(viewers, "viewer");
    let mut writes = Vec::new();
    for _ in 0..RUNS {
        let t = Instant::now();
        let r = put_follow(&app.router, &me, authors + FOLLOWS).await;
        assert_eq!(r.status, 200, "{}", r.body);
        writes.push(t.elapsed());
        let r = delete_follow(&app.router, &me, authors + FOLLOWS).await;
        assert_eq!(r.status, 204);
    }
    summary_ms("follow at 7,499 followees", writes);
}
