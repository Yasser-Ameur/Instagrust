//! A flush whose statements are slow or stuck behind a lock: what it keeps, what it counts, and
//! how long a purge waits behind it (DESIGN 4.2.9, 6.2).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use std::time::{Duration, Instant};

use sn_accounts::CurrentUser;
use sn_core::{EngagementKind, FeedMode, Id, IdGen, Metrics, PostKind, Surface};
use sn_db::testing::TestDb;
use sn_events::{EventLog, ImpressionItem, ViewReport};
use support::*;

fn item(post: Id, position: usize) -> ImpressionItem {
    ImpressionItem {
        post_id: post,
        author_id: id(4242),
        post_kind: PostKind::Photo,
        position: i16::try_from(position % 1000).unwrap(),
        score: Some(0.5),
        features: None,
    }
}

fn report(request_id: [u8; 16], post: Id) -> ViewReport {
    ViewReport {
        request_id,
        post_id: post,
        position: 0,
        dwell_ms: 700,
        watch_ms: None,
        video_duration_ms: None,
        completed: false,
    }
}

/// A chronological page of 3 posts with one view: 3 impressions and 1 view counted.
fn plain_page(log: &EventLog, ids: &IdGen, who: &CurrentUser) {
    let req = log.issue_request(who, false);
    let posts: Vec<Id> = (0..3).map(|_| ids.next_id().unwrap()).collect();
    let items: Vec<ImpressionItem> = posts.iter().enumerate().map(|(i, p)| item(*p, i)).collect();
    log.log_impressions(
        who,
        &req,
        Surface::Home,
        FeedMode::Chronological,
        "m",
        &items,
    );
    log.record_views(who, vec![report(req.request_id, posts[0])])
        .unwrap();
}

/// A profiled page of `n` posts with one view and one like of its first post.
fn profiled_page(log: &EventLog, ids: &IdGen, who: &CurrentUser, n: usize) {
    let req = log.issue_request(who, true);
    let posts: Vec<Id> = (0..n).map(|_| ids.next_id().unwrap()).collect();
    let items: Vec<ImpressionItem> = posts.iter().enumerate().map(|(i, p)| item(*p, i)).collect();
    log.log_impressions(who, &req, Surface::Home, FeedMode::Ranked, "m", &items);
    log.record_views(who, vec![report(req.request_id, posts[0])])
        .unwrap();
    log.record_engagement(
        who.user_id,
        Some(posts[0]),
        id(4242),
        EngagementKind::Like,
        Some(req.request_id),
    );
}

/// Holds `table` in `mode` for `secs` from an owner connection, returning once the lock is held.
async fn hold(db: &TestDb, table: &str, mode: &str, secs: u64) -> tokio::task::JoinHandle<()> {
    let owner = db.owner.clone();
    let sql = format!("LOCK TABLE {table} IN {mode} MODE");
    let (held_tx, held) = tokio::sync::oneshot::channel();
    let holder = tokio::spawn(async move {
        let mut tx = owner.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .unwrap();
        held_tx.send(()).unwrap();
        tokio::time::sleep(Duration::from_secs(secs)).await;
        tx.rollback().await.unwrap();
    });
    held.await.unwrap();
    holder
}

/// Makes every insert into feed_impressions take `secs`.
async fn slow_impressions(db: &TestDb, secs: f64) {
    exec(
        db,
        &format!(
            "CREATE FUNCTION test_slow() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_sleep({secs}); RETURN NULL; END $$"
        ),
    )
    .await;
    exec(
        db,
        "CREATE TRIGGER test_slow AFTER INSERT ON feed_impressions \
         FOR EACH STATEMENT EXECUTE FUNCTION test_slow()",
    )
    .await;
}

/// The plain `sn_events_dropped_total`, without a reason.
fn dropped(metrics: &Metrics) -> u64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix("sn_events_dropped_total "))
        .map_or(0, |v| v.trim().parse().unwrap())
}

async fn stored(db: &TestDb) -> [i64; 3] {
    let mut n = [0; 3];
    for (k, table) in TABLES.iter().enumerate() {
        n[k] = count(db, &format!("SELECT count(*) FROM {table}")).await;
    }
    n
}

/// Scenario z01: a totals insert that times out keeps its cells, and a later flush writes
/// them once the lock is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timed_out_totals_keep_their_cells() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let h = this_hour();
    log.set_now(Some(h + minutes(5)));
    for _ in 0..5 {
        plain_page(&log, &ids, &viewer(&ids, false));
    }
    log.set_now(Some(h + minutes(61)));
    let holder = hold(&db, "feed_totals", "SHARE", 8).await;
    log.flush_now().await;
    assert!(totals(&db).await.is_empty());
    holder.await.unwrap();
    log.flush_now().await;
    let written = totals(&db).await;
    assert_eq!(written.len(), 1, "{written:?}");
    assert_eq!((written[0].3, written[0].4), (15, 5));
    assert_eq!(dropped(&metrics), 0);
}

