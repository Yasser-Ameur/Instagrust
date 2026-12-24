//! Tests of the security routes that need the crate's private parts: the hashing gate's
//! counters and the session prune job's statements.

use std::sync::atomic::Ordering;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use sn_core::{Config, RateAction, RateRule};
use tower::ServiceExt;

use crate::Accounts;
use crate::prune;
use crate::tests::{open_cfg, open_rules, post, setup_full, signup_body};

/// Every rule raised out of reach, except recover, which keeps its production rows.
fn rules() -> Vec<RateRule> {
    let real = Config::for_tests().limits;
    open_rules()
        .into_iter()
        .map(|r| {
            real.iter()
                .find(|x| r.action == RateAction::Recover && x.action == r.action && x.key == r.key)
                .cloned()
                .unwrap_or(r)
        })
        .collect()
}

fn setup(pool: sqlx::PgPool) -> (Accounts, Router) {
    setup_full(pool, &open_cfg(), &rules(), sn_core::Metrics::new())
}

async fn status(router: &Router, req: Request<Body>) -> u16 {
    router.clone().oneshot(req).await.unwrap().status().as_u16()
}

async fn signup_codes(router: &Router, username: &str) -> Vec<String> {
    let body = signup_body(username, None);
    let resp = router
        .clone()
        .oneshot(post("/api/v1/auth/signup/password", &body, 1))
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .unwrap()
        .to_bytes();
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    parsed["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect()
}

fn recover_body(username: &str, code: &str) -> serde_json::Value {
    serde_json::json!({ "username": username, "recovery_code": code, "new_password": "a new long password" })
}

#[tokio::test]
async fn recover_failures_hash_nothing() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup(db.app.clone());
    let codes = signup_codes(&router, "worker_1").await;
    let stats = accounts.inner.hasher.stats();
    let hashes = || stats.hashes.load(Ordering::SeqCst);
    let before = hashes();
    // An unknown user, a known user with a wrong code and an impossible name do the same work:
    // one lookup of the name and code together, and no hash.
    for (n, name) in ["nobody_1", "worker_1", "x"].iter().enumerate() {
        let req = post(
            "/api/v1/auth/recover",
            &recover_body(name, "ZZZZ-ZZZZ-ZZZZ"),
            10 + u32::try_from(n).unwrap(),
        );
        assert_eq!(status(&router, req).await, 401);
        assert_eq!(hashes(), before, "{name}");
    }
    // A refusal by the rate limiter is decided before any hash and any statement.
    for n in 0..2u32 {
        let req = post(
            "/api/v1/auth/recover",
            &recover_body("worker_1", "ZZZZ-ZZZZ-ZZZZ"),
            20 + n,
        );
        let got = status(&router, req).await;
        assert!(got == 401 || got == 429, "{got}");
    }
    let req = post(
        "/api/v1/auth/recover",
        &recover_body("worker_1", &codes[0]),
        30,
    );
    assert_eq!(status(&router, req).await, 429);
    assert_eq!(hashes(), before);
    assert_eq!(accounts.inner.hasher.held(), 0);
}

#[tokio::test]
async fn recover_valid_code_hashes_once() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup(db.app.clone());
    let codes = signup_codes(&router, "worker_2").await;
    let stats = accounts.inner.hasher.stats();
    let before = stats.hashes.load(Ordering::SeqCst);
    let req = post(
        "/api/v1/auth/recover",
        &recover_body("worker_2", &codes[0]),
        10,
    );
    assert_eq!(status(&router, req).await, 200);
    assert_eq!(stats.hashes.load(Ordering::SeqCst), before + 1);
    assert_eq!(accounts.inner.hasher.held(), 0);
}

