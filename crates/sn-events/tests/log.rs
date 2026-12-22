//! What the event log stores, read back from the tables rather than trusted from the writer
//! (DESIGN 4.2.9, 4.3.7, ADR-46, ADR-57).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use std::sync::{Arc, Mutex};

use sn_core::{EngagementKind, ErrorCode, FeedMode, Id, Metrics, PostKind, Surface};
use sn_events::{EventLog, ImpressionItem, RequestInfo, ViewReport};
use support::*;

fn item(post: Id, author: Id, position: i16) -> ImpressionItem {
    ImpressionItem {
        post_id: post,
        author_id: author,
        post_kind: PostKind::Video,
        position,
        score: Some(1.5),
        features: Some((0..14u8).map(|i| f32::from(i) * 0.5 + 0.25).collect()),
    }
}

fn report(req: &RequestInfo, post: Id, position: i16, completed: bool) -> ViewReport {
    ViewReport {
        request_id: req.request_id,
        post_id: post,
        position,
        dwell_ms: 1200,
        watch_ms: Some(900),
        video_duration_ms: Some(2000),
        completed,
    }
}

/// An insert that finds no partition for its day makes the flusher repair the partitions once
/// and store the batch, instead of dropping it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partitions_refreshed_on_flush_failure() {
    let (_slot, db) = db!();
    for t in TABLES {
        let today = partition_name(&db, t, 0).await;
        exec(&db, &format!("DROP TABLE {today}")).await;
        assert!(!partitions(&db, t).await.contains(&today));
    }
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let v = viewer(&ids, false);
    let req = log.issue_request(&v, true);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    log.log_impressions(
        &v,
        &req,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post, author, 0)],
    );
    log.record_views(&v, vec![report(&req, post, 0, true)])
        .unwrap();
    log.record_engagement(
        v.user_id,
        Some(post),
        author,
        EngagementKind::Like,
        Some(req.request_id),
    );
    flush(&log).await;

    for t in TABLES {
        let rows = count(&db, &format!("SELECT count(*) FROM {t}")).await;
        assert_eq!(rows, 1, "{t}: the batch was stored after the repair");
        let have = partitions(&db, t).await;
        for offset in 0..=31 {
            let p = partition_name(&db, t, offset).await;
            assert!(have.contains(&p), "the repair made {p}");
        }
    }
    assert!(
        metrics.render().contains("sn_events_dropped_total 0"),
        "{}",
        metrics.render()
    );
}

/// The flusher's repair waits for a call of the partition function that is running (here, one
/// that holds the function's lock for 1.5 s) instead of giving up at once, so the batch is stored
/// once that call ends rather than dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repair_waits_for_a_running_call() {
    let (_slot, db) = db!();
    for t in TABLES {
        let today = partition_name(&db, t, 0).await;
        exec(&db, &format!("DROP TABLE {today}")).await;
    }
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let v = viewer(&ids, false);
    let req = log.issue_request(&v, true);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    log.log_impressions(
        &v,
        &req,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post, author, 0)],
    );
    let mut holder = db.owner.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(727050)")
        .execute(&mut *holder)
        .await
        .unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        holder.commit().await.unwrap();
    });
    flush(&log).await;
    release.await.unwrap();

    assert_eq!(count(&db, "SELECT count(*) FROM feed_impressions").await, 1);
    assert!(
        metrics.render().contains("sn_events_dropped_total 0"),
        "{}",
        metrics.render()
    );
}

