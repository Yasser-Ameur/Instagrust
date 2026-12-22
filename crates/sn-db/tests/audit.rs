#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

mod common;

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;

use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::Connection;

use common::{capture_logs, sqlstate};
use sn_core::{ErrorCode, Id, IdGen};
use sn_db::audit::{AuditEntry, ChainStatus, append, verify_chain};

fn entry(n: i64) -> AuditEntry {
    AuditEntry {
        actor_id: (n % 2 == 0).then(|| Id::from_i64(n)),
        action: "auth.login",
        object_type: "user",
        object_id: Id::from_i64(100 + n),
        detail: serde_json::json!({ "n": n, "ip": "127.0.0.1" }),
    }
}

/// Appends `count` rows through one connection and returns their ids in order.
async fn append_rows(pool: &PgPool, count: i64) -> Vec<Id> {
    let ids = IdGen::new(1000).unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let mut out = Vec::new();
    for n in 0..count {
        out.push(append(&mut conn, &ids, entry(n)).await.unwrap());
    }
    out
}

/// The hash of DESIGN 4.3.1 for a row with action `auth.login`, object type `user`, object id 1,
/// no actor and detail `{}`, written out here independently of the code under test.
fn layout_hash(prev: &[u8], id: i64, at_micros: i64) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(prev);
    h.update(id.to_be_bytes());
    h.update(at_micros.to_be_bytes());
    h.update(0i64.to_be_bytes());
    h.update(10u32.to_be_bytes());
    h.update(b"auth.login");
    h.update(4u32.to_be_bytes());
    h.update(b"user");
    h.update(1i64.to_be_bytes());
    h.update(2u32.to_be_bytes());
    h.update(b"{}");
    h.finalize().to_vec()
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// Inserts the first row of a chain with a correct hash, at `at_ms`, through `pool`.
async fn insert_first_row(pool: &PgPool, id: i64, at_ms: i64) -> Vec<u8> {
    try_insert_first_row(pool, id, at_ms).await.unwrap()
}

async fn try_insert_first_row(pool: &PgPool, id: i64, at_ms: i64) -> Result<Vec<u8>, sqlx::Error> {
    let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(at_ms) * 1_000_000).unwrap();
    let hash = layout_hash(&[0u8; 32], id, at_ms * 1000);
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES ($1, $2, NULL, 'auth.login', 'user', 1, '{}', $3, $4)",
    )
    .bind(id)
    .bind(at)
    .bind(vec![0u8; 32])
    .bind(&hash)
    .execute(pool)
    .await?;
    Ok(hash)
}

/// Inserts a row chained to the current last row, with a correct hash, as another server
/// process's `append` would: the minted id, or the last id plus one when that is not smaller.
/// The last row may carry an id this node's next minted id repeats, because append continues
/// from the last id whichever node minted it.
async fn insert_chained_row(pool: &PgPool, minted: i64, at_ms: i64) {
    let (last, prev): (i64, Vec<u8>) =
        sqlx::query_as("SELECT id, hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    let id = minted.max(last + 1);
    let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(at_ms) * 1_000_000).unwrap();
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES ($1, $2, NULL, 'auth.login', 'user', 1, '{}', $3, $4)",
    )
    .bind(id)
    .bind(at)
    .bind(&prev)
    .bind(layout_hash(&prev, id, at_ms * 1000))
    .execute(pool)
    .await
    .unwrap();
}

/// The audit ids in id order.
async fn stored_ids(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT id FROM audit_log ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Every row's `prev_hash` is the hash of the row with the next smaller id, so the chain order
/// (the order rows were linked in) is the id order.
async fn assert_chain_follows_ids(pool: &PgPool) {
    let unlinked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT prev_hash, lag(hash) OVER (ORDER BY id) AS before \
         FROM audit_log) r WHERE before IS NOT NULL AND before <> prev_hash",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(unlinked, 0, "rows linked out of id order");
}

