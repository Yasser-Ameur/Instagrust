//! Engagements from the bus, the affinity counts ranking reads, and the purge of one user's rows
//! (DESIGN 4.2.9, 4.7.3).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use std::sync::Arc;
use std::time::Duration;

use sn_accounts::CurrentUser;
use sn_core::{Bus, EngagementKind, FeedMode, Id, Metrics, PostKind, SocialEvent, Surface};
use sn_events::{EventLog, ImpressionItem, RequestInfo, ViewReport};
use support::*;

fn item(post: Id, author: Id) -> ImpressionItem {
    ImpressionItem {
        post_id: post,
        author_id: author,
        post_kind: PostKind::Photo,
        position: 0,
        score: None,
        features: None,
    }
}

/// Issues a request to `who` and logs one page of `post` under it in `mode`.
fn served(log: &EventLog, who: &CurrentUser, mode: FeedMode, post: Id, author: Id) -> RequestInfo {
    let req = log.issue_request(who, mode.is_profiled());
    log.log_impressions(who, &req, Surface::Home, mode, "m-0", &[item(post, author)]);
    req
}

/// Only what a profiled feed page produces is stored: a like, comment, not interested, share or
/// save carrying a request id of a page profiled for the viewer, on a post that page showed.
/// Follow, profile open, report and unlike never carry a request id (their routes take none),
/// so they never come from a page and are never stored, even with one; neither is anything from
/// a non-profiled page or from no page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_engagements_from_a_profiled_page_are_stored() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let profiled = served(&log, &v, FeedMode::Ranked, post, author);
    let plain = served(&log, &v, FeedMode::Chronological, post, author);

    let bus = Bus::new(64);
    let listener = log.spawn_listener(bus.subscribe());
    let engaged = |kind, post_id, request_id| SocialEvent::Engaged {
        viewer_id: v.user_id,
        post_id,
        author_id: author,
        kind,
        request_id,
    };
    let stored = [
        EngagementKind::Like,
        EngagementKind::Comment,
        EngagementKind::NotInterested,
        EngagementKind::Share,
        EngagementKind::Save,
    ];
    let never = [
        EngagementKind::Follow,
        EngagementKind::ProfileOpen,
        EngagementKind::Report,
        EngagementKind::Unlike,
    ];
    for kind in stored.into_iter().chain(never) {
        bus.publish(engaged(kind, Some(post), Some(profiled.request_id)));
        bus.publish(engaged(kind, Some(post), Some(plain.request_id)));
        bus.publish(engaged(kind, Some(post), None));
        bus.publish(engaged(kind, None, None));
    }
    bus.publish(SocialEvent::PostGone {
        post_id: post,
        author_id: author,
    });
    drop(bus);
    tokio::time::timeout(Duration::from_secs(10), listener)
        .await
        .expect("the listener ends with the bus")
        .unwrap();
    flush(&log).await;

    type Row = (i64, Option<i64>, i64, i16, Vec<u8>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT viewer_id, post_id, author_id, kind, request_id FROM engagement_events \
         ORDER BY kind",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    let mut want: Vec<Row> = stored
        .iter()
        .map(|k| {
            (
                v.user_id.as_i64(),
                Some(post.as_i64()),
                author.as_i64(),
                *k as i16,
                profiled.request_id.to_vec(),
            )
        })
        .collect();
    want.sort_by_key(|r| r.3);
    assert_eq!(rows, want);
}

/// An engagement is stored only for a post its request id served: a like naming a post the
/// profiled page never showed, or naming no post, leaves no row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engagement_only_on_a_post_the_page_showed() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let (shown, unshown, author) = (
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
    );
    let page = served(&log, &v, FeedMode::Ranked, shown, author);
    for post in [Some(unshown), None, Some(shown)] {
        log.record_engagement(
            v.user_id,
            post,
            author,
            EngagementKind::Like,
            Some(page.request_id),
        );
    }
    flush(&log).await;
    let posts: Vec<Option<i64>> = sqlx::query_scalar("SELECT post_id FROM engagement_events")
        .fetch_all(&db.owner)
        .await
        .unwrap();
    assert_eq!(posts, vec![Some(shown.as_i64())]);
}