/// Inserts `count` sessions of one new user, all expired 40 days ago.
async fn expired_sessions(owner: &sqlx::PgPool, user_id: i64, count: i64) {
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         VALUES ($1, 'prunable_' || $1, false, true, DATE '1990-01-01', 3, 3, 1)",
    )
    .bind(user_id)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, created_at, last_seen_at, rotated_at, expires_at) \
         SELECT $1 * 10000000 + g, $1, sha256(int8send($1 * 10000000 + g)), \
                now() - interval '130 days', now() - interval '41 days', now() - interval '41 days', \
                now() - interval '40 days' - g * interval '1 millisecond' \
         FROM generate_series(1, $2) g",
    )
    .bind(user_id)
    .bind(count)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE sessions")
        .execute(owner)
        .await
        .unwrap();
}

/// Every plan node as (node type, relation).
fn nodes(explain: &str) -> Vec<(String, String)> {
    fn walk(node: &serde_json::Value, out: &mut Vec<(String, String)>) {
        let text = |k: &str| node[k].as_str().unwrap_or("").to_owned();
        out.push((text("Node Type"), text("Relation Name")));
        for child in node["Plans"].as_array().into_iter().flatten() {
            walk(child, out);
        }
    }
    let parsed: serde_json::Value = serde_json::from_str(explain).unwrap();
    let mut out = Vec::new();
    walk(&parsed[0]["Plan"], &mut out);
    out
}

#[tokio::test]
async fn sessions_prune_in_batches_with_index_plans() {
    let db = sn_db::db_or_skip!();
    let (accounts, _) = setup(db.app.clone());
    expired_sessions(&db.owner, 77, 25_000).await;
    // A live session of another user stays.
    expired_sessions(&db.owner, 78, 0).await;
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) VALUES (1, 78, '\\x01', now() + interval '1 day')",
    )
    .execute(&db.owner)
    .await
    .unwrap();

    // In both plan modes the expiry statement reads sessions through its indexes.
    assert_index_plans(&db.app, prune::PRUNE_SQL, "").await;

    assert!(prune::PRUNE_SQL.contains(&format!("LIMIT {}", prune::BATCH)));
    assert!(prune::idle_sql(30, 90).contains("interval '60 days'"));
    assert!(prune::idle_sql(30, 90).contains("interval '30 days'"));
    let report = prune::prune_sessions(&accounts.inner.pool, 30, 90)
        .await
        .unwrap();
    assert_eq!(report.deleted, 25_000);
    // 10,000, 10,000, then 5,000, which is fewer than a batch and ends the first rule; then one
    // statement of the idle rule finds nothing.
    assert_eq!(report.statements, 4);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(left, 1);

    // The idle statement runs after the expiry rule, on a table of live sessions: it finds its
    // candidates through the expiry index too, in both plan modes.
    live_sessions(&db.owner, 82, 30_000).await;
    assert_index_plans(
        &db.app,
        &prune::idle_sql(30, 90),
        "('1970-01-01T00:00:00Z')",
    )
    .await;
}

/// `sql`, executed with `args` (an EXECUTE argument list, empty for none), reads sessions through
/// indexes only, under custom and under generic plans. It runs prepared and through EXPLAIN
/// ANALYZE inside a transaction that is rolled back, so the plan cache mode applies and nothing
/// is deleted.
async fn assert_index_plans(pool: &sqlx::PgPool, sql: &str, args: &str) {
    use sqlx::Row;
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE prune_q AS {sql}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::raw_sql("BEGIN").execute(&mut *conn).await.unwrap();
        let explain = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, FORMAT JSON) EXECUTE prune_q{args}"
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        .try_get_unchecked::<String, _>(0)
        .unwrap();
        sqlx::raw_sql("ROLLBACK; DEALLOCATE prune_q")
            .execute(&mut *conn)
            .await
            .unwrap();
        let plan = nodes(&explain);
        eprintln!("sessions.prune plan, {mode}: {plan:?}");
        assert!(
            !plan
                .iter()
                .any(|(kind, rel)| kind == "Seq Scan" && rel == "sessions"),
            "{mode}: {plan:?}"
        );
        assert!(
            plan.iter()
                .filter(|(kind, _)| kind.contains("Index"))
                .count()
                >= 2,
            "{mode}: {plan:?}"
        );
    }
}