/// 16 tasks append 50 rows each, tasks alternating between two id nodes as two server
/// processes would, each append inside a caller transaction or on its own connection. Returns
/// the number of failed appends and the latencies of the others.
async fn two_node_burst(pool: &PgPool, in_caller_tx: bool) -> (usize, Vec<Duration>) {
    let nodes = [
        Arc::new(IdGen::new(1).unwrap()),
        Arc::new(IdGen::new(2).unwrap()),
    ];
    let mut tasks = tokio::task::JoinSet::new();
    for t in 0..16 {
        let pool = pool.clone();
        let ids = nodes[usize::try_from(t % 2).unwrap()].clone();
        tasks.spawn(async move {
            let mut out = Vec::new();
            for n in 0..50 {
                let started = Instant::now();
                let mut conn = pool.acquire().await.unwrap();
                let result = if in_caller_tx {
                    let mut tx = conn.begin().await.unwrap();
                    let result = append(&mut tx, &ids, entry(t * 100 + n)).await;
                    if result.is_ok() {
                        tx.commit().await.unwrap();
                    } else {
                        tx.rollback().await.unwrap();
                    }
                    result
                } else {
                    append(&mut conn, &ids, entry(t * 100 + n)).await
                };
                out.push(result.map(|_| started.elapsed()));
            }
            out
        });
    }
    let mut errors = 0;
    let mut latencies = Vec::new();
    while let Some(done) = tasks.join_next().await {
        for result in done.unwrap() {
            match result {
                Ok(took) => latencies.push(took),
                Err(_) => errors += 1,
            }
        }
    }
    (errors, latencies)
}

fn report_latency(what: &str, latencies: &mut [Duration]) {
    latencies.sort();
    let at = |q: usize| latencies[(latencies.len() * q / 100).min(latencies.len() - 1)];
    eprintln!(
        "audit append latency, {what}, acquire included: p50 {} us, p99 {} us",
        at(50).as_micros(),
        at(99).as_micros()
    );
}

async fn assert_two_node_burst(pool: &PgPool, in_caller_tx: bool) {
    let (errors, mut latencies) = two_node_burst(pool, in_caller_tx).await;
    assert_eq!(errors, 0, "failed appends");
    let what = if in_caller_tx {
        "two nodes, 16 tasks x 50, caller transactions"
    } else {
        "two nodes, 16 tasks x 50, own transactions"
    };
    report_latency(what, &mut latencies);
    let ids = stored_ids(pool).await;
    assert_eq!(ids.len(), 800);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_chain_follows_ids(pool).await;
    assert_eq!(
        verify_chain(pool).await.unwrap(),
        ChainStatus::Intact { rows: 800 }
    );
}

#[tokio::test]
async fn audit_two_nodes_in_caller_transactions() {
    let db = sn_db::db_or_skip!();
    assert_two_node_burst(&db.app, true).await;
}

#[tokio::test]
async fn audit_two_nodes_own_transactions() {
    let db = sn_db::db_or_skip!();
    assert_two_node_burst(&db.app, false).await;
}

#[tokio::test]
async fn audit_node_behind_other_node() {
    let db = sn_db::db_or_skip!();
    // This node appends through `append`; the other node's clock is 500 ms ahead of it, so each
    // of its rows carries an id 500 ms ahead of what this node mints next.
    let ids = IdGen::new(1).unwrap();
    let other = IdGen::new(2).unwrap();
    let mut conn = db.app.acquire().await.unwrap();
    for n in 0..10 {
        let mut tx = conn.begin().await.unwrap();
        let appended = append(&mut tx, &ids, entry(n)).await;
        assert!(appended.is_ok(), "append {n}: {appended:?}");
        tx.commit().await.unwrap();
        let ahead = other.next_id_at(now_ms() + 500).unwrap().as_i64();
        insert_chained_row(&db.app, ahead, now_ms()).await;
    }
    let stored = stored_ids(&db.app).await;
    assert_eq!(stored.len(), 20);
    assert!(stored.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 20 }
    );
}

#[tokio::test]
async fn audit_append_after_row_59_s_ahead() {
    let db = sn_db::db_or_skip!();
    let ids = IdGen::new(1000).unwrap();
    // The database accepts a row up to 60 s ahead of its clock.
    let ahead = Id::min_at(now_ms() + 59_000).as_i64();
    insert_first_row(&db.app, ahead, now_ms()).await;
    let mut conn = db.app.acquire().await.unwrap();
    let mut expected = ahead;
    for n in 0..3 {
        let mut tx = conn.begin().await.unwrap();
        let appended =
            tokio::time::timeout(Duration::from_millis(500), append(&mut tx, &ids, entry(n))).await;
        let Ok(Ok(id)) = appended else {
            panic!("append {n} after a row 59 s ahead: {appended:?}");
        };
        tx.commit().await.unwrap();
        expected += 1;
        assert_eq!(
            id.as_i64(),
            expected,
            "append {n} continues from the last id"
        );
    }
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 4 }
    );
}