/// Per author counts of the viewer's likes and comments in the last 30 days, cached for the
/// viewer. Only engagements a profiled page produced are logged, so only those count: one from
/// a non-profiled page never does, and an unlike, never logged, does not take a like back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn affinity_counts() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (v, w) = (viewer(&ids, false), viewer(&ids, false));
    let (a, b) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let (post_a, post_b) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let v_page = log.issue_request(&v, true);
    log.log_impressions(
        &v,
        &v_page,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[item(post_a, a), item(post_b, b)],
    );
    let v_plain = served(&log, &v, FeedMode::Chronological, post_a, a);
    let w_page = served(&log, &w, FeedMode::Ranked, post_a, a);
    for (who, req, post, author, kind) in [
        (&v, &v_page, post_a, a, EngagementKind::Like),
        (&v, &v_page, post_a, a, EngagementKind::Like),
        (&v, &v_page, post_a, a, EngagementKind::Comment),
        (&v, &v_page, post_a, a, EngagementKind::Share),
        (&v, &v_page, post_b, b, EngagementKind::Comment),
        (&v, &v_plain, post_a, a, EngagementKind::Like),
        (&w, &w_page, post_a, a, EngagementKind::Like),
    ] {
        log.record_engagement(who.user_id, Some(post), author, kind, Some(req.request_id));
    }
    flush(&log).await;
    // A like 40 days old is outside the window.
    make_partition(&db, "engagement_events", -40).await;
    sqlx::query(
        "INSERT INTO engagement_events (ts, viewer_id, post_id, author_id, kind, request_id) \
         VALUES (now() - interval '40 days', $1, $2, $3, 1, $4)",
    )
    .bind(v.user_id.as_i64())
    .bind(post_a.as_i64())
    .bind(a.as_i64())
    .bind(v_page.request_id.to_vec())
    .execute(&db.owner)
    .await
    .unwrap();

    let got = log.affinity(v.user_id).await.unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!((got[&a].likes_30d, got[&a].comments_30d), (2, 1));
    assert_eq!((got[&b].likes_30d, got[&b].comments_30d), (0, 1));
    assert_eq!(log.affinity(w.user_id).await.unwrap()[&a].likes_30d, 1);
    assert!(
        log.affinity(ids.next_id().unwrap())
            .await
            .unwrap()
            .is_empty()
    );

    // Cached: a new like shows only after the cache entry expires.
    log.record_engagement(
        v.user_id,
        Some(post_a),
        a,
        EngagementKind::Like,
        Some(v_page.request_id),
    );
    flush(&log).await;
    let again = log.affinity(v.user_id).await.unwrap();
    assert!(Arc::ptr_eq(&got, &again), "served from the cache");
    assert_eq!(again[&a].likes_30d, 2);
}

/// Locks granted on tables, partitions included, to the backends of this database that wait for
/// a lock.
async fn tables_held_by_waiters(db: &sn_db::testing::TestDb) -> i64 {
    count(
        db,
        "SELECT count(*) FROM pg_locks g JOIN pg_class c ON c.oid = g.relation \
         WHERE g.granted AND c.relkind IN ('r', 'p') \
           AND g.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
           AND g.pid IN (SELECT l.pid FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
                         WHERE NOT l.granted AND a.datname = current_database())",
    )
    .await
}

