//! The publish lock under load, on a pool of 16 connections as production sizes it: a held lock
//! must leave the reads their connections whatever the number of publishers, and ordinary
//! contention must not turn into refusals.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use support::*;

const POOL: u32 = 16;

/// The app on a pool of 16, with `n` authors who each follow nobody, and a viewer following the
/// first author, who has one published post.
async fn load_app(n: usize) -> Option<(Arc<App>, Vec<User>, User, i64)> {
    let db = sn_db::testing::test_db(module_path!()).await?;
    let pool = app_pool(&db, POOL).await;
    let app = Arc::new(app_on(db, pool, &open_rules()).await);
    let mut authors = Vec::new();
    for i in 0..n {
        authors.push(seed(&app, &format!("writer{i}")).await);
    }
    let viewer = seed(&app, "viewer").await;
    follow_row(&app, &viewer, &authors[0]).await;
    let p = published(&app, &authors[0]).await;
    Some((app, authors, viewer, p))
}

fn pct(sorted: &[Duration], p: usize) -> Duration {
    sorted[(sorted.len() * p / 100).min(sorted.len() - 1)]
}

/// One create per author, all at once; their statuses and latencies.
async fn creates(
    app: &Arc<App>,
    authors: &[User],
) -> Vec<tokio::task::JoinHandle<(u16, Duration)>> {
    let mut media = Vec::new();
    for a in authors {
        media.push(app.media.add(a.id(), "post_image", "ready").await);
    }
    authors
        .iter()
        .zip(media)
        .map(|(a, m)| {
            let (app, a) = (app.clone(), a.clone());
            tokio::spawn(async move {
                let t = Instant::now();
                let r = create(&app, &a, &[m]).await;
                (r.status, t.elapsed())
            })
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_publish_lock_never_starves_reads() {
    let _alone = db_slot_alone().await;
    let Some((app, authors, viewer, p)) = load_app(512).await else {
        return;
    };
    for hold in [4, 6] {
        for n in [32, 128, 512] {
            let lock = hold_publish_lock(&app).await;
            let started = Instant::now();
            let writes = creates(&app, &authors[..n]).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let reads: Vec<_> = (0..32)
                .map(|i| {
                    let (app, viewer) = (app.clone(), viewer.clone());
                    tokio::spawn(async move {
                        let t = Instant::now();
                        let status = if i % 2 == 0 {
                            get(&app, &format!("/api/v1/posts/{p}"), &viewer)
                                .await
                                .status
                        } else {
                            home(&app, &viewer, 20, None).await.status
                        };
                        (status, t.elapsed())
                    })
                })
                .collect();
            let mut read_times = Vec::new();
            let mut read_codes = BTreeMap::new();
            for r in reads {
                let (status, took) = r.await.unwrap();
                *read_codes.entry(status).or_insert(0) += 1;
                read_times.push(took);
            }
            let rest = Duration::from_secs(hold).saturating_sub(started.elapsed());
            tokio::time::sleep(rest).await;
            release_locks(lock).await;
            let mut write_codes = BTreeMap::new();
            for w in writes {
                *write_codes.entry(w.await.unwrap().0).or_insert(0) += 1;
            }
            read_times.sort_unstable();
            let worst = *read_times.last().unwrap();
            eprintln!(
                "lock held {hold} s, {n} publishers: reads {read_codes:?} p50 {:?} worst {worst:?}; creates {write_codes:?}",
                pct(&read_times, 50)
            );
            assert_eq!(read_codes.get(&200), Some(&32), "{read_codes:?}");
            assert!(worst < Duration::from_millis(300), "worst read {worst:?}");
            assert!(
                write_codes.keys().all(|c| *c == 201 || *c == 503),
                "{write_codes:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ordinary_contention_refuses_no_publish() {
    let _alone = db_slot_alone().await;
    let Some((app, authors, _, _)) = load_app(128).await else {
        return;
    };
    for n in [32, 128] {
        let mut times = Vec::new();
        let mut failures = 0;
        for w in creates(&app, &authors[..n]).await {
            let (status, took) = w.await.unwrap();
            if status != 201 {
                failures += 1;
            }
            times.push(took);
        }
        times.sort_unstable();
        eprintln!(
            "{n} parallel publishers, no stall: {failures} failures, p50 {:?}, p99 {:?}",
            pct(&times, 50),
            pct(&times, 99)
        );
        assert_eq!(failures, 0);
    }
}