#[tokio::test]
async fn audit_row_61_s_ahead_refused() {
    let db = sn_db::db_or_skip!();
    let ahead = Id::min_at(now_ms() + 61_000).as_i64();
    let err = try_insert_first_row(&db.app, ahead, now_ms())
        .await
        .expect_err("a row 61 s ahead is refused");
    assert_eq!(sqlstate(&err).as_deref(), Some("23514"), "{err}");
}

#[tokio::test]
async fn audit_append_after_largest_id_fails_cleanly() {
    let db = sn_db::db_or_skip!();
    // The trigger refuses such a row from the application role, so the owner turns it off to
    // plant one; the next id would overflow.
    sqlx::query("ALTER TABLE audit_log DISABLE TRIGGER audit_log_refuse_future")
        .execute(&db.owner)
        .await
        .unwrap();
    insert_first_row(&db.owner, i64::MAX, now_ms()).await;
    let ids = IdGen::new(1000).unwrap();
    let mut conn = db.app.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();
    let appended = append(&mut tx, &ids, entry(0)).await;
    tx.rollback().await.unwrap();
    assert!(appended.is_err(), "{appended:?}");
    assert_eq!(stored_ids(&db.app).await, vec![i64::MAX]);
}

async fn exec(pool: &PgPool, sql: &str, id: Id) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(id.as_i64())
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn audit_hash_encoding() {
    let db = sn_db::db_or_skip!();

    // The bytes hashed for one row, field by field (DESIGN 4.3.1):
    //   prev_hash    32 bytes, all zero for the first row
    //   id           i64 big-endian                    257
    //   at           i64 big-endian, microseconds      2026-01-01T00:00:00.000001Z = 1_767_225_600_000_001
    //   actor_id     i64 big-endian, 0 when NULL       2
    //   len(action)  u32 big-endian, then UTF-8        10, "auth.login"
    //   len(type)    u32 big-endian, then UTF-8        4, "user"
    //   object_id    i64 big-endian                    3
    //   len(detail)  u32 big-endian, then UTF-8        18, {"ip":"127.0.0.1"}
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(&[0u8; 32]);
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01]);
    bytes.extend_from_slice(&[0x00, 0x06, 0x47, 0x48, 0x46, 0x20, 0x40, 0x01]);
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02]);
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x0a]);
    bytes.extend_from_slice(b"auth.login");
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x04]);
    bytes.extend_from_slice(b"user");
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03]);
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x12]);
    bytes.extend_from_slice(br#"{"ip":"127.0.0.1"}"#);
    assert_eq!(bytes.len(), 108);
    let expected = "384269d1d354b8bb2e0278443982782f86079fb4c068edc4929f3bdb9649d91c";
    let hash: Vec<u8> = Sha256::digest(&bytes).to_vec();
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, expected);

    let at = OffsetDateTime::from_unix_timestamp_nanos(1_767_225_600_000_001_000).unwrap();
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES (257, $1, 2, 'auth.login', 'user', 3, '{\"ip\":\"127.0.0.1\"}', $2, $3)",
    )
    .bind(at)
    .bind(vec![0u8; 32])
    .bind(&hash)
    .execute(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 1 }
    );

    // append chains its row to the stored hash with the same layout.
    let ids = append_rows(&db.app, 1).await;
    let prev: Vec<u8> = sqlx::query_scalar("SELECT prev_hash FROM audit_log WHERE id = $1")
        .bind(ids[0].as_i64())
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(prev, hash);
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 2 }
    );

    // One flipped bit in the stored hash is caught at that row.
    sqlx::query(
        "UPDATE audit_log SET hash = set_byte(hash, 0, get_byte(hash, 0) # 1) WHERE id = 257",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Broken {
            first_bad_id: Id::from_i64(257)
        }
    );
}

