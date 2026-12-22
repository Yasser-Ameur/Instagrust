//! The daily partitions of the three per-row event tables, and the function that keeps them
//! (DESIGN 4.3.7).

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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use sqlx::Connection;
use support::*;

/// The migration leaves a partition for every UTC day from today to 31 days ahead in each table,
/// with its indexes, and the application role may call the partition function but nobody else
/// may.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partitions_exist_after_migration() {
    let (_slot, db) = db!();
    drop_days_before_today(&db).await;
    for t in TABLES {
        let have = partitions(&db, t).await;
        assert_eq!(have.len(), 32, "{t}: {have:?}");
        for offset in 0..=31 {
            let p = partition_name(&db, t, offset).await;
            assert!(have.contains(&p), "{t}: {p} missing from {have:?}");
        }
        let p = partition_name(&db, t, 0).await;
        let indexes = count(
            &db,
            &format!("SELECT count(*) FROM pg_indexes WHERE tablename = '{p}'"),
        )
        .await;
        assert_eq!(indexes, 3, "{p} indexes: time, request id and viewer");
        let viewer = count(
            &db,
            &format!(
                "SELECT count(*) FROM pg_indexes WHERE tablename = '{p}' \
                 AND indexdef LIKE '%(viewer_id, ts)'"
            ),
        )
        .await;
        assert_eq!(
            viewer, 1,
            "{p} has the viewer index purge_user deletes through"
        );
    }
    let grants = count(
        &db,
        "SELECT count(*) FROM pg_proc p, aclexplode(p.proacl) a \
         WHERE p.proname = 'ensure_event_partitions' AND a.privilege_type = 'EXECUTE' \
           AND a.grantee = (SELECT oid FROM pg_roles WHERE rolname = 'sn_app')",
    )
    .await;
    assert_eq!(
        grants, 1,
        "the application role may call the partition function"
    );
    let public = count(
        &db,
        "SELECT count(*) FROM pg_proc p, aclexplode(p.proacl) a \
         WHERE p.proname = 'ensure_event_partitions' AND a.grantee = 0",
    )
    .await;
    assert_eq!(public, 0, "PUBLIC may not call the partition function");
}

/// The function takes no argument, so no caller chooses a date, a horizon or a retention; a
/// call with the old arguments finds no function.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partition_function_takes_no_arguments() {
    let (_slot, db) = db!();
    let signatures: Vec<i16> = sqlx::query_scalar(
        "SELECT pronargs FROM pg_proc WHERE proname = 'ensure_event_partitions'",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    assert_eq!(signatures, vec![0], "one function, with no argument");
    let err = sqlx::query("SELECT ensure_event_partitions(current_date, 40, 0)")
        .execute(&db.app)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err).as_deref(), Some("42883"), "{err}");
}

/// Called as the application role, the function makes every missing day up to 31 days ahead,
/// drops partitions older than 90 days, keeping the one exactly 90 days old, and deletes totals
/// older than 90 days.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partitions_created_and_dropped() {
    let (_slot, db) = db!();
    drop_days_before_today(&db).await;
    for t in TABLES {
        make_partition(&db, t, -91).await;
        make_partition(&db, t, -90).await;
        let ahead = partition_name(&db, t, 7).await;
        exec(&db, &format!("DROP TABLE {ahead}")).await;
    }
    let old = utc_day(&db, -91, "YYYY-MM-DD").await;
    let kept = utc_day(&db, -89, "YYYY-MM-DD").await;
    exec(
        &db,
        &format!(
            "INSERT INTO feed_totals (hour, surface, feed_mode, impressions, views) VALUES \
             ('{old} 05:00:00+00', 1, 'popular', 3, 1), ('{kept} 05:00:00+00', 1, 'popular', 2, 0)"
        ),
    )
    .await;

    sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await
        .unwrap();
    for t in TABLES {
        let have = partitions(&db, t).await;
        for offset in 0..=31 {
            let p = partition_name(&db, t, offset).await;
            assert!(have.contains(&p), "{t}: {p} missing from {have:?}");
        }
        let past = partition_name(&db, t, -91).await;
        assert!(!have.contains(&past), "{past} is past the retention");
        let kept = partition_name(&db, t, -90).await;
        assert!(have.contains(&kept), "{kept} is inside the retention");
        assert_eq!(have.len(), 33, "{t}: {have:?}");
    }
    let left: Vec<i64> = sqlx::query_scalar("SELECT impressions FROM feed_totals")
        .fetch_all(&db.owner)
        .await
        .unwrap();
    assert_eq!(left, vec![2], "totals older than 90 days are deleted");
    // The partitions the application role made are usable by it.
    sqlx::query(
        "INSERT INTO engagement_events (ts, viewer_id, post_id, author_id, kind, request_id) \
         VALUES (now() + interval '6 days', 1, 2, 3, 1, '\\x00')",
    )
    .execute(&db.app)
    .await
    .unwrap();
}

