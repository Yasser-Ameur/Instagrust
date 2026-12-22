//! The plans of the crate's statements on realistic tables, under both plan modes: every route
//! statement and every collector statement reads through its index, also when the server or a
//! pooler forces generic plans (`plan_cache_mode = force_generic_plan`), where a parameter can no
//! longer tell the planner how few rows a statement reads.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

use sqlx::{Connection, PgConnection};

use crate::blobs::{GC_BATCH, GC_CANDIDATES_SQL, with_limit};
use crate::jobs::{
    EXPIRED_SQL, FAILED_SQL, FINISHED_SQL, START_SQL, UNATTACHED_SQL, UNREGISTERED_SQL,
};
use crate::media::{
    CLAIM_SQL, FILES_SQL, OWNED_ASSET_SQL, PURGE_ASSETS_SQL, PURGE_UPLOADS_SQL, REFUSE_SQL,
    RELEASE_SQL,
};
use crate::upload::{OPEN_COUNT_SQL, OPEN_UPLOADS_SQL, STORAGE_SQL, UPLOAD_SQL};

/// Fills the media tables: 200,000 assets of which 50,000 belong to user 1, three files each for
/// user 1's, 100,000 blob rows with one in ten at count 0, 100,000 uploads in every state.
pub(crate) async fn fill(conn: &mut PgConnection, assets: i64, of_one: i64) {
    for sql in [
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, feed_mode_default, \
         reels_mode_default, terms_version) SELECT g, 'user' || g, false, true, DATE '2000-01-01', 3, 3, 1 \
         FROM generate_series(1, 1000) g",
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, attached_at, created_at, updated_at) \
         SELECT g, CASE WHEN g <= $2 THEN 1 ELSE 2 + g % 998 END, 1, \
           CASE WHEN g % 50 = 0 THEN 0 WHEN g % 51 = 0 THEN 3 ELSE 2 END, '\\x00', \
           CASE WHEN g % 10 = 0 THEN NULL ELSE now() END, \
           now() - (g % 1000) * interval '1 minute', now() FROM generate_series(1, $1) g",
        "INSERT INTO media_files (media_id, name, blob_key, blob_ext, width, height, byte_size) \
         SELECT g, n, sha256(int8send(g * 4 + w)), 1, w, w, 1000 \
         FROM generate_series(1, $2) g, (VALUES ('img_1080', 1080), ('img_640', 640), ('img_320', 320)) f(n, w)",
        "INSERT INTO blobs (key, ext, byte_size, refcount, zero_since) \
         SELECT sha256(int8send(g)), 1, 1000, CASE WHEN g % 10 = 0 THEN 0 ELSE 1 END, \
           CASE WHEN g % 10 = 0 THEN now() - (g % 100) * interval '1 minute' END \
         FROM generate_series(1, 100000) g",
        "INSERT INTO uploads (id, owner_id, purpose, declared_size, received_size, content_type, state, \
           result_blob, result_ext, registered_at, created_at, expires_at) \
         SELECT g, 1 + g % 1000, CASE WHEN g % 3 = 0 THEN 6 ELSE 1 END, 10, 10, 'x', g % 3, \
           CASE WHEN g % 3 = 1 THEN sha256(int8send(g)) END, CASE WHEN g % 3 = 1 THEN 5 END, \
           CASE WHEN g % 6 = 1 THEN now() END, now() - (g % 1000) * interval '1 minute', \
           now() + interval '1 hour' FROM generate_series(1, 100000) g",
        "INSERT INTO user_storage (user_id) SELECT g FROM generate_series(1, 1000) g",
    ] {
        sqlx::query(sql)
            .bind(assets)
            .bind(of_one)
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    for table in [
        "users",
        "media_assets",
        "media_files",
        "blobs",
        "uploads",
        "user_storage",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {table}")))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
}

/// The plan of `sql` prepared with `types` and executed with `args`, in the current plan mode.
pub(crate) async fn plan(
    conn: &mut PgConnection,
    sql: &str,
    types: &str,
    args: &str,
) -> serde_json::Value {
    let _ = sqlx::query("DEALLOCATE p").execute(&mut *conn).await;
    sqlx::query(sqlx::AssertSqlSafe(format!("PREPARE p ({types}) AS {sql}")))
        .execute(&mut *conn)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    let mut tx = conn.begin().await.unwrap();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) EXECUTE p ({args})"
    )))
    .fetch_one(&mut *tx)
    .await
    .unwrap_or_else(|e| panic!("{sql}: {e}"));
    // EXPLAIN returns type json, whose wire form is its text.
    let text: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
    tx.rollback().await.unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Every index a plan reads and whether any node scans a table whole.
pub(crate) fn indexes(plan: &serde_json::Value, out: &mut Vec<String>, seq: &mut Vec<String>) {
    if let Some(index) = plan.get("Index Name").and_then(|v| v.as_str()) {
        out.push(index.to_owned());
    }
    if plan.get("Node Type").and_then(|v| v.as_str()) == Some("Seq Scan") {
        seq.push(plan["Relation Name"].as_str().unwrap_or("?").to_owned());
    }
    for value in [plan.get("Plan"), plan.get(0)].into_iter().flatten() {
        indexes(value, out, seq);
    }
    if let Some(children) = plan.get("Plans").and_then(|v| v.as_array()) {
        for child in children {
            indexes(child, out, seq);
        }
    }
}

