//! Non-profiled impressions and views are stored only as counts per hour, surface and mode as
//! served, written once after the hour has ended (DESIGN 4.8.2, ADR-46, ADR-57).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use std::time::Duration;

use sn_accounts::CurrentUser;
use sn_core::{EngagementKind, FeedMode, Id, Metrics, PostKind, Surface};
use sn_events::{EventLog, ImpressionItem, RequestInfo, ViewReport};
use support::*;

/// Logs `posts` as one page for `who` under `req` and reports a view of the first `viewed`.
fn page(
    log: &EventLog,
    req: &RequestInfo,
    who: &CurrentUser,
    (surface, mode): (Surface, FeedMode),
    posts: &[Id],
    viewed: usize,
) {
    let items: Vec<ImpressionItem> = posts
        .iter()
        .enumerate()
        .map(|(i, p)| ImpressionItem {
            post_id: *p,
            author_id: Id::from_i64(42),
            post_kind: PostKind::Photo,
            position: i16::try_from(i).unwrap(),
            score: Some(0.5),
            features: Some(vec![1.0; 13]),
        })
        .collect();
    log.log_impressions(who, req, surface, mode, "model-0", &items);
    let views = posts
        .iter()
        .take(viewed)
        .enumerate()
        .map(|(i, p)| ViewReport {
            request_id: req.request_id,
            post_id: *p,
            position: i16::try_from(i).unwrap(),
            dwell_ms: 800,
            watch_ms: None,
            video_duration_ms: None,
            completed: false,
        })
        .collect();
    log.record_views(who, views).unwrap();
}

fn posts(ids: &sn_core::IdGen, n: usize) -> Vec<Id> {
    (0..n).map(|_| ids.next_id().unwrap()).collect()
}

const HOME_CHRONO: (Surface, FeedMode) = (Surface::Home, FeedMode::Chronological);

fn total(hour: time::OffsetDateTime, surface: Surface, mode: &str, imp: i64, views: i64) -> Total {
    (hour, surface as i16, mode.to_owned(), imp, views)
}

/// An inference attack, replayed: two viewers each get a chronological page in one hour,
/// view some of it and like a post from it. Afterwards no table holds a post, a position, a
/// time finer than the hour, a viewer or a request id of either page: one row of counts sums
/// both, so neither the page nor the viewer can be recovered from what is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chronological_page_leaves_nothing_to_recover() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let base = this_hour();
    let (ana, bob) = (viewer(&ids, false), viewer(&ids, false));
    let (a, b) = (posts(&ids, 5), posts(&ids, 4));

    log.set_now(Some(base + minutes(5)));
    let ana_req = log.issue_request(&ana, false);
    page(&log, &ana_req, &ana, HOME_CHRONO, &a, 3);
    log.record_engagement(
        ana.user_id,
        Some(a[0]),
        Id::from_i64(42),
        EngagementKind::Like,
        Some(ana_req.request_id),
    );
    log.set_now(Some(base + minutes(20)));
    let bob_req = log.issue_request(&bob, false);
    page(&log, &bob_req, &bob, HOME_CHRONO, &b, 1);
    // Three more users, so the cell has the 5 users a cell is written with.
    crowd(&log, &ids, base + minutes(30), HOME_CHRONO, 3, 1, 0);
    log.record_engagement(
        bob.user_id,
        Some(b[1]),
        Id::from_i64(42),
        EngagementKind::ProfileOpen,
        Some(bob_req.request_id),
    );
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;

    for t in TABLES {
        let rows = count(&db, &format!("SELECT count(*) FROM {t}")).await;
        assert_eq!(rows, 0, "{t} holds a row of a non-profiled page");
    }
    assert_eq!(
        totals(&db).await,
        vec![total(base, Surface::Home, "chronological", 10, 0)]
    );
}