/// The bounds and names of the partitions the function makes are UTC days, whatever the time
/// zone of the session that calls it: a session 14 hours ahead of UTC and one 12 hours behind
/// both get partitions that start at UTC midnight of the day their name says, from today's UTC
/// date on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partition_dates_are_utc() {
    let (_slot, db) = db!();
    for zone in ["Etc/GMT-14", "Etc/GMT+12", "Europe/Paris"] {
        for t in TABLES {
            for p in partitions(&db, t).await {
                exec(&db, &format!("DROP TABLE {p}")).await;
            }
        }
        let mut conn = db.app.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET TimeZone = '{zone}'")))
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("SELECT ensure_event_partitions()")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("RESET TimeZone")
            .execute(&mut *conn)
            .await
            .unwrap();
        drop(conn);

        for t in TABLES {
            let have = partitions(&db, t).await;
            let first = partition_name(&db, t, 0).await;
            assert_eq!(
                have.first(),
                Some(&first),
                "{zone}: {t} starts today in UTC"
            );
            assert_eq!(have.len(), 32, "{zone}: {t}");
        }
        let mut owner = db.owner.acquire().await.unwrap();
        sqlx::query("SET TimeZone = 'UTC'")
            .execute(&mut *owner)
            .await
            .unwrap();
        let bounds: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.relname::text, pg_get_expr(c.relpartbound, c.oid) FROM pg_inherits i \
             JOIN pg_class c ON c.oid = i.inhrelid JOIN pg_class pc ON pc.oid = i.inhparent \
             WHERE pc.relname IN ('feed_impressions', 'view_events', 'engagement_events')",
        )
        .fetch_all(&mut *owner)
        .await
        .unwrap();
        sqlx::query("RESET TimeZone")
            .execute(&mut *owner)
            .await
            .unwrap();
        drop(owner);
        assert_eq!(bounds.len(), 96);
        for (name, bound) in bounds {
            let day = &name[name.len() - 8..];
            let start = format!(
                "FOR VALUES FROM ('{}-{}-{} 00:00:00+00')",
                &day[..4],
                &day[4..6],
                &day[6..]
            );
            assert!(bound.starts_with(&start), "{zone}: {name} is {bound}");
        }
        // Rows on both sides of each UTC midnight from today to 3 days ahead land in the
        // partition named for their UTC day, inserted from a session in that zone.
        let mut conn = db.app.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET TimeZone = '{zone}'")))
            .execute(&mut *conn)
            .await
            .unwrap();
        for offset in 0..3 {
            let day = utc_day(&db, offset, "YYYY-MM-DD").await;
            let next = utc_day(&db, offset + 1, "YYYY-MM-DD").await;
            for (at, part) in [
                (format!("{day} 23:30:00+00"), offset),
                (format!("{next} 00:30:00+00"), offset + 1),
            ] {
                let landed: String = sqlx::query_scalar(
                    "INSERT INTO view_events (ts, request_id, viewer_id, post_id, position, \
                     dwell_ms, completed) VALUES ($1::timestamptz, '\\x00', 1, 2, 0, 0, false) \
                     RETURNING tableoid::regclass::text",
                )
                .bind(&at)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
                let want = partition_name(&db, "view_events", part).await;
                assert_eq!(landed, want, "{zone}: a row at {at}");
            }
        }
        drop(conn);
        exec(&db, "DELETE FROM view_events").await;
    }
}