/// Inserts `events` security events and as many other rows (logins) about `user_id`, interleaved,
/// plus `others` rows about other users, then refreshes the statistics.
pub(crate) async fn seed_user_audit(owner: &sqlx::PgPool, user_id: i64, events: i64, others: i64) {
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT g, now() - interval '10 days' + g * interval '1 millisecond', NULL, \
                CASE WHEN g % 2 = 0 THEN 'auth.password_changed' ELSE 'auth.login' END, \
                'user', $1, '{}', decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, $2 * 2) g",
    )
    .bind(user_id)
    .bind(events)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT 10000000 + g, now() - interval '9 days' + g * interval '1 millisecond', NULL, \
                'auth.password_changed', 'user', 3000000 + g % 50000, '{}', \
                decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, $1) g",
    )
    .bind(others)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE audit_log")
        .execute(owner)
        .await
        .unwrap();
}

/// Every plan node as (node type, relation), and the top node's shared buffers.
fn plan_and_buffers(explain: &str) -> (Vec<(String, String)>, u64) {
    let parsed: serde_json::Value = serde_json::from_str(explain).unwrap();
    let plan = &parsed[0]["Plan"];
    let buffers = plan["Shared Hit Blocks"].as_u64().unwrap_or(0)
        + plan["Shared Read Blocks"].as_u64().unwrap_or(0);
    (nodes(explain), buffers)
}