/// Every way a page can end up non-profiled is counted, never stored per row: a chronological
/// page, a request issued non-profiled but presented as profiled on a ranked page, a request
/// issued profiled but served popular, and a minor's ranked page. A ranked request served
/// non-profiled is counted as `ranked_non_profiled`, never as `ranked`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_profiled_pages_leave_counts_only() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let base = this_hour();
    let adult = viewer(&ids, false);
    let minor = viewer(&ids, true);
    log.set_now(Some(base + minutes(5)));

    let plain = log.issue_request(&adult, false);
    let issued = log.issue_request(&adult, false);
    let forged = RequestInfo {
        request_id: issued.request_id,
        profiled: true,
    };
    let popular = log.issue_request(&adult, true);
    let young = log.issue_request(&minor, true);
    page(&log, &plain, &adult, HOME_CHRONO, &posts(&ids, 4), 1);
    page(
        &log,
        &forged,
        &adult,
        (Surface::Home, FeedMode::Ranked),
        &posts(&ids, 3),
        2,
    );
    page(
        &log,
        &popular,
        &adult,
        (Surface::Reels, FeedMode::Popular),
        &posts(&ids, 4),
        4,
    );
    page(
        &log,
        &young,
        &minor,
        (Surface::Home, FeedMode::Ranked),
        &posts(&ids, 1),
        1,
    );
    for (who, req) in [
        (&adult, &plain),
        (&adult, &forged),
        (&adult, &popular),
        (&minor, &young),
    ] {
        assert!(!log.is_profiled_request(who.user_id, &req.request_id));
    }
    // More users in each cell, so each has the 5 users a cell is written with.
    crowd(&log, &ids, base + minutes(6), HOME_CHRONO, 4, 1, 0);
    crowd(
        &log,
        &ids,
        base + minutes(6),
        (Surface::Home, FeedMode::Ranked),
        3,
        1,
        0,
    );
    crowd(
        &log,
        &ids,
        base + minutes(6),
        (Surface::Reels, FeedMode::Popular),
        4,
        1,
        0,
    );
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;

    for t in TABLES {
        let rows = count(&db, &format!("SELECT count(*) FROM {t}")).await;
        assert_eq!(rows, 0, "{t}");
    }
    assert_eq!(
        totals(&db).await,
        vec![
            total(base, Surface::Home, "chronological", 5, 0),
            total(base, Surface::Home, "ranked_non_profiled", 5, 0),
            total(base, Surface::Reels, "popular", 5, 0),
        ]
    );
}

/// Nothing of an hour is in the totals before the hour ends, while profiled rows of the same
/// moment are written at once; the counts arrive on the first flush after the hour, at its start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn totals_written_after_hour_ends() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let base = this_hour();
    let v = viewer(&ids, false);
    let shown = posts(&ids, 3);

    log.set_now(Some(base + minutes(5)));
    page(
        &log,
        &log.issue_request(&v, false),
        &v,
        HOME_CHRONO,
        &shown,
        3,
    );
    let ranked = log.issue_request(&v, true);
    page(
        &log,
        &ranked,
        &v,
        (Surface::Home, FeedMode::Ranked),
        &shown[..1],
        0,
    );

    crowd(&log, &ids, base + minutes(5), HOME_CHRONO, 4, 1, 0);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let flusher = log.spawn_flusher(Duration::from_millis(10), rx);
    log.set_now(Some(base + minutes(59)));
    let profiled = "SELECT count(*) FROM feed_impressions";
    for _ in 0..500 {
        if count(&db, profiled).await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        count(&db, profiled).await,
        1,
        "profiled rows are written at once"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(totals(&db).await, vec![], "the hour has not ended");

    log.set_now(Some(base + minutes(60)));
    for _ in 0..500 {
        if !totals(&db).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        totals(&db).await,
        vec![total(base, Surface::Home, "chronological", 5, 0)]
    );
    tx.send(true).unwrap();
    flusher.await.unwrap();
}

/// A stop in the middle of an hour writes none of that hour's counts and counts them as
/// dropped; they are gone, not written later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_mid_hour_writes_none() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();
    let v = viewer(&ids, false);

    log.set_now(Some(base + minutes(5)));
    page(
        &log,
        &log.issue_request(&v, false),
        &v,
        HOME_CHRONO,
        &posts(&ids, 2),
        2,
    );
    log.set_now(Some(base + minutes(30)));
    stop_flusher(&log).await;
    assert_eq!(totals(&db).await, vec![]);
    let rendered = metrics.render();
    assert!(
        rendered.contains("sn_events_dropped_total{reason=\"unfinished_hour\"} 4"),
        "{rendered}"
    );

    log.set_now(Some(base + minutes(130)));
    log.flush_now().await;
    assert_eq!(totals(&db).await, vec![]);
}

/// Logs, at `at`, one page of `posts_each` posts for each of `users` new users in `mode`, each
/// viewing the first `viewed_each` of its page.
fn crowd(
    log: &EventLog,
    ids: &sn_core::IdGen,
    at: time::OffsetDateTime,
    mode: (Surface, FeedMode),
    users: usize,
    posts_each: usize,
    viewed_each: usize,
) {
    log.set_now(Some(at));
    for _ in 0..users {
        let who = viewer(ids, false);
        let req = log.issue_request(&who, false);
        page(log, &req, &who, mode, &posts(ids, posts_each), viewed_each);
    }
}