/// Creating a partition needs a lock on its parent table. Behind a reader holding that table,
/// the call fails within its own 1 s lock timeout (well under 10 s) instead of queueing the
/// flusher's inserts behind it for as long as the reader runs, and the next call, once the reader
/// is gone, does the work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partition_function_fails_fast_on_a_lock() {
    let (_slot, db) = db!();
    let ahead = partition_name(&db, "view_events", 3).await;
    exec(&db, &format!("DROP TABLE {ahead}")).await;
    let mut reader = db.owner.acquire().await.unwrap();
    let mut tx = reader.begin().await.unwrap();
    sqlx::query("SELECT count(*) FROM view_events")
        .execute(&mut *tx)
        .await
        .unwrap();

    let started = std::time::Instant::now();
    let call = tokio::time::timeout(
        Duration::from_secs(15),
        sqlx::query("SELECT ensure_event_partitions()").execute(&db.app),
    )
    .await;
    let Ok(result) = call else {
        panic!("the function queued behind the reader for 15 s");
    };
    let err = result.unwrap_err();
    assert_eq!(sqlstate(&err).as_deref(), Some("55P03"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10));

    tx.commit().await.unwrap();
    drop(reader);
    sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await
        .unwrap();
    assert!(partitions(&db, "view_events").await.contains(&ahead));
}

/// A reader on one expired partition never stops the days ahead from being made: every drop
/// runs on its own, and one that cannot get its lock is left for a later
/// run while the rest of the call commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_partition_in_use_does_not_stop_creation() {
    let (_slot, db) = db!();
    make_partition(&db, "view_events", -100).await;
    make_partition(&db, "feed_impressions", -100).await;
    let busy = partition_name(&db, "view_events", -100).await;
    let free = partition_name(&db, "feed_impressions", -100).await;
    let mut ahead = Vec::new();
    for t in TABLES {
        let p = partition_name(&db, t, 3).await;
        exec(&db, &format!("DROP TABLE {p}")).await;
        ahead.push((t, p));
    }
    let mut reader = db.owner.acquire().await.unwrap();
    let mut tx = reader.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {busy}")))
        .execute(&mut *tx)
        .await
        .unwrap();

    sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await
        .unwrap();
    for (t, p) in &ahead {
        assert!(partitions(&db, t).await.contains(p), "{p} was made");
    }
    assert!(
        partitions(&db, "view_events").await.contains(&busy),
        "{busy} is in use"
    );
    assert!(
        !partitions(&db, "feed_impressions").await.contains(&free),
        "{free} was dropped"
    );

    tx.commit().await.unwrap();
    drop(reader);
    sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await
        .unwrap();
    assert!(!partitions(&db, "view_events").await.contains(&busy));
}

/// The `events.partitions` job makes the days ahead and drops what is past 90 days, as the
/// daily run does (DESIGN 4.11).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partitions_job_runs() {
    let (_slot, db) = db!();
    for t in TABLES {
        make_partition(&db, t, -91).await;
        let ahead = partition_name(&db, t, 3).await;
        exec(&db, &format!("DROP TABLE {ahead}")).await;
    }
    let log = sn_events::EventLog::new(db.app.clone(), &feed_cfg(), sn_core::Metrics::new());
    let handlers = log.handlers();
    assert_eq!(handlers.len(), 1);
    let job = &handlers[0];
    assert_eq!(job.kind(), "events.partitions");
    assert_eq!(job.lease(), std::time::Duration::from_secs(300));
    assert_eq!((job.concurrency(), job.per_owner()), (1, i64::MAX));
    job.run(&claimed_job()).await.unwrap();
    for t in TABLES {
        let have = partitions(&db, t).await;
        for offset in 0..=31 {
            let p = partition_name(&db, t, offset).await;
            assert!(have.contains(&p), "{t}: {p} missing from {have:?}");
        }
        let old = partition_name(&db, t, -91).await;
        assert!(!have.contains(&old), "{old} is past the retention");
    }
}