#[tokio::test]
async fn audit_append_stores_microsecond_time_and_detail_text() {
    let db = sn_db::db_or_skip!();
    let ids = append_rows(&db.app, 1).await;
    let (detail, at): (String, OffsetDateTime) =
        sqlx::query_as("SELECT detail, at FROM audit_log WHERE id = $1")
            .bind(ids[0].as_i64())
            .fetch_one(&db.app)
            .await
            .unwrap();
    assert_eq!(detail, serde_json::to_string(&entry(0).detail).unwrap());
    assert_eq!(at.nanosecond() % 1000, 0);
}

#[tokio::test]
async fn audit_chain_tamper() {
    let db = sn_db::db_or_skip!();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 0 }
    );
    let ids = append_rows(&db.app, 5).await;
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 5 }
    );
    let broken_at = |id: Id| ChainStatus::Broken { first_bad_id: id };

    // A changed field is reported at its row.
    let saved: String = sqlx::query_scalar("SELECT detail FROM audit_log WHERE id = $1")
        .bind(ids[2].as_i64())
        .fetch_one(&db.owner)
        .await
        .unwrap();
    exec(
        &db.owner,
        "UPDATE audit_log SET detail = '{}' WHERE id = $1",
        ids[2],
    )
    .await;
    assert_eq!(verify_chain(&db.app).await.unwrap(), broken_at(ids[2]));
    sqlx::query("UPDATE audit_log SET detail = $1 WHERE id = $2")
        .bind(&saved)
        .bind(ids[2].as_i64())
        .execute(&db.owner)
        .await
        .unwrap();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 5 }
    );

    // A deleted row is reported at the row after it, whose prev_hash no longer matches.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE saved AS SELECT * FROM audit_log WHERE id = {}",
        ids[2].as_i64()
    )))
    .execute(&db.owner)
    .await
    .unwrap();
    exec(&db.owner, "DELETE FROM audit_log WHERE id = $1", ids[2]).await;
    assert_eq!(verify_chain(&db.app).await.unwrap(), broken_at(ids[3]));
    sqlx::raw_sql("INSERT INTO audit_log SELECT * FROM saved; DROP TABLE saved")
        .execute(&db.owner)
        .await
        .unwrap();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 5 }
    );

    // A reordered pair (rows 1 and 2 swap ids) is reported at the first of the two.
    // The primary key is checked per row, so the swap goes through a spare id.
    for (from, to) in [
        (ids[1].as_i64(), -1),
        (ids[2].as_i64(), ids[1].as_i64()),
        (-1, ids[2].as_i64()),
    ] {
        sqlx::query("UPDATE audit_log SET id = $2 WHERE id = $1")
            .bind(from)
            .bind(to)
            .execute(&db.owner)
            .await
            .unwrap();
    }
    assert_eq!(verify_chain(&db.app).await.unwrap(), broken_at(ids[1]));
}

#[tokio::test]
async fn audit_append_only_role() {
    let db = sn_db::db_or_skip!();
    // The application pool logs in as snd_app_test, a member of sn_app.
    let member: bool = sqlx::query_scalar(
        "SELECT current_user = 'snd_app_test' AND pg_has_role(current_user, 'sn_app', 'MEMBER')",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert!(member);

    let ids = append_rows(&db.app, 2).await;
    for sql in [
        "UPDATE audit_log SET detail = '{}' WHERE id = $1",
        "DELETE FROM audit_log WHERE id = $1",
    ] {
        let err = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(ids[0].as_i64())
            .execute(&db.app)
            .await
            .unwrap_err();
        assert_eq!(sqlstate(&err).as_deref(), Some("42501"), "{sql}");
    }
    let err = sqlx::query("TRUNCATE audit_log")
        .execute(&db.app)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err).as_deref(), Some("42501"), "TRUNCATE");

    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 2 }
    );
    // Pruning goes only through the security definer function, which the role may call.
    let pruned: i64 = sqlx::query_scalar("SELECT audit_prune(now() - interval '1 day')")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(pruned, 0);
}