/// `sn_events_dropped_total` unlabelled and with `reason="unfinished_hour"`, in events, and with
/// `reason="small_cell"`, in cells.
fn dropped(metrics: &Metrics) -> (i64, i64, i64) {
    let rendered = metrics.render();
    let find = |prefix: &str| {
        rendered
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .map_or(0, |n| n.trim().parse().unwrap())
    };
    (
        find("sn_events_dropped_total "),
        find(r#"sn_events_dropped_total{reason="unfinished_hour"} "#),
        find(r#"sn_events_dropped_total{reason="small_cell"} "#),
    )
}

/// A clock stepped back by up to 2 hours never reopens an hour: counts made at an earlier hour
/// than the latest one seen go to the latest one, and once an hour is written, later counts go to
/// the next hour. Each hour is written once, so no insert conflicts and nothing drops.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clock_step_back_never_reopens_an_hour() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(65), HOME_CHRONO, 2, 1, 0);
    crowd(&log, &ids, base + minutes(10), HOME_CHRONO, 3, 1, 0);
    log.set_now(Some(base + minutes(121)));
    log.flush_now().await;
    crowd(&log, &ids, base + minutes(70), HOME_CHRONO, 5, 1, 0);
    log.set_now(Some(base + minutes(181)));
    log.flush_now().await;

    assert_eq!(
        totals(&db).await,
        vec![
            total(base + minutes(60), Surface::Home, "chronological", 5, 0),
            total(base + minutes(120), Surface::Home, "chronological", 5, 0),
        ]
    );
    assert_eq!(dropped(&metrics), (0, 0, 0), "{}", metrics.render());
}

/// A cell already stored for the hour (here one the application role wrote ahead of the real
/// one) drops only itself: the other cell of the hour is written, and only the conflicting
/// cell's counts are counted as dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflicting_cell_drops_only_itself() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();
    sqlx::query(
        "INSERT INTO feed_totals (hour, surface, feed_mode, impressions, views) \
         VALUES ($1, $2, 'chronological', 1, 0)",
    )
    .bind(base)
    .bind(Surface::Home as i16)
    .execute(&db.app)
    .await
    .unwrap();

    crowd(&log, &ids, base + minutes(5), HOME_CHRONO, 5, 1, 0);
    crowd(
        &log,
        &ids,
        base + minutes(6),
        (Surface::Reels, FeedMode::Popular),
        5,
        2,
        0,
    );
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;

    assert_eq!(
        totals(&db).await,
        vec![
            total(base, Surface::Home, "chronological", 1, 0),
            total(base, Surface::Reels, "popular", 10, 0),
        ]
    );
    assert_eq!(dropped(&metrics), (5, 0, 0), "{}", metrics.render());
}

/// A count made while the clock read far ahead never becomes the hour later counts go to: once
/// the clock is back, counts go to its own hour again and are written when that hour ends. The
/// far cell waits for its hour and, at the stop, is dropped and counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn far_hour_is_not_adopted() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(
        &log,
        &ids,
        base + time::Duration::days(30),
        HOME_CHRONO,
        5,
        1,
        0,
    );
    crowd(&log, &ids, base + minutes(70), HOME_CHRONO, 5, 1, 0);
    log.set_now(Some(base + minutes(200)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![total(
            base + minutes(60),
            Surface::Home,
            "chronological",
            5,
            0
        )]
    );
    stop_flusher(&log).await;
    assert_eq!(dropped(&metrics), (0, 5, 0), "{}", metrics.render());
}

/// The third pass's case: one viewer's chronological page of 12, with 3 views, alone in a quiet
/// hour. Its cell has one user, so nothing is written, and the cell, not its 15 events, is
/// counted as dropped for a small cell, in that hour and in no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_viewers_page_alone_writes_nothing() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(7), HOME_CHRONO, 1, 12, 3);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    assert_eq!(totals(&db).await, vec![]);
    assert_eq!(dropped(&metrics), (0, 0, 1), "{}", metrics.render());
    log.set_now(Some(base + minutes(250)));
    stop_flusher(&log).await;
    assert_eq!(
        totals(&db).await,
        vec![],
        "nothing is written in a later hour"
    );
    assert_eq!(dropped(&metrics), (0, 0, 1), "{}", metrics.render());
}