/// A ranked page stores the viewer, the request id, the exact time and the features of its
/// impressions, and its view reports carry the same viewer and request id at their exact time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profiled_impression_has_viewer_and_features() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let req = log.issue_request(&v, true);
    assert!(req.profiled);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let it = item(post, author, 3);
    let shown_at = exact_now();
    log.set_now(Some(shown_at));
    log.log_impressions(
        &v,
        &req,
        Surface::Reels,
        FeedMode::Ranked,
        "ranked-0",
        std::slice::from_ref(&it),
    );
    assert!(log.is_profiled_request(v.user_id, &req.request_id));
    let viewed_at = shown_at + time::Duration::microseconds(2_000_001);
    log.set_now(Some(viewed_at));
    log.record_views(&v, vec![report(&req, post, 3, false)])
        .unwrap();
    flush(&log).await;

    type Impression = (
        i64,
        Vec<u8>,
        Option<Vec<f32>>,
        Option<f32>,
        i16,
        i16,
        String,
        i16,
        i64,
        i64,
        i16,
        time::OffsetDateTime,
    );
    let row: Impression = sqlx::query_as(
        "SELECT viewer_id, request_id, features, score, surface, feed_mode, model_version, position, \
         post_id, author_id, post_kind, ts FROM feed_impressions",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(row.0, v.user_id.as_i64());
    assert_eq!(row.1, req.request_id.to_vec());
    assert_eq!(row.2, it.features);
    assert_eq!(row.3, Some(1.5));
    assert_eq!(
        (row.4, row.5),
        (Surface::Reels as i16, FeedMode::Ranked as i16)
    );
    assert_eq!(row.6, "ranked-0");
    assert_eq!(
        (row.7, row.8, row.9, row.10),
        (3, post.as_i64(), author.as_i64(), PostKind::Video as i16)
    );
    assert_eq!(row.11, shown_at, "the exact time, to the microsecond");

    type View = (
        i64,
        Vec<u8>,
        i64,
        i16,
        i32,
        Option<i32>,
        Option<i32>,
        bool,
        time::OffsetDateTime,
    );
    let view: View = sqlx::query_as(
        "SELECT viewer_id, request_id, post_id, position, dwell_ms, watch_ms, video_duration_ms, \
         completed, ts FROM view_events",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(view.0, v.user_id.as_i64());
    assert_eq!(view.1, req.request_id.to_vec());
    assert_eq!(
        (view.2, view.3, view.4, view.5, view.6, view.7),
        (post.as_i64(), 3, 1200, Some(900), Some(2000), false)
    );
    assert_eq!(view.8, viewed_at, "the exact time");
}

/// The on_view hook sees every accepted report, profiled or not, at once; nothing of a refused
/// batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_view_hook_called() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let seen: Arc<Mutex<Vec<(Id, bool)>>> = Arc::default();
    let sink = seen.clone();
    log.set_on_view(Arc::new(move |post, completed| {
        sink.lock().unwrap().push((post, completed));
    }));
    let late: Arc<Mutex<Vec<(Id, bool)>>> = Arc::default();
    let late_sink = late.clone();
    log.set_on_view(Arc::new(move |post, completed| {
        late_sink.lock().unwrap().push((post, completed));
    }));

    let ids = ids();
    let v = viewer(&ids, false);
    let author = ids.next_id().unwrap();
    let (a, b, c, d) = (
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
    );
    let req = log.issue_request(&v, false);
    log.log_impressions(
        &v,
        &req,
        Surface::Home,
        FeedMode::Chronological,
        "chrono-1",
        &[item(a, author, 0), item(b, author, 1), item(d, author, 2)],
    );
    let ranked = log.issue_request(&v, true);
    log.log_impressions(
        &v,
        &ranked,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(c, author, 0)],
    );
    log.record_views(
        &v,
        vec![
            report(&req, a, 0, true),
            report(&req, b, 1, false),
            report(&ranked, c, 0, true),
        ],
    )
    .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![(a, true), (b, false), (c, true)]
    );

    // One unknown request id refuses the whole batch: no hook call, no row.
    let unknown = RequestInfo {
        request_id: [7; 16],
        profiled: false,
    };
    let err = log
        .record_views(
            &v,
            vec![report(&req, a, 0, true), report(&unknown, b, 1, true)],
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    assert_eq!(seen.lock().unwrap().len(), 3);
    assert!(late.lock().unwrap().is_empty(), "the hook is set once");

    // Four more users on the same surface and mode, so the cell has the 5 users a cell of the
    // totals is written with, viewing 7 posts: with the 2 non-profiled views below the cell holds
    // 9, written rounded down as 5, so one view too many would write 10.
    for k in 0..4 {
        let other = viewer(&ids, false);
        let page = log.issue_request(&other, false);
        let posts = [ids.next_id().unwrap(), ids.next_id().unwrap()];
        log.log_impressions(
            &other,
            &page,
            Surface::Home,
            FeedMode::Chronological,
            "chrono-1",
            &[item(posts[0], author, 0), item(posts[1], author, 1)],
        );
        let viewed = if k == 3 { 1 } else { 2 };
        log.record_views(
            &other,
            posts[..viewed]
                .iter()
                .map(|p| report(&page, *p, 0, false))
                .collect(),
        )
        .unwrap();
    }
    flush(&log).await;
    assert_eq!(count(&db, "SELECT count(*) FROM view_events").await, 1);
    let viewed: Vec<i64> = totals(&db).await.iter().map(|t| t.4).collect();
    assert_eq!(viewed, vec![5], "2 views and 7 padding");
}