#[tokio::test]
async fn map_err_unique_violation_is_conflict() {
    let db = sn_db::db_or_skip!();
    let ids = append_rows(&db.app, 1).await;
    let err = sqlx::query(
        "INSERT INTO audit_log (id, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES ($1, NULL, 'auth.login', 'user', 1, '{}', '', '')",
    )
    .bind(ids[0].as_i64())
    .execute(&db.app)
    .await
    .unwrap_err();
    assert_eq!(sn_db::map_err("audit", err).code, ErrorCode::Conflict);
    assert_eq!(
        sn_db::map_err("audit", sqlx::Error::RowNotFound).code,
        ErrorCode::Internal
    );
    // An id the generator refused, carried as a database layer error: a halted generator or a
    // clock behind may serve again shortly, any other refusal is internal.
    let id_refused = |e: sn_core::IdError| sqlx::Error::Encode(Box::new(e));
    let halted = sn_db::map_err("audit", id_refused(sn_core::IdError::Halted));
    assert_eq!(halted.code, ErrorCode::Unavailable);
    // Not the database's message: the database was not the cause.
    assert_eq!(halted.message, "try again shortly");
    assert_eq!(
        sn_db::map_err(
            "audit",
            id_refused(sn_core::IdError::ClockBehind { by_ms: 5 })
        )
        .code,
        ErrorCode::Unavailable
    );
    assert_eq!(
        sn_db::map_err("audit", id_refused(sn_core::IdError::BeforeEpoch)).code,
        ErrorCode::Internal
    );
}

#[tokio::test]
async fn audit_prune_refuses_recent_rows() {
    let db = sn_db::db_or_skip!();
    append_rows(&db.app, 2).await;
    for before in ["infinity", "2999-01-01T00:00:00Z"] {
        let pruned: i64 = sqlx::query_scalar("SELECT audit_prune($1::timestamptz)")
            .bind(before)
            .fetch_one(&db.app)
            .await
            .unwrap();
        assert_eq!(pruned, 0, "audit_prune('{before}') as the application role");
    }

    // A row older than the 3 year retention goes.
    insert_first_row(&db.owner, 5, now_ms() - 4 * 366 * 24 * 3600 * 1000).await;
    let pruned: i64 = sqlx::query_scalar("SELECT audit_prune('infinity')")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(pruned, 1);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(left, 2);
}

#[tokio::test]
async fn audit_append_failure_releases_lock() {
    let db = sn_db::db_or_skip!();
    let ids = IdGen::new(1000).unwrap();
    // The INSERT of this action fails a check constraint, after append took the lock.
    sqlx::query("ALTER TABLE audit_log ADD CONSTRAINT refuse_probe CHECK (action <> 'probe.fail')")
        .execute(&db.owner)
        .await
        .unwrap();
    let mut failing = entry(0);
    failing.action = "probe.fail";
    let mut broken = db.app.acquire().await.unwrap();
    assert!(append(&mut broken, &ids, failing).await.is_err());

    // The failed connection stays checked out; another append must not wait for it.
    let mut other = db.app.acquire().await.unwrap();
    let second =
        tokio::time::timeout(Duration::from_secs(1), append(&mut other, &ids, entry(1))).await;
    assert!(
        matches!(second, Ok(Ok(_))),
        "the second append waited on the failed one's lock"
    );
    drop(broken);
}

#[tokio::test]
async fn audit_append_refuses_snapshot_isolation() {
    let db = sn_db::db_or_skip!();
    let ids = IdGen::new(1000).unwrap();
    for level in ["REPEATABLE READ", "SERIALIZABLE"] {
        let mut conn = db.app.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET TRANSACTION ISOLATION LEVEL {level}"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        let result = append(&mut tx, &ids, entry(0)).await;
        tx.rollback().await.unwrap();
        assert!(result.is_err(), "append under {level} was accepted");
    }
}

#[tokio::test]
async fn audit_chain_recovers_after_row_ahead_of_clock() {
    let db = sn_db::db_or_skip!();
    let ids = IdGen::new(1000).unwrap();
    // A first row whose id is 1.5 s ahead of this node's clock, which the application role
    // may still insert: the database refuses only rows more than 60 s ahead.
    let ahead = Id::min_at(now_ms() + 1500).as_i64();
    insert_first_row(&db.app, ahead, now_ms()).await;

    // The next append takes the id after that row at once instead of waiting for the clock.
    let mut conn = db.app.acquire().await.unwrap();
    let first = tokio::time::timeout(
        Duration::from_millis(500),
        append(&mut conn, &ids, entry(0)),
    )
    .await;
    let Ok(Ok(first)) = first else {
        panic!("append after a row 1.5 s ahead: {first:?}");
    };
    assert_eq!(first.as_i64(), ahead + 1);
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 2 }
    );
}