#[tokio::test]
async fn hot_statements_keep_index_plans_in_both_plan_modes() {
    let Some(db) = sn_db::testing::test_db("hot_statements_keep_index_plans").await else {
        return;
    };
    let mut conn = db.owner.acquire().await.unwrap();
    fill(&mut conn, 200_000, 50_000).await;
    // User 1000 holds 2,000 more assets, 1 percent of them, the share at which an index on
    // owner_id alone lost the purge batch to the primary key in id order.
    for sql in [
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, created_at, updated_at) \
         SELECT 1000000 + g, 1000, 1, 2, '\\x00', now(), now() FROM generate_series(1, 2000) g",
        "ANALYZE media_assets",
    ] {
        sqlx::query(sql).execute(&mut *conn).await.unwrap();
    }
    let key = "'\\x0000000000000000000000000000000000000000000000000000000000000000'::bytea";
    let cases: Vec<(&str, String, &str, String, &str)> = vec![
        (
            "GET /media",
            OWNED_ASSET_SQL.to_owned(),
            "bigint, bigint",
            "77, 1".to_owned(),
            // Both keys are equalities, so either index finds the one row.
            "media_assets_pkey|media_owner",
        ),
        (
            "media files",
            FILES_SQL.to_owned(),
            "bigint[]",
            "ARRAY[77, 78]::bigint[]".to_owned(),
            "media_files_pkey",
        ),
        (
            "GET /me/storage",
            STORAGE_SQL.to_owned(),
            "bigint, timestamptz",
            "1, now()".to_owned(),
            "user_storage_pkey",
        ),
        (
            "an upload",
            UPLOAD_SQL.to_owned(),
            "bigint, timestamptz",
            "5, now()".to_owned(),
            "uploads_pkey",
        ),
        (
            "open assets",
            with_limit(OPEN_COUNT_SQL, 10),
            "bigint",
            "1".to_owned(),
            "media_owner_open",
        ),
        (
            "open uploads",
            OPEN_UPLOADS_SQL.to_owned(),
            "bigint, timestamptz",
            "1, now()".to_owned(),
            "uploads_owner_receiving",
        ),
        (
            "job start",
            START_SQL.to_owned(),
            "bigint, bigint, bigint",
            "77, 1, 1".to_owned(),
            "media_assets_pkey",
        ),
        (
            "claim",
            CLAIM_SQL.to_owned(),
            "bytea, smallint, bigint, smallint",
            format!("{key}, 5::smallint, 1, 6::smallint"),
            "uploads_unregistered_blob",
        ),
        (
            "refuse",
            REFUSE_SQL.to_owned(),
            "bytea, smallint, bigint, smallint, bigint",
            format!("{key}, 5::smallint, 1, 6::smallint, 1"),
            "uploads_unregistered_blob",
        ),
        (
            "release",
            RELEASE_SQL.to_owned(),
            "bigint, bytea, smallint",
            format!("1, {key}, 5::smallint"),
            "uploads_registered_blob",
        ),
        (
            "blob.gc",
            with_limit(GC_CANDIDATES_SQL, GC_BATCH),
            "",
            String::new(),
            "blobs_zero",
        ),
        (
            "expired uploads",
            with_limit(EXPIRED_SQL, 100),
            "timestamptz",
            "now()".to_owned(),
            "uploads_receiving",
        ),
        (
            "unregistered",
            with_limit(UNREGISTERED_SQL, 100),
            "",
            String::new(),
            "uploads_unregistered",
        ),
        (
            "unattached",
            with_limit(UNATTACHED_SQL, 100),
            "",
            String::new(),
            "media_unattached",
        ),
        (
            "failed assets after 7 days",
            with_limit(FAILED_SQL, 100),
            "",
            String::new(),
            "media_failed",
        ),
        (
            "purge batch of assets",
            PURGE_ASSETS_SQL.to_owned(),
            "bigint",
            // User 1 holds a quarter of the assets, which the primary key in id order serves as
            // well.
            "1000".to_owned(),
            "media_owner",
        ),
        (
            "purge batch of uploads",
            PURGE_UPLOADS_SQL.to_owned(),
            "bigint",
            "5".to_owned(),
            "uploads_owner",
        ),
        (
            "finished uploads",
            with_limit(FINISHED_SQL, 10_000),
            "",
            String::new(),
            "uploads_finished",
        ),
    ];
    for mode in ["auto", "force_generic_plan"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        for (what, sql, types, args, index) in &cases {
            let (types, args) = if types.is_empty() {
                ("int".to_owned(), "0".to_owned())
            } else {
                ((*types).to_owned(), args.clone())
            };
            // A statement without parameters is prepared with one unused parameter, so both modes
            // see the same text.
            let explained = plan(&mut conn, sql, &types, &args).await;
            let (mut used, mut seq) = (Vec::new(), Vec::new());
            indexes(&explained, &mut used, &mut seq);
            assert!(
                used.iter().any(|i| index.split('|').any(|one| i == one)),
                "{what} under {mode}: {used:?}\n{explained}"
            );
            assert!(
                seq.is_empty(),
                "{what} under {mode} scans {seq:?}\n{explained}"
            );
        }
    }
}