/// An engagement is stored only with a request id that is profiled for the acting viewer: one
/// from a non-profiled page, an unknown id, another viewer's profiled id, a profiled request
/// whose impressions were never logged, or no id at all leaves no row. The stored one keeps
/// its exact time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engagement_request_id_only_when_profiled() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let w = viewer(&ids, false);
    let author = ids.next_id().unwrap();
    let post = ids.next_id().unwrap();
    let profiled = log.issue_request(&v, true);
    log.log_impressions(
        &v,
        &profiled,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post, author, 0)],
    );
    let plain = log.issue_request(&v, false);
    let unlogged = log.issue_request(&v, true);
    assert!(log.is_profiled_request(v.user_id, &profiled.request_id));
    assert!(!log.is_profiled_request(w.user_id, &profiled.request_id));
    assert!(!log.is_profiled_request(v.user_id, &plain.request_id));
    assert!(!log.is_profiled_request(v.user_id, &unlogged.request_id));
    assert!(!log.is_profiled_request(v.user_id, &[9; 16]));
    let engaged_at = exact_now();
    log.set_now(Some(engaged_at));
    for (who, kind, rid) in [
        (&v, EngagementKind::Like, Some(profiled.request_id)),
        (&w, EngagementKind::Like, Some(profiled.request_id)),
        (&v, EngagementKind::Comment, Some(plain.request_id)),
        (&v, EngagementKind::Save, Some(unlogged.request_id)),
        (&v, EngagementKind::Share, Some([9; 16])),
        (&v, EngagementKind::NotInterested, None),
    ] {
        log.record_engagement(who.user_id, Some(post), author, kind, rid);
    }
    flush(&log).await;
    type Row = (i64, i16, Vec<u8>, time::OffsetDateTime);
    let rows: Vec<Row> =
        sqlx::query_as("SELECT viewer_id, kind, request_id, ts FROM engagement_events")
            .fetch_all(&db.owner)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![(
            v.user_id.as_i64(),
            EngagementKind::Like as i16,
            profiled.request_id.to_vec(),
            engaged_at
        )]
    );
}

/// After the flusher's final flush the log is closed: rows and counts arriving later are
/// counted as dropped, never buffered, and a later flush writes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_after_final_flush_dropped() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let v = viewer(&ids, false);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let req = log.issue_request(&v, true);
    let plain = log.issue_request(&v, false);
    stop_flusher(&log).await;

    log.log_impressions(
        &v,
        &req,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post, author, 0)],
    );
    log.record_engagement(
        v.user_id,
        Some(post),
        author,
        EngagementKind::Like,
        Some(req.request_id),
    );
    log.log_impressions(
        &v,
        &plain,
        Surface::Home,
        FeedMode::Chronological,
        "chrono-1",
        &[item(post, author, 0)],
    );
    flush(&log).await;
    for t in TABLES {
        assert_eq!(
            count(&db, &format!("SELECT count(*) FROM {t}")).await,
            0,
            "{t}"
        );
    }
    assert_eq!(totals(&db).await, vec![]);
    let rendered = metrics.render();
    assert!(rendered.contains("sn_events_dropped_total 3"), "{rendered}");
}

