//! Load measures, ignored by default: run with `--ignored --nocapture` to read the figures.
//! Each asserts only the bound the design promises; the figures go to the report.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use support::*;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    v.sort_unstable();
    let Some(last) = v.len().checked_sub(1) else {
        return Duration::ZERO;
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "an index into a short list of samples"
    )]
    v[(last as f64 * p) as usize]
}

/// Scenario r2: 200 commenters on one post through a pool of 16 shaped as production
/// (acquire 2 s, statement timeout 5 s), and what a pool acquire and the home feed of an
/// unrelated reader see meanwhile. The post's comment queue keeps waiting commenters off the
/// pool, so neither the acquire nor the feed waits behind them.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a load measure of about 15 s; run with --ignored --nocapture"]
async fn two_hundred_commenters_on_one_post_leave_the_pool_free() {
    let slot = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let opts = (*db.app.connect_options())
        .clone()
        .options([("statement_timeout", "5000ms")]);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .acquire_timeout(Duration::from_millis(2000))
        .connect_with(opts)
        .await
        .unwrap();
    let app = app_on(db, pool.clone(), &open_rules()).await;
    let _slot = slot;
    let mut writers = Vec::new();
    for i in 0..200 {
        writers.push(seed(&app, &format!("writer{i}")).await);
    }
    let owner = seed(&app, "hotowner").await;
    let other_author = seed(&app, "otherauthor").await;
    let hot = published(&app, &owner).await;
    published(&app, &other_author).await;
    let reader = seed(&app, "reader").await;
    follow_row(&app, &reader, &other_author).await;
    let stop = Arc::new(AtomicBool::new(false));
    let mut tasks = Vec::new();
    let t0 = Instant::now();
    for w in &writers {
        let (router, sid, stop) = (app.router.clone(), w.sid.clone(), stop.clone());
        tasks.push(tokio::spawn(async move {
            let (mut lat, mut failed) = (Vec::new(), 0_u64);
            while !stop.load(Ordering::SeqCst) {
                let a = Instant::now();
                let path = format!("/api/v1/posts/{hot}/comments");
                let body = json!({"body": "load", "request_id": null});
                let r = send(&router, request("POST", &path, Some(&body), Some(&sid))).await;
                if r.status == 201 {
                    lat.push(a.elapsed());
                } else {
                    failed += 1;
                }
            }
            (lat, failed)
        }));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (mut acquire, mut feed) = (Vec::new(), Vec::new());
    while t0.elapsed() < Duration::from_secs(10) {
        let a = Instant::now();
        drop(pool.acquire().await.expect("a pool acquire within 2 s"));
        acquire.push(a.elapsed());
        let a = Instant::now();
        assert_eq!(home(&app, &reader, 20, None).await.status, 200);
        feed.push(a.elapsed());
    }
    stop.store(true, Ordering::SeqCst);
    let (mut lat, mut failed) = (Vec::new(), 0);
    for t in tasks {
        let (l, f) = t.await.unwrap();
        lat.extend(l);
        failed += f;
    }
    let secs = t0.elapsed().as_secs_f64();
    #[allow(clippy::cast_precision_loss, reason = "a rate printed for the report")]
    let rate = lat.len() as f64 / secs;
    println!(
        "LOAD 200 commenters on one post, pool 16: {rate:.1} comments/s, comment p50 {:.0} ms \
         p99 {:.0} ms, {failed} failed; pool acquire p50 {:.1} ms max {:.1} ms over {} \
         acquires; home feed p50 {:.0} ms max {:.0} ms",
        ms(pct(&mut lat, 0.5)),
        ms(pct(&mut lat, 0.99)),
        ms(pct(&mut acquire, 0.5)),
        ms(pct(&mut acquire, 1.0)),
        acquire.len(),
        ms(pct(&mut feed, 0.5)),
        ms(pct(&mut feed, 1.0)),
    );
    assert_eq!(failed, 0, "every comment answered 201");
}