#[tokio::test]
async fn audit_append_concurrent() {
    let db = sn_db::db_or_skip!();
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let mut tasks = tokio::task::JoinSet::new();
    for t in 0..16 {
        let pool = db.app.clone();
        let ids = ids.clone();
        tasks.spawn(async move {
            let mut out = Vec::new();
            for n in 0..50 {
                let started = Instant::now();
                let mut conn = pool.acquire().await.unwrap();
                let id = append(&mut conn, &ids, entry(t * 100 + n)).await.unwrap();
                out.push((id, started.elapsed()));
            }
            out
        });
    }
    let mut all = Vec::new();
    let mut latencies = Vec::new();
    while let Some(done) = tasks.join_next().await {
        for (id, took) in done.unwrap() {
            all.push(id);
            latencies.push(took);
        }
    }
    report_latency("one node, 16 tasks x 50", &mut latencies);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 800);
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 800 }
    );
}

#[tokio::test]
async fn verify_chain_reads_the_smallest_id() {
    let db = sn_db::db_or_skip!();
    // The database refuses a non positive id, so the owner turns the trigger off to plant one,
    // as a row written before the trigger existed would be.
    sqlx::query("ALTER TABLE audit_log DISABLE TRIGGER audit_log_refuse_future")
        .execute(&db.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (id, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES ($1, NULL, 'auth.login', 'user', 1, '{}', $2, $3)",
    )
    .bind(i64::MIN)
    .bind(vec![0u8; 32])
    .bind(vec![0u8; 32])
    .execute(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Broken {
            first_bad_id: Id::from_i64(i64::MIN)
        }
    );
}

#[tokio::test]
async fn verify_chain_logs_row_far_ahead_of_clock() {
    if common::su_url().is_none() {
        assert!(sn_db::testing::test_db(module_path!()).await.is_none());
        return;
    }
    common::run_child("far_ahead_child", "far_ahead");
}

/// The child of `verify_chain_logs_row_far_ahead_of_clock`, alone in its process with a global
/// log capture.
#[tokio::test]
#[ignore = "helper: verify_chain_logs_row_far_ahead_of_clock runs it in a child process"]
async fn far_ahead_child() {
    if !common::is_child("far_ahead") {
        return;
    }
    let db = sn_db::db_or_skip!();
    // The database refuses such a row, so the owner turns the trigger off to plant one, as a
    // row written before the trigger existed would be.
    let ahead = Id::min_at(now_ms() + 120_000);
    sqlx::query("ALTER TABLE audit_log DISABLE TRIGGER audit_log_refuse_future")
        .execute(&db.owner)
        .await
        .unwrap();
    insert_first_row(&db.owner, ahead.as_i64(), now_ms()).await;
    let logs = capture_logs();
    let status = verify_chain(&db.app).await.unwrap();
    assert_eq!(status, ChainStatus::Intact { rows: 1 });
    let text = logs.text();
    assert!(
        text.contains("ahead of the clock") && text.contains(&ahead.as_i64().to_string()),
        "{text}"
    );
}

#[tokio::test]
async fn audit_forged_future_row_refused() {
    let db = sn_db::db_or_skip!();
    let refused = |r: Result<Vec<u8>, sqlx::Error>| match r {
        Ok(_) => "accepted".to_owned(),
        Err(e) => sqlstate(&e).unwrap_or_else(|| e.to_string()),
    };
    // As the application role: an id 1 h ahead, an id at the top of the range, and a normal id
    // with `at` 1 h ahead are all refused with check_violation.
    let hour_ahead = Id::min_at(now_ms() + 3_600_000).as_i64();
    let top = Id::min_at(i64::MAX).as_i64();
    let normal = IdGen::new(1000).unwrap().next_id().unwrap().as_i64();
    for (what, id, at_ms) in [
        ("id 1 h ahead", hour_ahead, now_ms()),
        ("id at the top of the range", top, now_ms()),
        ("at 1 h ahead", normal, now_ms() + 3_600_000),
    ] {
        let outcome = refused(try_insert_first_row(&db.app, id, at_ms).await);
        assert_eq!(outcome, "23514", "{what}");
    }

    // After a refused forged row a normal append goes through at once.
    let ids = IdGen::new(1000).unwrap();
    let mut conn = db.app.acquire().await.unwrap();
    let appended = tokio::time::timeout(
        Duration::from_millis(500),
        append(&mut conn, &ids, entry(0)),
    )
    .await;
    assert!(matches!(appended, Ok(Ok(_))), "{appended:?}");
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 1 }
    );
}