/// Signs `username` up and returns the session token.
async fn signup_sid(router: &Router, username: &str) -> String {
    let resp = router
        .clone()
        .oneshot(post(
            "/api/v1/auth/signup/password",
            &signup_body(username, None),
            1,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    resp.headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .find_map(|v| {
            v.to_str()
                .ok()?
                .strip_prefix("sid=")
                .map(|rest| rest.split(';').next().unwrap_or("").to_owned())
        })
        .unwrap()
}

#[tokio::test]
async fn security_events_pages_bounded_in_both_plan_modes() {
    let db = sn_db::db_or_skip!();
    let (_, router) = setup(db.app.clone());
    let sid = signup_sid(&router, "indexed_2").await;
    let user: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'indexed_2'")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    // 100,000 events and as many logins of the user, and 300,000 rows of 50,000 other users, so
    // a generic plan expects few rows for any one user.
    seed_user_audit(&db.owner, user, 100_000, 300_000).await;
    // The newest events are suspected passkey clones, which the index holds as it holds the rest.
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT 20000000 + g, now() - interval '1 day' + g * interval '1 millisecond', NULL, \
                'auth.passkey_clone_suspected', 'user', $1, '{}', decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, 1000) g",
    )
    .bind(user)
    .execute(&db.owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE audit_log")
        .execute(&db.owner)
        .await
        .unwrap();
    let (deep_id, deep_at): (i64, time::OffsetDateTime) = sqlx::query_as(
        "SELECT id, at FROM audit_log WHERE object_id = $1 AND action = 'auth.password_changed' \
         ORDER BY at DESC, id DESC OFFSET 50000 LIMIT 1",
    )
    .bind(user)
    .fetch_one(&db.owner)
    .await
    .unwrap();

    use sqlx::Row;
    for mode in ["force_custom_plan", "force_generic_plan"] {
        // Every new connection of this test database plans in `mode`.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE {} SET plan_cache_mode = {mode}",
            db.name
        )))
        .execute(&db.owner)
        .await
        .unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*db.app.connect_options()).clone())
            .await
            .unwrap();
        let (_, moded) = setup(pool.clone());
        // The route itself, first page without a cursor, and the page after it.
        let mut cursor = None;
        for page in 0..2 {
            let path = match &cursor {
                None => "/api/v1/me/security-events".to_owned(),
                Some(c) => format!("/api/v1/me/security-events?cursor={c}"),
            };
            let mut req = Request::builder()
                .uri(path)
                .header(axum::http::header::COOKIE, format!("sid={sid}"))
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    [10, 0, 0, 9],
                    5000,
                ))));
            let resp = moded.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), 200, "{mode}, page {page}");
            let bytes = http_body_util::BodyExt::collect(resp.into_body())
                .await
                .unwrap()
                .to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["items"].as_array().unwrap().len(), 20, "{mode}");
            assert_eq!(
                body["items"][0]["action"], "auth.passkey_clone_suspected",
                "{mode}"
            );
            cursor = body["next_cursor"].as_str().map(str::to_owned);
            assert!(cursor.is_some());
        }
        // What the route sends, planned in `mode` through the plan cache: the first page with no
        // cursor, a page of 50, and a page 50,000 events deep.
        let mut conn = pool.acquire().await.unwrap();
        let mode_now: String = sqlx::query_scalar("SELECT current_setting('plan_cache_mode')")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(mode_now, mode);
        let cases = [
            ("first page of 20, no cursor", 21, None),
            ("first page of 50, no cursor", 51, None),
            (
                "page of 50, 50,000 events deep",
                51,
                Some((deep_at, deep_id)),
            ),
        ];
        for (n, (label, fetch, cursor)) in cases.into_iter().enumerate() {
            let (sql, bound) = crate::security::events_statement(fetch, cursor);
            let name = format!("events_{n}");
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE {name} AS {sql}")))
                .execute(&mut *conn)
                .await
                .unwrap();
            let (at, id) = bound;
            let args = format!(
                "{user}, '{}'::timestamptz, {id}",
                at.format(&time::format_description::well_known::Rfc3339)
                    .unwrap()
            );
            let explain: String = sqlx::query(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE {name}({args})"
            )))
            .fetch_one(&mut *conn)
            .await
            .unwrap()
            .try_get_unchecked::<String, _>(0)
            .unwrap();
            let (plan, buffers) = plan_and_buffers(&explain);
            eprintln!("{mode}, {label}: {buffers} buffers, {plan:?}");
            assert!(
                !plan.iter().any(|(kind, _)| kind.contains("Sort")
                    || kind.starts_with("Bitmap")
                    || kind == "Seq Scan"),
                "{mode}, {label}: {plan:?}"
            );
            assert!(buffers < 100, "{mode}, {label}: {buffers} buffers");
            // Rows that are not security events are never read.
            assert!(
                !explain.contains("Rows Removed by Filter"),
                "{mode}, {label}: {explain}"
            );
        }
        drop(conn);
        pool.close().await;
    }
}

/// `sessions.prune` on 1,000,000 sessions expired more than 30 days ago. Run with:
/// `cargo test --release -p sn-accounts --lib measure_sessions_prune -- --ignored --nocapture`
#[tokio::test]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
async fn measure_sessions_prune() {
    let db = sn_db::db_or_skip!();
    let (accounts, _) = setup(db.app.clone());
    let seeded = Instant::now();
    expired_sessions(&db.owner, 79, 1_000_000).await;
    println!(
        "seeded 1,000,000 expired sessions in {:.1} s",
        seeded.elapsed().as_secs_f64()
    );
    let began = Instant::now();
    let report = prune::prune_sessions(&accounts.inner.pool, 30, 90)
        .await
        .unwrap();
    println!(
        "sessions.prune: {} rows in {} statements, total {:.0} ms, longest statement {:.1} ms",
        report.deleted,
        report.statements,
        began.elapsed().as_secs_f64() * 1e3,
        report.longest.as_secs_f64() * 1e3
    );
    assert_eq!(report.deleted, 1_000_000);
}

#[tokio::test]
async fn security_event_list_matches_the_index() {
    let listed: Vec<String> = security_event_list!()
        .split(',')
        .map(|a| a.trim().trim_matches('\'').to_owned())
        .collect();
    assert_eq!(listed, crate::routes::SECURITY_EVENTS);
    let db = sn_db::db_or_skip!();
    let def: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('audit_log_user_events'::regclass)")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    for action in crate::routes::SECURITY_EVENTS {
        assert!(
            def.contains(&format!("'{action}'")),
            "{action} not in {def}"
        );
    }
    assert_eq!(
        def.matches("::text").count(),
        crate::routes::SECURITY_EVENTS.len() + 1,
        "{def}"
    );
}