/// Scenario z02: at stop with feed_impressions held, the views, the engagements and the cell
/// are still written, and the impressions that could not be are counted as dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stuck_table_at_stop_loses_nothing_uncounted() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let h = this_hour();
    log.set_now(Some(h + minutes(5)));
    for _ in 0..5 {
        plain_page(&log, &ids, &viewer(&ids, false));
    }
    for _ in 0..3 {
        profiled_page(&log, &ids, &viewer(&ids, false), 4);
    }
    log.set_now(Some(h + minutes(61)));
    let holder = hold(&db, "feed_impressions", "SHARE", 25).await;
    stop_flusher(&log).await;
    assert_eq!(stored(&db).await, [0, 3, 3]);
    assert_eq!(totals(&db).await.len(), 1);
    assert_eq!(dropped(&metrics), 12, "the 12 impressions are counted");
    holder.abort();
}

/// Scenario z04: a table whose every insert takes longer than the statement timeout never
/// keeps the other tables or the totals from being written.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_table_always_too_slow_never_stops_the_others() {
    let (_slot, db) = db!();
    slow_impressions(&db, 6.0).await;
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let h = this_hour();
    log.set_now(Some(h + minutes(5)));
    for _ in 0..5 {
        plain_page(&log, &ids, &viewer(&ids, false));
    }
    for _ in 0..3 {
        profiled_page(&log, &ids, &viewer(&ids, false), 4);
    }
    log.set_now(Some(h + minutes(61)));
    log.flush_now().await;
    assert_eq!(stored(&db).await, [0, 3, 3]);
    assert_eq!(totals(&db).await.len(), 1);
    stop_flusher(&log).await;
    assert_eq!(
        dropped(&metrics),
        12,
        "the 12 impressions are counted at stop"
    );
}

/// Scenario z03: a flush that keeps moving, each insert 4.5 s and so never timed out, still
/// holds the purge for no more than the flush's budget of 10 s; the chunks left stay owed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_waits_at_most_the_flush_budget() {
    let (_slot, db) = db!();
    slow_impressions(&db, 4.5).await;
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let gone = viewer(&ids, false);
    profiled_page(&log, &ids, &gone, 10);
    let stays = viewer(&ids, false);
    for _ in 0..20 {
        profiled_page(&log, &ids, &stays, 1000);
    }
    let slow = log.clone();
    let flush = tokio::spawn(async move {
        let started = Instant::now();
        slow.flush_now().await;
        started.elapsed()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    log.purge_user(gone.user_id).await.unwrap();
    let purged = started.elapsed();
    let flushed = flush.await.unwrap();
    println!("purge behind a slow flush took {purged:?}; the flush took {flushed:?}");
    assert!(
        flushed < Duration::from_millis(11_000),
        "the flush took {flushed:?}"
    );
    assert!(
        purged < Duration::from_millis(11_000),
        "the purge took {purged:?}"
    );
}

/// The repair case: an insert that finds no partition while another call holds the partition
/// function's lock repairs only within what is left of the flush's budget, so a purge waits at
/// most about the budget there too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_wait_with_a_repair_stays_within_the_flush_budget() {
    let (_slot, db) = db!();
    let today = partition_name(&db, "feed_impressions", 0).await;
    exec(&db, &format!("DROP TABLE {today}")).await;
    let mut function = db.owner.acquire().await.unwrap().detach();
    sqlx::query("SELECT pg_advisory_lock(727050)")
        .execute(&mut function)
        .await
        .unwrap();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let gone = viewer(&ids, false);
    profiled_page(&log, &ids, &gone, 3);
    let slow = log.clone();
    let flush = tokio::spawn(async move {
        let started = Instant::now();
        slow.flush_now().await;
        started.elapsed()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    log.purge_user(gone.user_id).await.unwrap();
    let purged = started.elapsed();
    let flushed = flush.await.unwrap();
    println!("purge behind a repairing flush took {purged:?}; the flush took {flushed:?}");
    assert!(
        flushed < Duration::from_millis(11_000),
        "the flush took {flushed:?}"
    );
    assert!(
        purged < Duration::from_millis(11_000),
        "the purge took {purged:?}"
    );
    sqlx::query("SELECT pg_advisory_unlock(727050)")
        .execute(&mut function)
        .await
        .unwrap();
}