#[tokio::test]
async fn audit_trigger_out_of_app_reach() {
    let db = sn_db::db_or_skip!();
    for sql in [
        "ALTER TABLE audit_log DISABLE TRIGGER audit_log_refuse_future",
        "ALTER TABLE audit_log DISABLE TRIGGER ALL",
        "DROP TRIGGER audit_log_refuse_future ON audit_log",
        "CREATE OR REPLACE FUNCTION audit_log_refuse_future() RETURNS trigger \
         LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$",
        "DROP FUNCTION audit_log_refuse_future()",
        "ALTER FUNCTION audit_log_refuse_future() OWNER TO snd_app_test",
        "SET session_replication_role = replica",
    ] {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&db.app)
            .await
            .expect_err(sql);
        assert_eq!(sqlstate(&err).as_deref(), Some("42501"), "{sql}: {err}");
    }
    let owner: String = sqlx::query_scalar(
        "SELECT pg_get_userbyid(proowner)::text FROM pg_proc WHERE proname = 'audit_log_refuse_future'",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert_eq!(owner, "sn_owner");
}

#[tokio::test]
async fn audit_non_positive_id_refused() {
    let db = sn_db::db_or_skip!();
    // A row with an id below every minted id would become the head of the chain. IdGen mints 0
    // only for the epoch millisecond itself on node 0, never for a time after it, so 0 is
    // refused with the negative ids.
    for id in [-1, i64::MIN, 0] {
        let err = try_insert_first_row(&db.app, id, now_ms())
            .await
            .expect_err("a non positive id is refused");
        assert_eq!(sqlstate(&err).as_deref(), Some("23514"), "id {id}: {err}");
    }
    // A positive id of the current time is still accepted.
    let id = IdGen::new(1000).unwrap().next_id().unwrap().as_i64();
    insert_first_row(&db.app, id, now_ms()).await;
    assert_eq!(
        verify_chain(&db.app).await.unwrap(),
        ChainStatus::Intact { rows: 1 }
    );
}

#[tokio::test]
async fn map_err_statement_timeout_is_unavailable() {
    let db = sn_db::db_or_skip!();
    let mut conn = db.app.acquire().await.unwrap();
    sqlx::query("SET statement_timeout = '100ms'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let err = sqlx::query("SELECT pg_sleep(2) /* SECRET_SQL_TEXT */")
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert_eq!(common::sqlstate(&err).as_deref(), Some("57014"));
    let api = sn_db::map_err("sleeping", err);
    assert_eq!(api.code, ErrorCode::Unavailable);
    assert_eq!(api.code.status(), 503);
    assert_eq!(api.message, "the database is busy, try again shortly");
    assert!(!api.message.contains("SECRET_SQL_TEXT") && !api.message.contains("pg_sleep"));
    sqlx::query("RESET statement_timeout")
        .execute(&mut *conn)
        .await
        .unwrap();
}

#[tokio::test]
async fn map_err_pool_timeout_is_unavailable() {
    let db = sn_db::db_or_skip!();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        // Long enough for the pool to open its one connection on a busy machine; the second
        // acquire then waits this long for the connection the test holds.
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(common::options("snd_app_test", "snd_test", &db.name))
        .await
        .unwrap();
    let held = pool.acquire().await.unwrap();
    let err = sqlx::query("SELECT 1").execute(&pool).await.unwrap_err();
    assert!(matches!(err, sqlx::Error::PoolTimedOut), "{err}");
    let api = sn_db::map_err("acquiring", err);
    assert_eq!(api.code, ErrorCode::Unavailable);
    assert_eq!(api.message, "the database is busy, try again shortly");
    drop(held);
    pool.close().await;
}