/// Inserts `count` live sessions of one new user, expiring evenly over the next 90 days and seen
/// within the last minute.
async fn live_sessions(owner: &sqlx::PgPool, user_id: i64, count: i64) {
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         VALUES ($1, 'live_' || $1, false, true, DATE '1990-01-01', 3, 3, 1)",
    )
    .bind(user_id)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, created_at, last_seen_at, rotated_at, expires_at) \
         SELECT $1 * 10000000 + g, $1, sha256(int8send($1 * 10000000 + g)), \
                now() - (g % 90) * interval '1 day', now() - interval '30 seconds', now(), \
                now() + (90 - g % 90) * interval '1 day' \
         FROM generate_series(1, $2) g",
    )
    .bind(user_id)
    .bind(count)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE sessions")
        .execute(owner)
        .await
        .unwrap();
}

/// HOT updates and size of the sessions table after 1,000,000 touches of `last_seen_at`, with and
/// without an index on that column and at fillfactor 100, 90 and 80. Run with:
/// `cargo test --release -p sn-accounts --lib measure_session_touch_hot -- --ignored --nocapture`
#[tokio::test]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
async fn measure_session_touch_hot() {
    let db = sn_db::db_or_skip!();
    let configs = [
        ("index on last_seen_at, fillfactor 100", true, 100),
        ("no index on last_seen_at, fillfactor 100", false, 100),
        ("no index on last_seen_at, fillfactor 90", false, 90),
        ("no index on last_seen_at, fillfactor 80", false, 80),
    ];
    for (n, (label, indexed, fillfactor)) in configs.into_iter().enumerate() {
        let owner = &db.owner;
        let user = 90 + i64::try_from(n).unwrap();
        sqlx::query("TRUNCATE sessions")
            .execute(owner)
            .await
            .unwrap();
        sqlx::query("DROP INDEX IF EXISTS sessions_touch_probe")
            .execute(owner)
            .await
            .unwrap();
        if indexed {
            sqlx::query("CREATE INDEX sessions_touch_probe ON sessions (last_seen_at)")
                .execute(owner)
                .await
                .unwrap();
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE sessions SET (fillfactor = {fillfactor})"
        )))
        .execute(owner)
        .await
        .unwrap();
        live_sessions(owner, user, 100_000).await;
        let counts = || async {
            sqlx::query("SELECT pg_stat_force_next_flush()")
                .execute(owner)
                .await
                .unwrap();
            let row: (i64, i64) = sqlx::query_as(
                "SELECT n_tup_upd, n_tup_hot_upd FROM pg_stat_user_tables WHERE relname = 'sessions'",
            )
            .fetch_one(owner)
            .await
            .unwrap();
            row
        };
        let (upd0, hot0) = counts().await;
        // 1,000,000 touches: ten passes over 100,000 sessions, 1,000 at a time, each a
        // statement of its own as the session layer's touches are.
        for _pass in 0..10 {
            for batch in 0..100i64 {
                sqlx::query(
                    "UPDATE sessions SET last_seen_at = last_seen_at + interval '61 seconds' \
                     WHERE id > $1 AND id <= $1 + 1000",
                )
                .bind(user * 10_000_000 + batch * 1000)
                .execute(&db.app)
                .await
                .unwrap();
            }
        }
        let (upd1, hot1) = counts().await;
        let (table, indexes): (i64, i64) =
            sqlx::query_as("SELECT pg_table_size('sessions'), pg_indexes_size('sessions')")
                .fetch_one(owner)
                .await
                .unwrap();
        let updates = upd1 - upd0;
        let hot = hot1 - hot0;
        println!(
            "{label}: {updates} updates, {hot} HOT ({:.1} percent), table {:.1} MB, indexes {:.1} MB",
            100.0 * hot as f64 / updates.max(1) as f64,
            table as f64 / 1_048_576.0,
            indexes as f64 / 1_048_576.0
        );
    }
}