/// A purge never stalls the flusher or the partition function. It holds the flusher's lock only
/// to drop the user's buffered rows, then deletes one partition at a time, each in its own short
/// transaction. Here the purge of a user with 40,000 rows over ten days waits on one partition a
/// reader has locked; meanwhile it holds no other table, the flusher writes another viewer's
/// page and the partition function makes a missing day. Once the reader goes, the purge ends
/// with every row of the user gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_never_stalls_the_flusher_or_the_partition_function() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (v, w) = (viewer(&ids, false), viewer(&ids, false));
    let victim = v.user_id.as_i64();
    exec(
        &db,
        &format!(
            "INSERT INTO feed_impressions SELECT now() + d * interval '1 day', decode('01', 'hex'), \
             {victim}, 1, 3, 'ranked-0', 0, g, 7, 1, 0.5, NULL \
             FROM generate_series(1, 10) d, generate_series(1, 2000) g; \
             INSERT INTO view_events SELECT now() + d * interval '1 day', decode('01', 'hex'), \
             {victim}, g, 0, 1, NULL, NULL, false \
             FROM generate_series(1, 10) d, generate_series(1, 2000) g"
        ),
    )
    .await;
    let mut missing = Vec::new();
    for t in TABLES {
        let p = partition_name(&db, t, 20).await;
        exec(&db, &format!("DROP TABLE {p}")).await;
        missing.push((t, p));
    }
    let busy = partition_name(&db, "feed_impressions", 5).await;
    let mut tx = db.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {busy} IN SHARE MODE"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();

    let purging = log.clone();
    let purge = tokio::spawn(async move { purging.purge_user(v.user_id).await });
    let waiting = async {
        while count(
            &db,
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
                 WHERE NOT l.granted AND a.datname = current_database()",
        )
        .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), waiting)
        .await
        .expect("the purge reaches the locked partition");
    assert!(
        tables_held_by_waiters(&db).await <= 1,
        "the waiting purge holds other tables"
    );

    let made = sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await;
    assert!(
        made.is_ok(),
        "the partition function during a purge: {made:?}"
    );
    for (t, p) in &missing {
        assert!(partitions(&db, t).await.contains(p), "{p} was made");
    }
    let post = ids.next_id().unwrap();
    served(&log, &w, FeedMode::Ranked, post, post);
    let flushed = tokio::time::timeout(Duration::from_secs(5), flush(&log)).await;
    assert!(flushed.is_ok(), "the flusher waited for the purge");
    let theirs = format!(
        "SELECT count(*) FROM feed_impressions WHERE viewer_id = {}",
        w.user_id.as_i64()
    );
    assert_eq!(count(&db, &theirs).await, 1);

    tx.commit().await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), purge)
        .await
        .expect("the purge ends once the reader goes")
        .unwrap()
        .unwrap();
    for t in TABLES {
        let left = format!("SELECT count(*) FROM {t} WHERE viewer_id = {victim}");
        assert_eq!(count(&db, &left).await, 0, "{t}");
    }
}

/// `purge_user` deletes every impression, view and engagement the user made, stored or still
/// buffered, and leaves other viewers' rows and the totals alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_user_deletes_their_rows() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (v, w) = (viewer(&ids, false), viewer(&ids, false));
    let (post, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let mut pages = Vec::new();
    for who in [&v, &w] {
        let req = served(&log, who, FeedMode::Ranked, post, author);
        log.record_views(
            who,
            vec![ViewReport {
                request_id: req.request_id,
                post_id: post,
                position: 0,
                dwell_ms: 10,
                watch_ms: None,
                video_duration_ms: None,
                completed: true,
            }],
        )
        .unwrap();
        log.record_engagement(
            who.user_id,
            Some(post),
            author,
            EngagementKind::Like,
            Some(req.request_id),
        );
        let plain = log.issue_request(who, false);
        let three: Vec<ImpressionItem> = (0..3)
            .map(|_| item(ids.next_id().unwrap(), author))
            .collect();
        log.log_impressions(
            who,
            &plain,
            Surface::Home,
            FeedMode::Chronological,
            "chrono-1",
            &three,
        );
        pages.push(req);
    }
    // Three more users, so the hour's cell has the 5 users a cell is written with.
    for _ in 0..3 {
        let other = viewer(&ids, false);
        served(&log, &other, FeedMode::Chronological, post, author);
    }
    flush(&log).await;
    // A row still in the buffer when the purge runs is gone too.
    log.record_engagement(
        v.user_id,
        Some(post),
        author,
        EngagementKind::Save,
        Some(pages[0].request_id),
    );

    log.purge_user(v.user_id).await.unwrap();
    flush(&log).await;
    for t in TABLES {
        let viewers: Vec<i64> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT viewer_id FROM {t}")))
                .fetch_all(&db.owner)
                .await
                .unwrap();
        assert_eq!(viewers, vec![w.user_id.as_i64()], "{t}");
    }
    let shown: i64 = totals(&db).await.iter().map(|t| t.3).sum();
    assert_eq!(
        shown, 5,
        "the totals hold no viewer and stay: 9, rounded down"
    );
}

