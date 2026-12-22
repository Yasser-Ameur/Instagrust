#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Latency and throughput of the account routes, in process through the router, against the
//! test database. Run with:
//! `cargo test --release -p sn-accounts --test measure -- --ignored --nocapture`

mod common;

use std::str::FromStr;
use std::time::Instant;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::Router;
use sn_accounts::Accounts;
use sn_core::RateLimiter;
use sn_db::db_or_skip;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use common::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
async fn measure_accounts() {
    let db = db_or_skip!();
    let name = db.name.clone();
    let app = app(db);

    // Argon2id alone, with the production parameters.
    let cfg = auth_cfg();
    let params = Params::new(cfg.argon2_m_kib, cfg.argon2_t, cfg.argon2_p, None).unwrap();
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut hashes = Vec::new();
    for _ in 0..30 {
        let began = Instant::now();
        argon
            .hash_password_with_salt(PASSWORD.as_bytes(), b"sixteen byte salt")
            .unwrap();
        hashes.push(began.elapsed());
    }
    summary("argon2id hash alone (m=19456 KiB, t=2, p=1)", hashes);

    let mut signups = Vec::new();
    for i in 0..50 {
        let began = Instant::now();
        let req = request(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&signup_body(&format!("measured_{i}"), ADULT_MONTH)),
            None,
        );
        let resp = send(&app.router, req).await;
        signups.push(began.elapsed());
        assert_eq!(resp.status, 201);
    }
    summary("POST /auth/signup/password, one at a time", signups);

    let mut logins = Vec::new();
    let mut sid = String::new();
    for i in 0..50 {
        let body = serde_json::json!({ "username": format!("measured_{i}"), "password": PASSWORD });
        let began = Instant::now();
        let resp = send(
            &app.router,
            request("POST", "/api/v1/auth/login/password", Some(&body), None),
        )
        .await;
        logins.push(began.elapsed());
        assert_eq!(resp.status, 200);
        sid = resp.sid().unwrap();
    }
    summary("POST /auth/login/password, one at a time", logins);

    // GET /me on one database connection, one request at a time.
    let one = router_with_pool(&name, 1).await;
    for _ in 0..200 {
        assert_eq!(
            send(&one, request("GET", "/api/v1/me", None, Some(&sid)))
                .await
                .status,
            200
        );
    }
    let count = 3000;
    let mut samples = Vec::with_capacity(count);
    let began = Instant::now();
    for _ in 0..count {
        let t = Instant::now();
        let resp = send(&one, request("GET", "/api/v1/me", None, Some(&sid))).await;
        samples.push(t.elapsed());
        assert_eq!(resp.status, 200);
    }
    let rps = count as f64 / began.elapsed().as_secs_f64();
    summary("GET /me, 1 connection, 1 client", samples);
    println!("GET /me, 1 connection, 1 client: {rps:.0} requests/s");

    // GET /me from 16 concurrent clients on 16 connections.
    let wide = router_with_pool(&name, 16).await;
    let per_client = 600;
    let began = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let router = wide.clone();
        let sid = sid.clone();
        tasks.push(tokio::spawn(async move {
            let mut samples = Vec::with_capacity(per_client);
            for _ in 0..per_client {
                let t = Instant::now();
                let resp = send(&router, request("GET", "/api/v1/me", None, Some(&sid))).await;
                samples.push(t.elapsed());
                assert_eq!(resp.status, 200);
            }
            samples
        }));
    }
    let mut all = Vec::new();
    for task in tasks {
        all.extend(task.await.unwrap());
    }
    let rps = all.len() as f64 / began.elapsed().as_secs_f64();
    summary("GET /me, 16 connections, 16 clients", all);
    println!("GET /me, 16 connections, 16 clients: {rps:.0} requests/s");

    // The first logins of a freshly built Accounts on a freshly opened pool, as after a start.
    // The third pass first touches every table the login reads on the pool's connection, to tell a new
    // database backend's catalog loading apart from anything this crate does lazily.
    for (round, node) in [(1, 1010u16), (2, 1011), (3, 1012)] {
        let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
        let options = PgConnectOptions::from_str(&url)
            .unwrap()
            .username("snd_app_test")
            .password(TEST_ROLE_PASSWORD)
            .database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .connect_with(options)
            .await
            .unwrap();
        if round == 3 {
            sqlx::query(
                "SELECT 1 FROM users u JOIN sessions s ON s.user_id = u.id \
                 LEFT JOIN password_credentials p ON p.user_id = u.id \
                 JOIN identities i ON i.user_id = u.id, audit_log a LIMIT 0",
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        let limiter = RateLimiter::new(&open_rules());
        let built = Instant::now();
        let accounts = Accounts::new(
            pool.clone(),
            std::sync::Arc::new(sn_core::IdGen::new(node).unwrap()),
            &auth_cfg(),
            limiter.clone(),
            "http://localhost/m/",
            sn_core::Metrics::new(),
        )
        .unwrap();
        let build_ms = built.elapsed().as_secs_f64() * 1e3;
        let router = mount(&accounts, limiter, Router::new());
        let mut times = Vec::new();
        for i in 0..4 {
            let body =
                serde_json::json!({ "username": format!("measured_{i}"), "password": PASSWORD });
            let began = Instant::now();
            let resp = send(
                &router,
                request("POST", "/api/v1/auth/login/password", Some(&body), None),
            )
            .await;
            times.push(format!("{:.1}", began.elapsed().as_secs_f64() * 1e3));
            assert_eq!(resp.status, 200);
        }
        println!(
            "fresh start {round}: Accounts::new {build_ms:.1} ms, logins 1 to 4: {} ms",
            times.join(", ")
        );
        if round == 1 {
            // A second fresh Accounts on the same, now used, pool: if its first login is fast,
            // the first login cost belongs to the connection, not to anything Accounts builds.
            let limiter = RateLimiter::new(&open_rules());
            let again = Accounts::new(
                pool.clone(),
                std::sync::Arc::new(sn_core::IdGen::new(1013).unwrap()),
                &auth_cfg(),
                limiter.clone(),
                "http://localhost/m/",
                sn_core::Metrics::new(),
            )
            .unwrap();
            let router = mount(&again, limiter, Router::new());
            let mut times = Vec::new();
            for i in 0..2 {
                let body = serde_json::json!({ "username": format!("measured_{i}"), "password": PASSWORD });
                let began = Instant::now();
                let resp = send(
                    &router,
                    request("POST", "/api/v1/auth/login/password", Some(&body), None),
                )
                .await;
                times.push(format!("{:.1}", began.elapsed().as_secs_f64() * 1e3));
                assert_eq!(resp.status, 200);
            }
            println!(
                "new Accounts on the used pool: logins 1 to 2: {} ms",
                times.join(", ")
            );
        }
    }

    // The first Argon2 call of a thread against later ones: is there a first touch cost?
    let params = Params::new(cfg.argon2_m_kib, cfg.argon2_t, cfg.argon2_p, None).unwrap();
    for thread in 0..2 {
        let params = params.clone();
        let times = std::thread::spawn(move || {
            let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
            (0..3)
                .map(|_| {
                    let began = Instant::now();
                    argon
                        .hash_password_with_salt(PASSWORD.as_bytes(), b"sixteen byte salt")
                        .unwrap();
                    format!("{:.1}", began.elapsed().as_secs_f64() * 1e3)
                })
                .collect::<Vec<_>>()
        })
        .join()
        .unwrap();
        println!(
            "fresh thread {thread}: argon2id hashes 1 to 3: {} ms",
            times.join(", ")
        );
    }

    // Refused logins (429 by the username key) for a known and an unknown name: the burst
    // audit runs after the answer, so the two should cost the same.
    let limiter = RateLimiter::new(&[
        sn_core::RateRule {
            action: sn_core::RateAction::Login,
            key: sn_core::RateKeyKind::Ip,
            per_hour: 1_000_000,
            burst: 100_000,
        },
        sn_core::RateRule {
            action: sn_core::RateAction::Login,
            key: sn_core::RateKeyKind::Name,
            per_hour: 1,
            burst: 1,
        },
    ]);
    let limited = Accounts::new(
        app.db.app.clone(),
        std::sync::Arc::new(sn_core::IdGen::new(1014).unwrap()),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    let limited = mount(&limited, limiter, Router::new());
    for (label, name) in [("known", "measured_7"), ("unknown", "nobody_measured")] {
        let body = serde_json::json!({ "username": name, "password": "wrong password!" });
        let first = send(
            &limited,
            request("POST", "/api/v1/auth/login/password", Some(&body), None),
        )
        .await;
        assert_eq!(first.status, 401);
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let began = Instant::now();
            let resp = send(
                &limited,
                request("POST", "/api/v1/auth/login/password", Some(&body), None),
            )
            .await;
            samples.push(began.elapsed());
            assert_eq!(resp.status, 429);
        }
        summary(&format!("refused login, {label} username"), samples);
    }

    // GET /me with 1,000,000 audit rows about other users.
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT g, now() - interval '3 days' + g * interval '100 microseconds', NULL, \
                'auth.password_changed', 'user', 2000000 + g % 50000, '{}', \
                decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, 1000000) g",
    )
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE audit_log")
        .execute(&app.db.owner)
        .await
        .unwrap();
    for _ in 0..200 {
        assert_eq!(
            send(&one, request("GET", "/api/v1/me", None, Some(&sid)))
                .await
                .status,
            200
        );
    }
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        let t = Instant::now();
        let resp = send(&one, request("GET", "/api/v1/me", None, Some(&sid))).await;
        samples.push(t.elapsed());
        assert_eq!(resp.status, 200);
    }
    summary(
        "GET /me with 1,000,000 audit rows, 1 connection, 1 client",
        samples,
    );

    // 4,096 pending burst names draining while sign ups go on. Each check that writes takes the
    // audit chain's lock, which sign up takes too.
    let drain_rules = [
        sn_core::RateRule {
            action: sn_core::RateAction::Signup,
            key: sn_core::RateKeyKind::Ip,
            per_hour: 1_000_000,
            burst: 100_000,
        },
        sn_core::RateRule {
            action: sn_core::RateAction::Login,
            key: sn_core::RateKeyKind::Ip,
            per_hour: 1_000_000,
            burst: 100_000,
        },
        sn_core::RateRule {
            action: sn_core::RateAction::Login,
            key: sn_core::RateKeyKind::Name,
            per_hour: 1,
            burst: 1,
        },
    ];
    let limiter = RateLimiter::new(&drain_rules);
    let draining = Accounts::new(
        app.db.app.clone(),
        std::sync::Arc::new(sn_core::IdGen::new(1015).unwrap()),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    let draining = mount(&draining, limiter.clone(), Router::new());
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         SELECT 9000000 + g, 'drain_' || g, false, true, DATE '1990-01-01', 3, 3, 1 \
         FROM generate_series(1, 4096) g",
    )
    .execute(&app.db.owner)
    .await
    .unwrap();
    for n in 1..=4096 {
        limiter
            .check(
                sn_core::RateAction::Login,
                &sn_core::RateKey::Name(format!("drain_{n}")),
            )
            .unwrap();
    }
    let burst_rows = || async {
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed_burst' \
             AND object_id > 9000000",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        rows
    };
    // Sign ups alone first, as the baseline.
    let mut quiet = Vec::new();
    for i in 0..40 {
        let began = Instant::now();
        let resp = send(
            &draining,
            request(
                "POST",
                "/api/v1/auth/signup/password",
                Some(&signup_body(&format!("quiet_{i}"), ADULT_MONTH)),
                None,
            ),
        )
        .await;
        quiet.push(began.elapsed());
        assert_eq!(resp.status, 201);
    }
    summary("POST /auth/signup/password, no burst drain", quiet);
    let mut tasks = Vec::new();
    for n in 1..=4096u32 {
        let router = draining.clone();
        tasks.push(tokio::spawn(async move {
            let body = serde_json::json!({ "username": format!("drain_{n}"), "password": "wrong password!" });
            send(&router, request("POST", "/api/v1/auth/login/password", Some(&body), None)).await.status
        }));
    }
    let queued_at = Instant::now();
    for task in tasks {
        assert_eq!(task.await.unwrap(), 429);
    }
    let mut busy = Vec::new();
    let mut i = 0;
    while burst_rows().await < 4096 {
        let began = Instant::now();
        let resp = send(
            &draining,
            request(
                "POST",
                "/api/v1/auth/signup/password",
                Some(&signup_body(&format!("busy_{i}"), ADULT_MONTH)),
                None,
            ),
        )
        .await;
        busy.push(began.elapsed());
        assert_eq!(resp.status, 201);
        i += 1;
        assert!(
            queued_at.elapsed() < std::time::Duration::from_secs(300),
            "the drain did not finish"
        );
    }
    println!(
        "4,096 pending burst names drained in {:.0} ms",
        queued_at.elapsed().as_secs_f64() * 1e3
    );
    if !busy.is_empty() {
        summary("POST /auth/signup/password, during the burst drain", busy);
    }
}