#[tokio::test]
async fn session_touch_stays_a_hot_update() {
    let db = sn_db::db_or_skip!();
    // No index covers last_seen_at, and the table leaves room on each page.
    let indexed: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE tablename = 'sessions' AND indexdef LIKE '%last_seen_at%'",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    assert!(indexed.is_empty(), "{indexed:?}");
    let options: Option<Vec<String>> =
        sqlx::query_scalar("SELECT reloptions FROM pg_class WHERE relname = 'sessions'")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(options, Some(vec!["fillfactor=90".to_owned()]));
    // The touch the session layer makes, on fresh rows, in one statement. The counters
    // are flushed from the connection that updated.
    live_sessions(&db.owner, 83, 2_000).await;
    let mut conn = db.app.acquire().await.unwrap();
    sqlx::query(
        "UPDATE sessions SET last_seen_at = now() WHERE user_id = 83 AND last_seen_at < now() - interval '1 second'",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    let (updates, hot): (i64, i64) = sqlx::query_as(
        "SELECT n_tup_upd, n_tup_hot_upd FROM pg_stat_user_tables WHERE relname = 'sessions'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(updates >= 2_000, "{updates}");
    // One statement over full pages: about the 10 percent of room per page goes to HOT
    // versions; a full page (fillfactor 100) or an index on the column gives none.
    assert!(hot * 20 >= updates, "{hot} HOT of {updates}");
}

/// Live sessions created 0 to 80 days ago (so expiring 10 to 90 days ahead) and idle ones
/// created and last seen 61 to 85 days ago, interleaved in expiry order.
async fn live_and_idle_sessions(owner: &sqlx::PgPool, user_id: i64, live: i64, idle: i64) {
    live_sessions(owner, user_id, 0).await;
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, created_at, last_seen_at, rotated_at, expires_at) \
         SELECT $1 * 10000000 + g, $1, sha256(int8send($1 * 10000000 + g)), \
                now() - (g % 80) * interval '1 day' - g * interval '1 second', now() - interval '30 seconds', now(), \
                now() - (g % 80) * interval '1 day' - g * interval '1 second' + interval '90 days' \
         FROM generate_series(1, $2) g",
    )
    .bind(user_id)
    .bind(live)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, created_at, last_seen_at, rotated_at, expires_at) \
         SELECT $1 * 10000000 + 5000000 + g, $1, sha256(int8send($1 * 10000000 + 5000000 + g)), \
                now() - interval '61 days' - (g % 24) * interval '1 day' - g * interval '1 second', \
                now() - interval '61 days' - (g % 24) * interval '1 day' - g * interval '1 second', now(), \
                now() - interval '61 days' - (g % 24) * interval '1 day' - g * interval '1 second' + interval '90 days' \
         FROM generate_series(1, $2) g",
    )
    .bind(user_id)
    .bind(idle)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE sessions")
        .execute(owner)
        .await
        .unwrap();
}

/// Both rules of `sessions.prune` skip a session another transaction holds (its user writing it),
/// so the job returns at once and deletes the rest.
#[tokio::test]
async fn sessions_prune_does_not_wait_for_a_locked_session() {
    let db = sn_db::db_or_skip!();
    let (accounts, _) = setup(db.app.clone());
    expired_sessions(&db.owner, 80, 3).await;
    // Two sessions idle past the limit and not yet expired, for the second rule.
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, last_seen_at, expires_at) \
         SELECT g, 80, int8send(g), now() - interval '70 days', now() + interval '10 days' \
         FROM generate_series(1, 2) g",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    // One session of each kind, held.
    let mut holder = db.owner.begin().await.unwrap();
    sqlx::query("SELECT id FROM sessions WHERE id IN (1, 800000001) FOR UPDATE")
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        prune::prune_sessions(&accounts.inner.pool, 30, 90),
    )
    .await
    .expect("the prune waited for a locked session")
    .unwrap();
    assert_eq!(report.deleted, 3);
    holder.rollback().await.unwrap();
}