/// Scenario t06. `purge_user` ends the user's live request ids before it drops their
/// buffered rows and deletes their partitions, so a comment and a page that arrive after the
/// purge under the user's old request id store nothing that names the user.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_ends_the_users_request_ids() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let (p1, p2, author) = (
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
    );
    let page = served(&log, &v, FeedMode::Ranked, p1, author);
    log.log_impressions(
        &v,
        &page,
        Surface::Home,
        FeedMode::Ranked,
        "m-0",
        &[item(p2, author)],
    );
    log.record_engagement(
        v.user_id,
        Some(p1),
        author,
        EngagementKind::Like,
        Some(page.request_id),
    );
    flush(&log).await;
    assert_eq!(
        count(&db, "SELECT count(*) FROM engagement_events").await,
        1,
        "a like on a post of an earlier page of the same request id is stored"
    );

    log.purge_user(v.user_id).await.unwrap();
    assert!(!log.is_profiled_request(v.user_id, &page.request_id));
    log.record_engagement(
        v.user_id,
        Some(p2),
        author,
        EngagementKind::Comment,
        Some(page.request_id),
    );
    log.log_impressions(
        &v,
        &page,
        Surface::Home,
        FeedMode::Ranked,
        "m-0",
        &[item(ids.next_id().unwrap(), author)],
    );
    flush(&log).await;
    for t in TABLES {
        let mine = format!(
            "SELECT count(*) FROM {t} WHERE viewer_id = {}",
            v.user_id.as_i64()
        );
        assert_eq!(count(&db, &mine).await, 0, "{t}");
    }
}

/// A request id lives 1 hour from its issue: a like 61 minutes after its page is not stored,
/// while one at 59 minutes is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn like_after_the_request_expired_is_not_stored() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let (p1, p2, author) = (
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
        ids.next_id().unwrap(),
    );
    let early = served(&log, &v, FeedMode::Ranked, p1, author);
    log.advance_requests(Duration::from_secs(59 * 60));
    let late = served(&log, &v, FeedMode::Ranked, p2, author);
    log.record_engagement(
        v.user_id,
        Some(p1),
        author,
        EngagementKind::Like,
        Some(early.request_id),
    );
    log.advance_requests(Duration::from_secs(2 * 60));
    log.record_engagement(
        v.user_id,
        Some(p1),
        author,
        EngagementKind::Like,
        Some(early.request_id),
    );
    log.record_engagement(
        v.user_id,
        Some(p2),
        author,
        EngagementKind::Like,
        Some(late.request_id),
    );
    flush(&log).await;
    let stored: Vec<i64> = sqlx::query_scalar("SELECT post_id FROM engagement_events ORDER BY ts")
        .fetch_all(&db.owner)
        .await
        .unwrap();
    assert_eq!(
        stored,
        vec![p1.as_i64(), p2.as_i64()],
        "only the like at 59 minutes and the one on the fresh page are stored"
    );
}

/// A request id remembers the first 1,000 posts its pages showed: a like on post 0 is stored,
/// one on the 1,001st post is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn like_past_the_post_cap_is_not_stored() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let v = viewer(&ids, false);
    let author = ids.next_id().unwrap();
    let posts: Vec<Id> = (0..1_001).map(|_| ids.next_id().unwrap()).collect();
    let req = log.issue_request(&v, true);
    for page in posts.chunks(50) {
        let items: Vec<ImpressionItem> = page.iter().map(|p| item(*p, author)).collect();
        log.log_impressions(&v, &req, Surface::Home, FeedMode::Ranked, "m-0", &items);
    }
    for post in [posts[0], posts[1_000]] {
        log.record_engagement(
            v.user_id,
            Some(post),
            author,
            EngagementKind::Like,
            Some(req.request_id),
        );
    }
    flush(&log).await;
    let stored: Vec<i64> = sqlx::query_scalar("SELECT post_id FROM engagement_events")
        .fetch_all(&db.owner)
        .await
        .unwrap();
    assert_eq!(
        stored,
        vec![posts[0].as_i64()],
        "only the like on post 0 is stored"
    );
}

/// A completed view report of `post` under `req`.
fn view(req: &RequestInfo, post: Id) -> ViewReport {
    ViewReport {
        request_id: req.request_id,
        post_id: post,
        position: 0,
        dwell_ms: 10,
        watch_ms: None,
        video_duration_ms: None,
        completed: true,
    }
}

/// The user's rows of the three tables, impressions, views and engagements.
async fn rows_of(db: &sn_db::testing::TestDb, user: Id) -> [i64; 3] {
    let mut out = [0; 3];
    for (n, t) in ["feed_impressions", "view_events", "engagement_events"]
        .iter()
        .enumerate()
    {
        out[n] = count(
            db,
            &format!(
                "SELECT count(*) FROM {t} WHERE viewer_id = {}",
                user.as_i64()
            ),
        )
        .await;
    }
    out
}