/// No call of the application role can shorten the retention or keep a partition past the
/// horizon: repeated calls from sessions in different time zones keep every day from 90 days
/// back, and a partition dated past 31 days ahead, as a far-date call of the old function left,
/// is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_role_cannot_shorten_retention_or_extend_horizon() {
    let (_slot, db) = db!();
    drop_days_before_today(&db).await;
    for t in TABLES {
        for offset in [-90, -45, -1, 40, 400] {
            make_partition(&db, t, offset).await;
        }
    }
    for zone in ["UTC", "Etc/GMT-14", "Etc/GMT+12", "Europe/Paris"] {
        let mut conn = db.app.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET TimeZone = '{zone}'")))
            .execute(&mut *conn)
            .await
            .unwrap();
        for _ in 0..3 {
            sqlx::query("SELECT ensure_event_partitions()")
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("RESET TimeZone")
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    for t in TABLES {
        let have = partitions(&db, t).await;
        for offset in [-90, -45, -1] {
            let p = partition_name(&db, t, offset).await;
            assert!(
                have.contains(&p),
                "{t}: {p} was dropped inside the retention"
            );
        }
        for offset in [40, 400] {
            let p = partition_name(&db, t, offset).await;
            assert!(!have.contains(&p), "{t}: {p} is past the horizon");
        }
        assert_eq!(have.len(), 35, "{t}: {have:?}");
    }
}

/// A migration set whose only migration records each call of `ensure_event_partitions()`.
static STEP8: sqlx::migrate::Migrator = sqlx::migrate!("tests/fixtures/step8_migrations");

/// A new test database calls the partition function once (DESIGN 6.5, step 8), because its
/// template may be days old and lack the partitions of today.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_test_database_calls_the_partition_function() {
    let _slot = support::db_slot().await;
    let Some(db) = sn_db::testing::test_db_with(module_path!(), &STEP8).await else {
        return;
    };
    assert_eq!(count(&db, "SELECT count(*) FROM step8_calls").await, 1);
}

/// An object of the owner's that depends on an expired partition makes its drop fail with an
/// error other than a lock. The drop is skipped with a warning and the days ahead are still
/// made; the function returns how many expired partitions it could not drop, and the
/// `events.partitions` job counts them in `sn_events_partition_drops_skipped_total`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_partition_that_cannot_be_dropped_is_reported() {
    let (_slot, db) = db!();
    make_partition(&db, "view_events", -100).await;
    let kept = partition_name(&db, "view_events", -100).await;
    exec(
        &db,
        &format!("CREATE VIEW kept_view AS SELECT * FROM {kept}"),
    )
    .await;
    let drop_ahead = || async {
        let mut ahead = Vec::new();
        for t in TABLES {
            let p = partition_name(&db, t, 3).await;
            exec(&db, &format!("DROP TABLE {p}")).await;
            ahead.push((t, p));
        }
        ahead
    };

    let ahead = drop_ahead().await;
    let skipped: Option<i32> = sqlx::query_scalar("SELECT ensure_event_partitions()")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(skipped, Some(1), "one expired partition was not dropped");
    for (t, p) in &ahead {
        assert!(partitions(&db, t).await.contains(p), "{p} was made");
    }
    assert!(partitions(&db, "view_events").await.contains(&kept));

    let ahead = drop_ahead().await;
    let metrics = sn_core::Metrics::new();
    let log = sn_events::EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    log.handlers()[0].run(&claimed_job()).await.unwrap();
    for (t, p) in &ahead {
        assert!(
            partitions(&db, t).await.contains(p),
            "{p} was made by the job"
        );
    }
    assert!(
        metrics
            .render()
            .lines()
            .any(|l| l == "sn_events_partition_drops_skipped_total 1"),
        "{}",
        metrics.render()
    );
}

fn claimed_job() -> sn_jobs::ClaimedJob {
    sn_jobs::ClaimedJob {
        id: id(1),
        kind: "events.partitions".to_owned(),
        payload: serde_json::json!({}),
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    }
}

/// Scenario w07. The flusher's repair counts the expired partitions it could not
/// drop in `sn_events_partition_drops_skipped_total`, as the job does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flusher_repair_counts_skipped_drops() {
    let (_slot, db) = db!();
    make_partition(&db, "view_events", -100).await;
    let kept = partition_name(&db, "view_events", -100).await;
    exec(
        &db,
        &format!("CREATE VIEW kept_view AS SELECT * FROM {kept}"),
    )
    .await;
    for t in TABLES {
        let today = partition_name(&db, t, 0).await;
        exec(&db, &format!("DROP TABLE {today}")).await;
    }
    let metrics = sn_core::Metrics::new();
    let log = sn_events::EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let ids = ids();
    let v = viewer(&ids, false);
    let req = log.issue_request(&v, true);
    log.log_impressions(
        &v,
        &req,
        sn_core::Surface::Home,
        sn_core::FeedMode::Ranked,
        "ranked-0",
        &[sn_events::ImpressionItem {
            post_id: ids.next_id().unwrap(),
            author_id: ids.next_id().unwrap(),
            post_kind: sn_core::PostKind::Photo,
            position: 0,
            score: None,
            features: None,
        }],
    );
    log.flush_now().await;
    assert_eq!(count(&db, "SELECT count(*) FROM feed_impressions").await, 1);
    assert!(
        metrics
            .render()
            .lines()
            .any(|l| l == "sn_events_partition_drops_skipped_total 1"),
        "{}",
        metrics.render()
    );
}