/// Blocks read or hit by this database, after flushing this connection's counters.
async fn blocks(conn: &mut sqlx::PgConnection) -> i64 {
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query_scalar(
        "SELECT pg_stat_get_db_blocks_fetched(oid) FROM pg_database WHERE datname = current_database()",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

/// Runs the idle batches as `prune_sessions` does, on one connection, and returns the blocks and
/// milliseconds of each.
async fn idle_batches(pool: &sqlx::PgPool) -> (u64, Vec<(i64, f64)>) {
    let sql = prune::idle_sql(30, 90);
    let mut conn = pool.acquire().await.unwrap();
    let mut after = prune::IDLE_START;
    let (mut total, mut batches) = (0, Vec::new());
    loop {
        let before = blocks(&mut conn).await;
        let began = Instant::now();
        let (deleted, last) = prune::idle_batch(&mut *conn, &sql, after).await.unwrap();
        let ms = began.elapsed().as_secs_f64() * 1e3;
        batches.push((blocks(&mut conn).await - before, ms));
        total += deleted;
        match last {
            Some(key) if deleted >= prune::BATCH => after = key,
            _ => return (total, batches),
        }
    }
}

#[tokio::test]
async fn idle_prune_batches_read_flat() {
    let db = sn_db::db_or_skip!();
    live_and_idle_sessions(&db.owner, 84, 40_000, 40_000).await;
    let (deleted, batches) = idle_batches(&db.app).await;
    eprintln!(
        "idle_prune_batches_read_flat: {deleted} deleted, (blocks, ms) per batch {batches:?}"
    );
    assert_eq!(deleted, 40_000);
    let full: Vec<i64> = batches.iter().take(4).map(|(b, _)| *b).collect();
    assert_eq!(full.len(), 4, "{batches:?}");
    // Each full batch reads about what the first does; rescanning from the start of the range
    // would make the fourth read roughly four times as much.
    let first = full[0];
    assert!(
        full.iter().all(|b| *b <= first * 3 / 2 + 200),
        "{batches:?}"
    );
}

/// `sessions.prune`'s idle rule over 1,000,000 live sessions created 0 to 80 days ago and 200,000
/// idle ones. Run with:
/// `cargo test --release -p sn-accounts --lib measure_idle_prune_batches -- --ignored --nocapture`
#[tokio::test]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
async fn measure_idle_prune_batches() {
    let db = sn_db::db_or_skip!();
    live_and_idle_sessions(&db.owner, 85, 1_000_000, 200_000).await;
    let began = Instant::now();
    let (deleted, batches) = idle_batches(&db.app).await;
    let longest = batches.iter().map(|(_, ms)| *ms).fold(0.0, f64::max);
    let blocks: Vec<i64> = batches.iter().map(|(b, _)| *b).collect();
    println!(
        "idle prune: {deleted} deleted in {} batches, total {:.0} ms, longest statement {longest:.1} ms, blocks per batch {blocks:?}",
        batches.len(),
        began.elapsed().as_secs_f64() * 1e3
    );
}

#[tokio::test]
async fn signup_resume_costs_one_verification() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup(db.app.clone());
    let body = signup_body("resumed_9", None);
    let send_signup = |body: serde_json::Value| {
        let router = router.clone();
        async move {
            router
                .oneshot(post("/api/v1/auth/signup/password", &body, 3))
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    assert_eq!(send_signup(body.clone()).await, 201);
    let stats = accounts.inner.hasher.stats();
    let counts = || {
        (
            stats.hashes.load(Ordering::SeqCst),
            stats.verifications.load(Ordering::SeqCst),
        )
    };
    // A resume verifies the password once and hashes nothing.
    let before = counts();
    assert_eq!(send_signup(body.clone()).await, 201);
    assert_eq!(counts(), (before.0, before.1 + 1));
    // A repeat with a wrong password costs the same one verification, and answers 409.
    let mut wrong = body.clone();
    wrong["password"] = serde_json::json!("not the password at all");
    let before = counts();
    assert_eq!(send_signup(wrong).await, 409);
    assert_eq!(counts(), (before.0, before.1 + 1));
    // A taken name with another identity is today's path: one hash, then 409.
    let mut other = body.clone();
    other["identity"]["identity_key"] =
        serde_json::json!("CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg=");
    let before = counts();
    assert_eq!(send_signup(other).await, 409);
    assert_eq!(counts(), (before.0 + 1, before.1));
    assert_eq!(accounts.inner.hasher.held(), 0);
}

/// Seeds one user whose adult date is `adult_from` (an SQL date expression).
async fn user_with_adult_date(owner: &sqlx::PgPool, id: i64, adult_from: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         VALUES ($1, 'coarse_' || $1, false, true, {adult_from}, 3, 3, 1)"
    )))
    .bind(id)
    .execute(owner)
    .await
    .unwrap();
}