/// Scenario v02. A purge ends every request id of the user, served or not: an id
/// issued to another session of the user before the purge and served only after it stores
/// nothing, and neither does a view or like under the id that was served before the purge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_ends_ids_issued_before_it_and_served_after() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let u = viewer(&ids, false);
    let mut s2 = u.clone();
    s2.session_id = ids.next_id().unwrap();
    let (p, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    let r1 = served(&log, &u, FeedMode::Ranked, p, author);
    let r2 = log.issue_request(&s2, true);
    flush(&log).await;
    log.purge_user(u.user_id).await.unwrap();

    let q = ids.next_id().unwrap();
    log.log_impressions(
        &s2,
        &r2,
        Surface::Home,
        FeedMode::Ranked,
        "m-0",
        &[item(q, author)],
    );
    let _ = log.record_views(&s2, vec![view(&r2, q)]);
    log.record_engagement(
        u.user_id,
        Some(q),
        author,
        EngagementKind::Like,
        Some(r2.request_id),
    );
    let _ = log.record_views(&u, vec![view(&r1, p)]);
    log.record_engagement(
        u.user_id,
        Some(p),
        author,
        EngagementKind::Like,
        Some(r1.request_id),
    );
    flush(&log).await;
    assert_eq!(
        rows_of(&db, u.user_id).await,
        [0, 0, 0],
        "impressions, views, engagements"
    );
}

/// Scenario w06. For twice a request id's lifetime after a purge, the purged user is
/// remembered: an id issued after the purge stores nothing, whatever is called with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_stored_for_a_purged_user() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let u = viewer(&ids, false);
    let (p, author) = (ids.next_id().unwrap(), ids.next_id().unwrap());
    log.purge_user(u.user_id).await.unwrap();
    let r = served(&log, &u, FeedMode::Ranked, p, author);
    let _ = log.record_views(&u, vec![view(&r, p)]);
    log.record_engagement(
        u.user_id,
        Some(p),
        author,
        EngagementKind::Like,
        Some(r.request_id),
    );
    assert!(!log.is_profiled_request(u.user_id, &r.request_id));
    flush(&log).await;
    assert_eq!(
        rows_of(&db, u.user_id).await,
        [0, 0, 0],
        "impressions, views, engagements"
    );
}

/// Scenario x07, with the lock held 20 s: a flush stuck behind a lock gives up when its
/// statement reaches the 5 s timeout and keeps its rows owed, so a purge waiting for it returns
/// within about 5 s. The purged user's owed rows are dropped from the owed set and never
/// written; another user's are written by the first flush after the lock goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_waits_for_a_stuck_flush_at_most_its_statement_timeout() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (gone, stays) = (viewer(&ids, false), viewer(&ids, false));
    let author = ids.next_id().unwrap();
    for who in [&gone, &stays] {
        served(&log, who, FeedMode::Ranked, ids.next_id().unwrap(), author);
    }
    let owner = db.owner.clone();
    let (locked_tx, locked) = tokio::sync::oneshot::channel();
    let blocker = tokio::spawn(async move {
        let mut tx = owner.begin().await.unwrap();
        sqlx::query("LOCK TABLE feed_impressions IN SHARE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        locked_tx.send(()).unwrap();
        tokio::time::sleep(Duration::from_secs(20)).await;
        tx.rollback().await.unwrap();
    });
    locked.await.unwrap();
    let stuck = log.clone();
    let flush = tokio::spawn(async move {
        let started = std::time::Instant::now();
        stuck.flush_now().await;
        started.elapsed()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = std::time::Instant::now();
    log.purge_user(gone.user_id).await.unwrap();
    let purged = started.elapsed();
    let flushed = flush.await.unwrap();
    println!("purge behind a stuck flush took {purged:?}; the flush took {flushed:?}");
    assert!(purged < Duration::from_secs(7), "the purge took {purged:?}");
    assert!(
        flushed < Duration::from_secs(7),
        "the flush took {flushed:?}"
    );
    blocker.await.unwrap();
    log.flush_now().await;
    assert_eq!(rows_of(&db, gone.user_id).await, [0, 0, 0]);
    assert_eq!(rows_of(&db, stays.user_id).await, [1, 0, 0]);
}