/// Scenario w03, with 8 expired partitions each held by a reader. Each drop that
/// waits out its 1 s lock timeout keeps inserts into the parent waiting, so a call tries no more
/// drops after two have had to wait: it returns in about 2 s, not 8, reports all 8 as not
/// dropped, and the next call after the readers leave drops them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_expired_partitions_wait_at_most_twice() {
    let (_slot, db) = db!();
    let mut readers = Vec::new();
    for k in 0..8 {
        make_partition(&db, "engagement_events", -100 - k).await;
        let p = partition_name(&db, "engagement_events", -100 - k).await;
        let mut c = db.owner.acquire().await.unwrap().detach();
        sqlx::query("BEGIN").execute(&mut c).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {p}")))
            .execute(&mut c)
            .await
            .unwrap();
        readers.push(c);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let worst = Arc::new(AtomicU64::new(0));
    let inserting = {
        let (app, stop, worst) = (db.app.clone(), stop.clone(), worst.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                let t = std::time::Instant::now();
                sqlx::query(
                    "INSERT INTO engagement_events (ts, viewer_id, post_id, author_id, kind, \
                     request_id) VALUES (now(), 1, 1, 1, 1, '\\x01')",
                )
                .execute(&app)
                .await
                .unwrap();
                worst.fetch_max(
                    u64::try_from(t.elapsed().as_millis()).unwrap(),
                    Ordering::Relaxed,
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let skipped: Option<i32> = sqlx::query_scalar("SELECT ensure_event_partitions()")
        .fetch_one(&db.app)
        .await
        .unwrap();
    let took = started.elapsed();
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.store(true, Ordering::Relaxed);
    inserting.await.unwrap();
    let worst = worst.load(Ordering::Relaxed);
    println!("8 held partitions: the call took {took:?}, the worst insert {worst} ms");
    assert_eq!(
        skipped,
        Some(8),
        "every held partition is left for the next call"
    );
    assert!(took < Duration::from_secs(4), "the call took {took:?}");
    assert!(worst < 3_000, "an insert into the parent waited {worst} ms");

    for mut c in readers {
        sqlx::query("ROLLBACK").execute(&mut c).await.unwrap();
    }
    let skipped: Option<i32> = sqlx::query_scalar("SELECT ensure_event_partitions()")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(skipped, Some(0));
    for k in 0..8 {
        let p = partition_name(&db, "engagement_events", -100 - k).await;
        assert!(!partitions(&db, "engagement_events").await.contains(&p));
    }
}

/// Scenario x05: two held expired partitions never starve the free ones. With 8 expired
/// partitions, two of them in the middle of the walk held by readers, one call drops the six
/// free ones and counts the two held as not dropped: at most two drops wait out their lock, and
/// every other one is tried without waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_partitions_never_starve_free_ones() {
    let (_slot, db) = db!();
    let mut names = Vec::new();
    for k in 0..8 {
        make_partition(&db, "engagement_events", -100 - k).await;
        names.push(partition_name(&db, "engagement_events", -100 - k).await);
    }
    let mut readers = Vec::new();
    for p in &names[4..6] {
        let mut c = db.owner.acquire().await.unwrap().detach();
        sqlx::query("BEGIN").execute(&mut c).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {p}")))
            .execute(&mut c)
            .await
            .unwrap();
        readers.push(c);
    }
    let started = std::time::Instant::now();
    let skipped: Option<i32> = sqlx::query_scalar("SELECT ensure_event_partitions()")
        .fetch_one(&db.app)
        .await
        .unwrap();
    let took = started.elapsed();
    let left = partitions(&db, "engagement_events").await;
    let kept: Vec<&String> = names.iter().filter(|p| left.contains(p)).collect();
    assert_eq!(
        kept,
        vec![&names[4], &names[5]],
        "only the held partitions stay"
    );
    assert_eq!(skipped, Some(2));
    assert!(
        took < Duration::from_millis(3_500),
        "the call took {took:?}"
    );
    for mut c in readers {
        sqlx::query("ROLLBACK").execute(&mut c).await.unwrap();
    }
}