/// Five users in one hour, surface and mode make a cell that is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_users_write_a_cell() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(20), HOME_CHRONO, 5, 1, 1);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![total(base, Surface::Home, "chronological", 5, 5)]
    );
    assert_eq!(dropped(&metrics), (0, 0, 0), "{}", metrics.render());
}

/// Four users are too few, however many events they make: 500 impressions from four users
/// leave no cell, and one cell is counted as dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_users_write_nothing_whatever_their_events() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(20), HOME_CHRONO, 4, 125, 0);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    assert_eq!(totals(&db).await, vec![]);
    assert_eq!(dropped(&metrics), (0, 0, 1), "{}", metrics.render());
}

/// Nothing crosses an hour: four users in one hour and four in the next leave no cell in either,
/// and the five users of the hour after make a cell holding only that hour's events.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_crosses_an_hour() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(10), HOME_CHRONO, 4, 1, 0);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    crowd(&log, &ids, base + minutes(70), HOME_CHRONO, 4, 1, 0);
    crowd(&log, &ids, base + minutes(130), HOME_CHRONO, 5, 1, 0);
    log.set_now(Some(base + minutes(181)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![total(
            base + minutes(120),
            Surface::Home,
            "chronological",
            5,
            0
        )]
    );
    assert_eq!(dropped(&metrics), (0, 0, 2), "{}", metrics.render());
}

/// THREAT-MODEL section 9 names this test: a cell under 5 distinct users is dropped whole and
/// never carried into another hour (MIN_USERS in `lib.rs`). Four
/// users in one hour and one in the next would make five if carried, and leave nothing, with
/// both cells counted as dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_small_cell_is_dropped_and_never_carried_to_the_next_hour() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(10), HOME_CHRONO, 4, 1, 0);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    crowd(&log, &ids, base + minutes(70), HOME_CHRONO, 1, 1, 0);
    log.set_now(Some(base + minutes(121)));
    log.flush_now().await;
    assert_eq!(totals(&db).await, vec![]);
    assert_eq!(dropped(&metrics), (0, 0, 2), "{}", metrics.render());
}

/// One person with five sessions is one user: their five pages leave no cell, so a quiet hour
/// never stores one person's exact activity. Four more users make the cell, which counts the
/// person once among the five.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_user_with_five_sessions_writes_nothing() {
    let (_slot, db) = db!();
    let metrics = Metrics::new();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let base = this_hour();
    let person = viewer(&ids, false);

    log.set_now(Some(base + minutes(10)));
    for _ in 0..5 {
        let mut session = person.clone();
        session.session_id = ids.next_id().unwrap();
        let req = log.issue_request(&session, false);
        page(&log, &req, &session, HOME_CHRONO, &posts(&ids, 2), 1);
    }
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    assert_eq!(totals(&db).await, vec![]);
    assert_eq!(dropped(&metrics), (0, 0, 1), "{}", metrics.render());

    for _ in 0..5 {
        let req = log.issue_request(&person, false);
        page(&log, &req, &person, HOME_CHRONO, &posts(&ids, 1), 0);
    }
    crowd(&log, &ids, base + minutes(70), HOME_CHRONO, 3, 1, 0);
    log.set_now(Some(base + minutes(121)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![],
        "the person and three others are four users"
    );
    crowd(&log, &ids, base + minutes(130), HOME_CHRONO, 4, 1, 0);
    log.set_now(Some(base + minutes(130)));
    let req = log.issue_request(&person, false);
    page(&log, &req, &person, HOME_CHRONO, &posts(&ids, 1), 0);
    log.set_now(Some(base + minutes(181)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![total(
            base + minutes(120),
            Surface::Home,
            "chronological",
            5,
            0
        )]
    );
}

/// Written counts are rounded down to a multiple of 5, impressions and views each, so taking
/// one known viewer's activity from a cell never leaves another's exact figure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn written_counts_round_down_to_fives() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let base = this_hour();

    crowd(&log, &ids, base + minutes(10), HOME_CHRONO, 5, 2, 1);
    crowd(&log, &ids, base + minutes(11), HOME_CHRONO, 1, 4, 4);
    log.set_now(Some(base + minutes(61)));
    log.flush_now().await;
    assert_eq!(
        totals(&db).await,
        vec![total(base, Surface::Home, "chronological", 10, 5)],
        "14 impressions and 9 views"
    );
}
