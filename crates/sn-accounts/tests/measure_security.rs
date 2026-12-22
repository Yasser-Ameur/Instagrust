#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Latency of the user security routes, in process through the router, against the test
//! database. Run with:
//! `cargo test --release -p sn-accounts --test measure_security -- --ignored --nocapture`
//! The prune job is measured by `measure_sessions_prune` in the crate's own tests.

mod common;

use std::time::Instant;

use serde_json::json;
use sn_db::db_or_skip;

use common::*;

const NEW_PASSWORD: &str = "a brand new long password";

/// `count` recovery codes of the user, stored as the route stores them, returned as typed.
async fn extra_codes(app: &App, user_id: i64, count: usize) -> Vec<String> {
    let codes: Vec<String> = (0..count).map(|i| format!("MEAS{:08}", i)).collect();
    let hashes: Vec<Vec<u8>> = codes.iter().map(|c| recovery_hash(user_id, c)).collect();
    sqlx::query("INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, unnest($2::bytea[])")
        .bind(user_id)
        .bind(&hashes)
        .execute(&app.db.owner)
        .await
        .unwrap();
    codes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
async fn measure_security_routes() {
    let db = db_or_skip!();
    let name = db.name.clone();
    let app = app(db);
    let sid = signup(&app, "measured_1").await;
    let uid = user_id(&app, "measured_1").await;

    // Recovery, one at a time, each with a fresh code.
    let codes = extra_codes(&app, uid, 60).await;
    let mut samples = Vec::new();
    let mut sid = sid;
    for code in &codes {
        let body =
            json!({ "username": "measured_1", "recovery_code": code, "new_password": PASSWORD });
        let began = Instant::now();
        let resp = send(
            &app.router,
            request("POST", "/api/v1/auth/recover", Some(&body), None),
        )
        .await;
        samples.push(began.elapsed());
        assert_eq!(resp.status, 200, "{}", resp.body);
        sid = resp.sid().unwrap();
    }
    summary("POST /auth/recover, one at a time", samples);

    // A repeated sign up within the resume window: one verification and the resume transaction.
    let resumed_body = signup_body("resumed_m", ADULT_MONTH);
    let first = send(
        &app.router,
        request(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&resumed_body),
            None,
        ),
    )
    .await;
    assert_eq!(first.status, 201);
    let mut samples = Vec::new();
    for _ in 0..60 {
        let began = Instant::now();
        let resp = send(
            &app.router,
            request(
                "POST",
                "/api/v1/auth/signup/password",
                Some(&resumed_body),
                None,
            ),
        )
        .await;
        samples.push(began.elapsed());
        assert_eq!(resp.status, 201, "{}", resp.body);
    }
    summary(
        "POST /auth/signup/password, a resumed repeat, one at a time",
        samples,
    );

    // Password change: a step up verification and a new hash.
    let mut samples = Vec::new();
    let mut current = PASSWORD;
    for i in 0..60 {
        let next = if i % 2 == 0 { NEW_PASSWORD } else { PASSWORD };
        let body = json!({ "current_password": current, "new_password": next });
        let began = Instant::now();
        let resp = send(
            &app.router,
            request("POST", "/api/v1/me/password", Some(&body), Some(&sid)),
        )
        .await;
        samples.push(began.elapsed());
        assert_eq!(resp.status, 204, "{}", resp.body);
        current = next;
    }
    summary("POST /me/password, one at a time", samples);

    // Recovery code regeneration: a step up verification and ten new codes.
    let mut samples = Vec::new();
    for _ in 0..60 {
        let body = json!({ "password": current });
        let began = Instant::now();
        let resp = send(
            &app.router,
            request("POST", "/api/v1/me/recovery-codes", Some(&body), Some(&sid)),
        )
        .await;
        samples.push(began.elapsed());
        assert_eq!(resp.status, 200, "{}", resp.body);
    }
    summary("POST /me/recovery-codes, one at a time", samples);

    // 50 live sessions of the user and 1,000,000 audit rows: 100,000 security events and
    // 100,000 logins about this user, interleaved, and 800,000 rows about other users.
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at, user_agent) \
         SELECT 5000000 + g, $1, sha256(int8send(5000000 + g)), now() + interval '60 days', 'Agent ' || g \
         FROM generate_series(1, 49) g",
    )
    .bind(uid)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT g, now() - interval '3 days' + g * interval '100 microseconds', NULL, \
                CASE WHEN g <= 200000 AND g % 2 = 1 THEN 'auth.login' ELSE 'auth.password_changed' END, \
                'user', CASE WHEN g <= 200000 THEN $1 ELSE 2000000 + g % 50000 END, '{}', \
                decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, 1000000) g",
    )
    .bind(uid)
    .execute(&app.db.owner)
    .await
    .unwrap();
    for table in ["audit_log", "sessions"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {table}")))
            .execute(&app.db.owner)
            .await
            .unwrap();
    }
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(live, 50);

    let one = router_with_pool(&name, 1).await;
    time_get(
        &one,
        &sid,
        "/api/v1/me/sessions",
        "GET /me/sessions, 50 sessions, 1,000,000 audit rows",
    )
    .await;
    // A cursor 500 pages of 50 deep, about 25,000 events back.
    let mut cursor = String::new();
    for _ in 0..500 {
        let path = if cursor.is_empty() {
            "/api/v1/me/security-events?limit=50".to_owned()
        } else {
            format!("/api/v1/me/security-events?limit=50&cursor={cursor}")
        };
        let resp = send(&one, request("GET", &path, None, Some(&sid))).await;
        cursor = resp.body["next_cursor"].as_str().unwrap().to_owned();
    }
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let router = router_with_plan_mode(&name, 1, Some(mode)).await;
        for (label, path) in [
            ("first page of 20", "/api/v1/me/security-events".to_owned()),
            (
                "page of 50",
                "/api/v1/me/security-events?limit=50".to_owned(),
            ),
            (
                "page of 50, 25,000 events deep",
                format!("/api/v1/me/security-events?limit=50&cursor={cursor}"),
            ),
        ] {
            time_get(
                &router,
                &sid,
                &path,
                &format!("GET /me/security-events, {label}, 100,000 events and 100,000 other rows of the user, {mode}"),
            )
            .await;
        }
    }
}

/// 200 warm up requests, then 3,000 timed ones, one at a time.
async fn time_get(router: &axum::Router, sid: &str, path: &str, label: &str) {
    for _ in 0..200 {
        assert_eq!(
            send(router, request("GET", path, None, Some(sid)))
                .await
                .status,
            200
        );
    }
    let mut samples = Vec::with_capacity(3000);
    for _ in 0..3000 {
        let began = Instant::now();
        let resp = send(router, request("GET", path, None, Some(sid))).await;
        samples.push(began.elapsed());
        assert_eq!(resp.status, 200);
    }
    summary(&format!("{label}, 1 connection, 1 client"), samples);
}
