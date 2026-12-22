//! What the schema itself allows: the totals table holds counts and nothing else, the per-row
//! tables refuse a row without its viewer or its request id, and the application role appends
//! and reads but never updates or truncates (DESIGN 4.3.7).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use support::*;

/// `feed_totals` has exactly the hour, the surface, the mode as served and the two counts: no
/// column could hold a post, an author, a position, a time finer than the hour, a viewer or a
/// request id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn totals_table_has_only_counts() {
    let (_slot, db) = db!();
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text FROM information_schema.columns \
         WHERE table_name = 'feed_totals' ORDER BY ordinal_position",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    let want = [
        ("hour", "timestamp with time zone"),
        ("surface", "smallint"),
        ("feed_mode", "text"),
        ("impressions", "bigint"),
        ("views", "bigint"),
    ];
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(c, t)| ((*c).to_owned(), (*t).to_owned()))
        .collect();
    assert_eq!(columns, want);

    // The hour is a whole UTC hour, and the mode one of the non-profiled labels.
    for (hour, mode) in [
        ("2026-01-01 05:30:00+00", "popular"),
        ("2026-01-01 05:00:00.5+00", "popular"),
        ("2026-01-01 05:00:00+00", "ranked"),
    ] {
        let err = sqlx::query(
            "INSERT INTO feed_totals (hour, surface, feed_mode, impressions, views) \
             VALUES ($1::timestamptz, 1, $2, 1, 0)",
        )
        .bind(hour)
        .bind(mode)
        .execute(&db.app)
        .await
        .unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("23514"),
            "{hour} {mode}: {err}"
        );
    }
}

/// A per-row impression, view or engagement without a viewer or a request id is refused by the
/// table, whoever writes it: those tables hold profiled rows only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_row_tables_reject_null_viewer() {
    let (_slot, db) = db!();
    let inserts = [
        "INSERT INTO feed_impressions (ts, request_id, viewer_id, surface, feed_mode, \
         model_version, position, post_id, author_id, post_kind) \
         VALUES (now(), $1, $2, 1, 3, 'ranked-0', 0, 7, 8, 1)",
        "INSERT INTO view_events (ts, request_id, viewer_id, post_id, position, dwell_ms, completed) \
         VALUES (now(), $1, $2, 7, 0, 10, false)",
        "INSERT INTO engagement_events (ts, request_id, viewer_id, post_id, author_id, kind) \
         VALUES (now(), $1, $2, 7, 8, 1)",
    ];
    for sql in inserts {
        for (rid, viewer) in [(None, Some(5_i64)), (Some(vec![1_u8; 16]), None)] {
            let err = sqlx::query(sql)
                .bind(rid.clone())
                .bind(viewer)
                .execute(&db.app)
                .await
                .unwrap_err();
            assert_eq!(
                sqlstate(&err).as_deref(),
                Some("23502"),
                "{sql} with {rid:?}, {viewer:?}: {err}"
            );
        }
        sqlx::query(sql)
            .bind(vec![1_u8; 16])
            .bind(5_i64)
            .execute(&db.app)
            .await
            .unwrap();
    }
}

/// The application role may read and append every event table and partition, and delete only
/// from the per-row tables (`EventLog::purge_user`); it may never update or truncate, nor
/// delete totals. Partitions the function makes later get the same grants.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_role_grants() {
    let (_slot, db) = db!();
    let ahead = partition_name(&db, "view_events", 5).await;
    exec(&db, &format!("DROP TABLE {ahead}")).await;
    sqlx::query("SELECT ensure_event_partitions()")
        .execute(&db.app)
        .await
        .unwrap();
    assert!(partitions(&db, "view_events").await.contains(&ahead));

    let mut tables = vec![("feed_totals".to_owned(), false)];
    for t in TABLES {
        tables.push((t.to_owned(), true));
        for p in partitions(&db, t).await {
            tables.push((p, true));
        }
    }
    for (table, deletes) in &tables {
        for (privilege, granted) in [
            ("SELECT", true),
            ("INSERT", true),
            ("DELETE", *deletes),
            ("UPDATE", false),
            ("TRUNCATE", false),
            ("REFERENCES", false),
            ("TRIGGER", false),
        ] {
            let has: bool = sqlx::query_scalar("SELECT has_table_privilege('sn_app', $1, $2)")
                .bind(table)
                .bind(privilege)
                .fetch_one(&db.owner)
                .await
                .unwrap();
            assert_eq!(has, granted, "{table} {privilege}");
        }
    }
}