async fn adult_date_of(owner: &sqlx::PgPool, id: i64) -> String {
    let date: time::Date = sqlx::query_scalar("SELECT adult_from FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(owner)
        .await
        .unwrap();
    date.to_string()
}

/// `users.adult_date` replaces the date of everyone whose day has come with the one date that
/// says "an adult", and leaves the minors alone; running it again changes nothing.
#[tokio::test]
async fn the_adult_date_job_keeps_a_date_only_while_it_is_ahead() {
    let db = sn_db::db_or_skip!();
    let today = "(now() AT TIME ZONE 'UTC')::date";
    user_with_adult_date(&db.owner, 91, "DATE '1990-01-01'").await;
    user_with_adult_date(&db.owner, 92, today).await;
    user_with_adult_date(&db.owner, 93, &format!("{today} + 1")).await;
    user_with_adult_date(&db.owner, 94, &format!("{today} + 3000")).await;
    user_with_adult_date(&db.owner, 95, "DATE '1970-01-01'").await;
    let changed = prune::coarsen_adult_dates(&db.app).await.unwrap();
    assert_eq!(changed, 2, "the old date and today's");
    assert_eq!(adult_date_of(&db.owner, 91).await, "1970-01-01");
    assert_eq!(adult_date_of(&db.owner, 92).await, "1970-01-01");
    assert_ne!(adult_date_of(&db.owner, 93).await, "1970-01-01");
    assert_ne!(adult_date_of(&db.owner, 94).await, "1970-01-01");
    assert_eq!(adult_date_of(&db.owner, 95).await, "1970-01-01");
    assert_eq!(prune::coarsen_adult_dates(&db.app).await.unwrap(), 0);
}

/// More rows than one batch are all done, by running batches until one is short.
#[tokio::test]
async fn the_adult_date_job_runs_batches_to_the_end() {
    let db = sn_db::db_or_skip!();
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         SELECT g, 'bulk_' || g, false, true, DATE '2000-01-01' + (g % 100)::int, 3, 3, 1 \
         FROM generate_series(1, 25000) g",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    assert_eq!(prune::coarsen_adult_dates(&db.app).await.unwrap(), 25_000);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM users WHERE adult_from <> DATE '1970-01-01'")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(left, 0);
}

/// The job is scheduled with the other accounts jobs.
#[tokio::test]
async fn the_adult_date_job_has_a_handler() {
    let db_url = "postgres://x@127.0.0.1:1/x";
    let pool = sqlx::PgPool::connect_lazy(db_url).unwrap();
    let kinds: Vec<&str> = prune::handlers(&pool, 30, 90)
        .iter()
        .map(|h| h.kind())
        .collect();
    assert!(kinds.contains(&"users.adult_date"), "{kinds:?}");
}