/// The unlabelled `sn_events_dropped_total`.
fn dropped(metrics: &Metrics) -> i64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix("sn_events_dropped_total "))
        .map_or(0, |n| n.trim().parse().unwrap())
}

/// The log is closed before the final flush, not after it: rows pushed while the final flush is
/// writing are counted as dropped, never left in a buffer nobody flushes. Here the final flush
/// waits on a locked partition while a page of three impressions arrives, and every row ends
/// up written or counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_pushed_during_the_final_flush_are_counted() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let v = viewer(&ids, false);
    let (stop, rx) = tokio::sync::watch::channel(false);
    let flusher = log.spawn_flusher(std::time::Duration::from_secs(3600), rx);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let page = |n: i16| {
        let req = log.issue_request(&v, true);
        let items: Vec<ImpressionItem> = (0..n)
            .map(|i| item(ids.next_id().unwrap(), ids.next_id().unwrap(), i))
            .collect();
        log.log_impressions(
            &v,
            &req,
            Surface::Home,
            FeedMode::Ranked,
            "ranked-0",
            &items,
        );
    };
    page(1);
    let today = partition_name(&db, "feed_impressions", 0).await;
    let mut lock = db.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {today} IN SHARE MODE"
    )))
    .execute(&mut *lock)
    .await
    .unwrap();
    stop.send(true).unwrap();
    let waiting = async {
        while count(
            &db,
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE NOT l.granted AND a.datname = current_database()",
        )
        .await
            == 0
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), waiting)
        .await
        .expect("the final flush reaches the locked partition");
    page(3);
    lock.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), flusher)
        .await
        .expect("the flusher stops")
        .unwrap();

    let written = count(&db, "SELECT count(*) FROM feed_impressions").await;
    assert_eq!(
        written + dropped(&metrics),
        4,
        "written {written}, {}",
        metrics.render()
    );
}

/// Scenario t11. With the partition function's lock held for 20 s by another
/// session, a flush that finds no partition for its impressions, views and engagements makes at
/// most one bounded repair (10 s), not one per table, so it returns within about 10 s; a purge
/// called 1 s into that flush waits only for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_bounded_repair_per_flush() {
    let (_slot, db) = db!();
    for t in TABLES {
        let today = partition_name(&db, t, 0).await;
        exec(&db, &format!("DROP TABLE {today}")).await;
    }
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let req = log.issue_request(&v, true);
    log.log_impressions(
        &v,
        &req,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post, author, 0)],
    );
    log.record_views(&v, vec![report(&req, post, 0, true)])
        .unwrap();
    log.record_engagement(
        v.user_id,
        Some(post),
        author,
        EngagementKind::Like,
        Some(req.request_id),
    );
    let owner = db.owner.clone();
    let (held_tx, held_rx) = tokio::sync::oneshot::channel();
    let holder = tokio::spawn(async move {
        let mut tx = owner.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(727050)")
            .execute(&mut *tx)
            .await
            .unwrap();
        held_tx.send(()).unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        tx.commit().await.unwrap();
    });
    held_rx.await.unwrap();

    let flushing = log.clone();
    let started = std::time::Instant::now();
    let flush = tokio::spawn(async move {
        flushing.flush_now().await;
        started.elapsed()
    });
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let purge_started = std::time::Instant::now();
    log.purge_user(ids.next_id().unwrap()).await.unwrap();
    let purge_waited = purge_started.elapsed();
    let flush_took = flush.await.unwrap();
    assert!(
        flush_took < std::time::Duration::from_secs(14),
        "the flush took {flush_took:?}"
    );
    assert!(
        purge_waited < std::time::Duration::from_secs(14),
        "the purge waited {purge_waited:?}"
    );
    holder.await.unwrap();
}
