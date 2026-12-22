#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! The assembled server: the origin check and its place before the session layer, health,
//! readiness, meta, the rotated cookie through the whole stack, the development media host and
//! the request metrics.

mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use sn_core::{Id, RateAction, RateKey, RateKeyKind, RateRule, SignupMode};

/// The writes of the route table of DESIGN 4.4.3, as (method, path under `/api/v1`), each id
/// written as 1.
fn spec_writes() -> Vec<(String, String)> {
    let design = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/spec/DESIGN.md"),
    )
    .unwrap();
    let mut writes = Vec::new();
    for line in design.lines() {
        let Some(rest) = line.strip_prefix("| ") else {
            continue;
        };
        let Some((method, rest)) = rest.split_once(' ') else {
            continue;
        };
        if !["POST", "PUT", "PATCH", "DELETE"].contains(&method) || !rest.starts_with('/') {
            continue;
        }
        let path = rest.split_once(' ').map_or(rest, |(p, _)| p);
        let path: Vec<String> = path
            .split('/')
            .map(|seg| {
                if seg.starts_with('{') {
                    "1".to_owned()
                } else {
                    seg.to_owned()
                }
            })
            .collect();
        writes.push((method.to_owned(), format!("/api/v1{}", path.join("/"))));
    }
    writes.sort();
    writes.dedup();
    writes
}

/// The writes of `spec_writes` the assembled router serves: from the application's own origin,
/// a route answers anything but 405 and the fallback's empty 404.
async fn router_writes(app: &sn_api::App) -> Vec<(String, String)> {
    let mut served = Vec::new();
    for (method, path) in spec_writes() {
        let resp = Call::new(&method, &path).json(json!({})).send(app).await;
        let fallback = resp.status == 404 && resp.bytes.is_empty();
        if resp.status != 405 && !fallback {
            served.push((method, path));
        }
    }
    served
}

#[tokio::test(flavor = "multi_thread")]
async fn origin_check() {
    let Some(env) = Env::new("origin_check").await else {
        return;
    };
    let app = env.app();
    let writes = router_writes(app).await;
    // The routes that write; a smaller set means the probe lost its way.
    assert!(writes.len() >= 17, "{writes:?}");
    for (method, path) in &writes {
        for origin in [Some(FOREIGN), None, Some("https://app.test.evil.test")] {
            let resp = Call::new(method, path)
                .origin(origin)
                .json(json!({}))
                .send(app)
                .await;
            assert_eq!(
                (resp.status, resp.code().as_str()),
                (403, "forbidden"),
                "{method} {path} from {origin:?}"
            );
        }
    }
    // SSE checks the Origin only when one is sent.
    let resp = Call::new("GET", "/api/v1/stream/counters")
        .origin(Some(FOREIGN))
        .send(app)
        .await;
    assert_eq!(resp.status, 403, "the counter stream from a foreign origin");
    let resp = Call::new("GET", "/api/v1/stream/counters")
        .origin(None)
        .send(app)
        .await;
    assert_ne!(resp.status, 403, "the counter stream without an Origin");
    // Reads carry no check.
    let resp = Call::new("GET", "/api/v1/meta")
        .origin(Some(FOREIGN))
        .send(app)
        .await;
    assert_eq!(resp.status, 200, "a read from a foreign origin");
    // The application's own origin passes.
    let resp = Call::new("POST", "/api/v1/auth/signup/password")
        .json(signup_body("ada"))
        .send(app)
        .await;
    assert_eq!(resp.status, 201, "{}", resp.text());
    env.finish().await;
}

/// A write from a foreign origin is refused on a path of every mounted router and on paths no
/// router serves, so no route escapes the origin check, whatever was mounted.
#[tokio::test(flavor = "multi_thread")]
async fn origin_check_covers_every_router_and_unknown_paths() {
    let (built, _root) = offline("origin_every_router", |_| {}).await;
    for (method, path) in [
        ("POST", "/api/v1/auth/signup/password"),
        ("POST", "/api/v1/uploads"),
        ("PUT", "/api/v1/users/1/follow"),
        ("POST", "/api/v1/posts"),
        ("POST", "/api/v1/meta"),
        ("POST", "/m/blobs/x"),
        ("POST", "/api/v1/nowhere"),
        ("POST", "/nowhere"),
        ("DELETE", "/"),
    ] {
        let resp = Call::new(method, path)
            .origin(Some(FOREIGN))
            .json(json!({}))
            .send(&built.app)
            .await;
        assert_eq!(
            (resp.status, resp.code().as_str()),
            (403, "forbidden"),
            "{method} {path}"
        );
    }
    stop(built).await;
}

/// A session lookup while the database refuses connections answers 503 `unavailable`, like a
/// pool that times out, not 500: here the database stops accepting connections, and the server
/// opens its pool afresh.
#[tokio::test(flavor = "multi_thread")]
async fn session_lookup_refused_by_the_database_is_unavailable() {
    use sqlx::Connection;

    let Some(env) = Env::new("session_refused").await else {
        return;
    };
    let alter = |allow: bool| {
        format!(
            "ALTER DATABASE \"{}\" WITH ALLOW_CONNECTIONS {allow}",
            env.db.name
        )
    };
    // A database cannot refuse connections to itself: the owner says so from another one.
    let mut admin = sqlx::PgConnection::connect_with(
        &env.db
            .owner
            .connect_options()
            .as_ref()
            .clone()
            .database("postgres"),
    )
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(alter(false)))
        .execute(&mut admin)
        .await
        .unwrap();
    let fresh = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(env.db.app.connect_options().as_ref().clone());
    let root = scratch("session_refused_fresh");
    let built = sn_api::build(test_config(&root), fresh).await.unwrap();
    let resp = Call::new("GET", "/api/v1/me")
        .sid(&"a".repeat(43))
        .send(&built.app)
        .await;
    sqlx::query(sqlx::AssertSqlSafe(alter(true)))
        .execute(&mut admin)
        .await
        .unwrap();
    drop(admin);
    assert_eq!(
        (resp.status, resp.code().as_str()),
        (503, "unavailable"),
        "{}",
        resp.text()
    );
    assert_eq!(resp.header("retry-after").as_deref(), Some("1"));
    stop(built).await;
    env.finish().await;
}

/// The assembled server sweeps the rate limiter: its gauge `sn_rate_limiter_keys` reports the
/// keys, falls once they go idle, and the sweep ends with the shutdown.
#[tokio::test(flavor = "multi_thread")]
async fn assembled_server_sweeps_idle_limiter_keys_and_stops() {
    let root = scratch("limiter_sweep");
    let mut cfg = test_config(&root);
    // One admission a second with a burst of one: a key is idle a second after its request.
    cfg.limits = vec![RateRule {
        action: RateAction::Search,
        key: RateKeyKind::User,
        per_hour: 3600,
        burst: 1,
    }];
    let built = sn_api::build_with_sweep(cfg, dead_pool(), Duration::from_millis(50))
        .await
        .unwrap();
    let (limiter, metrics) = (built.state.limiter.clone(), built.state.metrics.clone());
    let add_keys = || {
        for n in 0..50 {
            assert!(
                limiter
                    .check(RateAction::Search, &RateKey::User(Id::from_i64(n)))
                    .is_ok()
            );
        }
    };
    let gauge = || {
        metrics
            .render()
            .lines()
            .find_map(|l| l.strip_prefix("sn_rate_limiter_keys ").map(str::to_owned))
    };
    let wait_for = |want: &'static str| {
        let gauge = &gauge;
        async move {
            let deadline = Instant::now() + Duration::from_secs(5);
            while gauge().as_deref() != Some(want) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            gauge()
        }
    };
    add_keys();
    assert_eq!(wait_for("50").await.as_deref(), Some("50"), "keys reported");
    assert_eq!(wait_for("0").await.as_deref(), Some("0"), "idle keys swept");
    assert_eq!(limiter.tracked_keys(), 0);

    let _ = built.shutdown.send(true);
    for task in built.background {
        tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("a background task outlived the shutdown")
            .unwrap();
    }
    add_keys();
    // Past the keys' idle time, twenty sweep periods and more: nothing sweeps them now.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        limiter.tracked_keys(),
        50,
        "the sweep outlived the shutdown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn origin_before_session() {
    let Some(env) = Env::new("origin_before_session").await else {
        return;
    };
    let app = env.app();
    let sid = signup(app, "grace").await;
    // A session due for rotation and for its visit to be recorded: a session lookup would
    // change the row.
    age_session(&env.db, &sid).await;
    let before = session_row(&env.db, &sid).await;
    let resp = Call::new("POST", "/api/v1/auth/logout")
        .origin(Some(FOREIGN))
        .sid(&sid)
        .json(json!({}))
        .send(app)
        .await;
    assert_eq!((resp.status, resp.code().as_str()), (403, "forbidden"));
    assert_eq!(resp.sid(), None, "a refused request sets no cookie");
    assert_eq!(
        session_row(&env.db, &sid).await,
        before,
        "the session was ended, rotated or touched before the origin check"
    );
    // The same request from the application's origin reaches the session.
    let resp = Call::new("POST", "/api/v1/auth/logout")
        .sid(&sid)
        .json(json!({}))
        .send(app)
        .await;
    assert_eq!(resp.status, 204, "{}", resp.text());
    assert!(
        session_row(&env.db, &sid).await.3.is_some(),
        "logout ended it"
    );
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn readyz_reports_database() {
    let Some(env) = Env::new("readyz_reports_database").await else {
        return;
    };
    let resp = Call::new("GET", "/api/v1/readyz").send(env.app()).await;
    assert_eq!((resp.status, resp.text().as_str()), (200, "ok"));
    let resp = Call::new("GET", "/api/v1/healthz").send(env.app()).await;
    assert_eq!((resp.status, resp.text().as_str()), (200, "ok"));

    // No database at all.
    let mut state = env.built.state.clone();
    state.pool = dead_pool();
    let dead = sn_api::test_app(state);
    let resp = Call::new("GET", "/api/v1/readyz").send(&dead).await;
    assert_eq!((resp.status, resp.code().as_str()), (503, "unavailable"));
    let resp = Call::new("GET", "/api/v1/healthz").send(&dead).await;
    assert_eq!(
        resp.status, 200,
        "the process is alive without its database"
    );

    // A database that does not answer within 500 ms: every connection of the pool is held.
    let busy_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(30))
        .connect_with(env.db.app.connect_options().as_ref().clone())
        .await
        .unwrap();
    let held = busy_pool.acquire().await.unwrap();
    let mut state = env.built.state.clone();
    state.pool = busy_pool.clone();
    let busy = sn_api::test_app(state);
    let started = Instant::now();
    let resp = Call::new("GET", "/api/v1/readyz").send(&busy).await;
    let took = started.elapsed();
    assert_eq!(resp.status, 503);
    assert!(
        took >= Duration::from_millis(450) && took < Duration::from_secs(3),
        "readyz gave up after {took:?}, not about 500 ms"
    );
    drop(held);
    let resp = Call::new("GET", "/api/v1/readyz").send(&busy).await;
    assert_eq!(resp.status, 200, "ready again once a connection is free");
    busy_pool.close().await;
    env.finish().await;
}

/// Every figure the notice shows comes out of `/meta` as configured, so changing the file changes
/// the page; the audit log's is never below the three years the database keeps.
#[tokio::test(flavor = "multi_thread")]
async fn meta_reports_the_retention_as_configured() {
    let (built, _root) = offline("meta_retention", |cfg| {
        cfg.safety.export_ttl_days = 3;
        cfg.safety.audit_retention_days = 2000;
        cfg.safety.report_retention_days = 400;
        cfg.safety.notification_retention_days = 20;
        cfg.safety.evidence_hold_days = 60;
        cfg.chat.message_retention_days = 9;
        cfg.auth.session_absolute_days = 45;
        cfg.auth.session_idle_days = 12;
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&built.app).await;
    assert_eq!(
        resp.json()["retention"],
        json!({
            "export_link_days": 3,
            "audit_log_days": 2000,
            "report_days": 400,
            "notification_days": 20,
            "evidence_days": 60,
            "chat_message_days": 9,
            "session_days": 45,
            "session_idle_days": 12,
        })
    );
    stop(built).await;
    let (low, _root) = offline("meta_retention_floor", |cfg| {
        cfg.safety.audit_retention_days = 30;
        cfg.safety.evidence_hold_days = 90;
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&low.app).await;
    assert_eq!(resp.json()["retention"]["audit_log_days"], 1095);
    stop(low).await;
}

/// The operator's details and the erasure wait come out of `/meta` exactly as configured, and
/// `published` turns true once the four required keys are given.
#[tokio::test(flavor = "multi_thread")]
async fn meta_reports_the_operator_and_the_erasure_wait() {
    let (built, _root) = offline("meta_operator", |cfg| {
        cfg.safety.deletion_grace_days = 14;
        cfg.operator.name = "Example Association".to_owned();
        cfg.operator.postal_address = "1 Example Street\n1000 Example City".to_owned();
        cfg.operator.privacy_contact = "privacy@example.org".to_owned();
        cfg.operator.supervisory_authority_name = "Example Authority".to_owned();
        cfg.operator.supervisory_authority_url = "https://dpa.example.org/".to_owned();
        cfg.operator.country = "Examplia".to_owned();
        cfg.operator.dpo_contact = "mailto:dpo@example.org".to_owned();
        cfg.operator.transfers = "none".to_owned();
        cfg.operator.contact_languages = "English, French".to_owned();
        cfg.operator.processors = "Example Hosting Ltd".to_owned();
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&built.app).await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    let body = resp.json();
    assert_eq!(body["deletion_grace_days"], 14);
    assert_eq!(
        body["operator"],
        json!({
            "published": true,
            "name": "Example Association",
            "postal_address": "1 Example Street\n1000 Example City",
            "privacy_contact": "privacy@example.org",
            "supervisory_authority_name": "Example Authority",
            "supervisory_authority_url": "https://dpa.example.org/",
            "country": "Examplia",
            "eu_representative": null,
            "dpo_contact": "mailto:dpo@example.org",
            "transfers": "none",
            "contact_languages": "English, French",
            "processors": "Example Hosting Ltd",
        })
    );
    // One required key short: the details are given as far as they go, but not published.
    let (partial, _root) = offline("meta_operator_partial", |cfg| {
        cfg.operator.name = "Example Association".to_owned();
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&partial.app).await;
    assert_eq!(resp.json()["operator"]["published"], false);
    assert_eq!(resp.json()["operator"]["name"], "Example Association");
    stop(partial).await;
    stop(built).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn meta_reports_modes_and_source() {
    let (built, _root) = offline("meta", |cfg| {
        cfg.http.source_url = "https://example.org/source-of-this-build".to_owned();
        cfg.auth.signup_mode = SignupMode::Invite;
        cfg.auth.terms_version = 3;
        cfg.auth.min_age_years = 17;
        cfg.chat.enabled = true;
        cfg.feed.ranked_enabled = true;
        cfg.instants.archive_days = 30;
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&built.app).await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(
        resp.json(),
        json!({
            "product_name": sn_core::PRODUCT_NAME,
            "source_url": "https://example.org/source-of-this-build",
            "licence": "AGPL-3.0",
            "terms_version": 3,
            "min_age": 17,
            "signup_mode": "invite",
            // Chat and the ranked feed are served as configured; video is off in the tests'
            // configuration.
            "chat_enabled": true,
            "video_enabled": false,
            "ranked_enabled": true,
            // How long an author keeps their instants: `instants.archive_days` as configured.
            "instants_archive_days": 30,
            // Where an attachment is fetched from: `storage.public_media_prefix` as configured.
            "public_media_prefix": "http://localhost:8080/m/",
            // The wait before an account is erased, as configured; the delete screen turns it
            // into a date.
            "deletion_grace_days": 30,
            // Nothing is configured, so every detail is null and the notice says so.
            "operator": {
                "published": false,
                "name": null,
                "postal_address": null,
                "privacy_contact": null,
                "supervisory_authority_name": null,
                "supervisory_authority_url": null,
                "country": null,
                "eu_representative": null,
                "dpo_contact": null,
                "transfers": null,
                "contact_languages": null,
                "processors": null,
            },
            // The retention of the example configuration; the audit log's figure is never
            // below the three years the database keeps.
            "retention": {
                "export_link_days": 7,
                "audit_log_days": 1095,
                "report_days": 1095,
                "notification_days": 180,
                "evidence_days": 90,
                "chat_message_days": 30,
                "session_days": 90,
                "session_idle_days": 30,
            },
            // The limits the screens put in words, as configured.
            "limits": {
                "max_video_duration_ms": 60000,
                "signup_resume_minutes": 10,
                "identity_reset_session_hours": 24,
            },
            // Learned ranking is off in the example configuration, and then no days are given.
            "rank_stage2": false,
            "rank_configured": false,
            // How long a note is served: `sn_social::NOTE_TTL_HOURS`.
            "note_hours": 24,
        })
    );
    let (off, _root) = offline("meta_ranked_off", |cfg| cfg.feed.ranked_enabled = false).await;
    let resp = Call::new("GET", "/api/v1/meta").send(&off.app).await;
    assert_eq!(resp.json()["ranked_enabled"], false);
    stop(off).await;
    for mode in [SignupMode::Open, SignupMode::Closed] {
        let (built, _root) = offline("meta_mode", |cfg| cfg.auth.signup_mode = mode).await;
        let resp = Call::new("GET", "/api/v1/meta").send(&built.app).await;
        let want = if mode == SignupMode::Open {
            "open"
        } else {
            "closed"
        };
        assert_eq!(resp.json()["signup_mode"], want);
        stop(built).await;
    }
    stop(built).await;
}

/// The limits the screens name follow the file, and the learned ranking is published with the
/// days its files are kept only when it can order a feed.
#[tokio::test(flavor = "multi_thread")]
async fn meta_reports_the_limits_and_the_learned_ranking() {
    let (built, _root) = offline("meta_limits", |cfg| {
        cfg.media.max_video_duration_ms = 90_000;
        cfg.auth.signup_resume_minutes = 25;
        cfg.auth.identity_reset_session_hours = 72;
    })
    .await;
    let resp = Call::new("GET", "/api/v1/meta").send(&built.app).await;
    assert_eq!(
        resp.json()["limits"],
        json!({
            "max_video_duration_ms": 90_000,
            "signup_resume_minutes": 25,
            "identity_reset_session_hours": 72,
        })
    );
    stop(built).await;
    // The three states of the learned ranking: not configured, configured with files that load,
    // configured without usable files (missing, or past the days). `rank_configured` follows the
    // configuration, `rank_stage2` whether a model really orders the feeds, and the days are
    // published whenever it is configured.
    let model = include_str!("../../sn-feed/tests/fixtures/recipe_model.txt");
    let folder = |name: &str, age: Option<Duration>| {
        let dir = std::env::temp_dir().join(format!("sn-api-meta-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(age) = age {
            for file in [
                "model_completed.txt",
                "model_rewatch.txt",
                "model_shared.txt",
                "model_commented.txt",
                "model_fast_skip.txt",
                "model_not_interested.txt",
                "user_vectors.snv",
                "item_vectors.snv",
            ] {
                // the two vector files hold one row of two values each
                let bytes = if file.ends_with(".snv") {
                    let mut v = b"SNV1".to_vec();
                    v.extend_from_slice(&2u32.to_le_bytes());
                    v.extend_from_slice(&1u64.to_le_bytes());
                    v.extend_from_slice(&1i64.to_le_bytes());
                    v.extend_from_slice(&1.0f32.to_le_bytes());
                    v.extend_from_slice(&0.0f32.to_le_bytes());
                    v
                } else {
                    model.as_bytes().to_vec()
                };
                std::fs::write(dir.join(file), bytes).unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(dir.join(file))
                    .unwrap()
                    .set_modified(std::time::SystemTime::now() - age)
                    .unwrap();
            }
        }
        dir.to_string_lossy().into_owned()
    };
    let day = Duration::from_secs(86_400);
    for (name, ranked, enabled, dir, stage2, configured) in [
        (
            "meta_stage2_off",
            true,
            false,
            folder("off", None),
            false,
            false,
        ),
        (
            "meta_stage2_ranked_off",
            false,
            true,
            folder("rof", Some(day)),
            false,
            false,
        ),
        (
            "meta_stage2_loaded",
            true,
            true,
            folder("ok", Some(day)),
            true,
            true,
        ),
        (
            "meta_stage2_missing",
            true,
            true,
            folder("none", None),
            false,
            true,
        ),
        (
            "meta_stage2_stale",
            true,
            true,
            folder("old", Some(20 * day)),
            false,
            true,
        ),
    ] {
        let (built, _root) = offline(name, |cfg| {
            cfg.feed.ranked_enabled = ranked;
            cfg.rank.enabled = enabled;
            cfg.rank.records_days = Some(14);
            cfg.rank.model_dir = dir.clone();
            cfg.rank.value_model = Some(sn_core::ValueModelConfig {
                completion: 5.0,
                rewatch: 3.0,
                share: 4.5,
                comment: 13.5,
                save: 0.0,
                fast_skip: -2.0,
                not_interested: -50.0,
            });
        })
        .await;
        let body = Call::new("GET", "/api/v1/meta")
            .send(&built.app)
            .await
            .json();
        assert_eq!(body["rank_stage2"], stage2, "{name}");
        assert_eq!(body["rank_configured"], configured, "{name}");
        if configured {
            assert_eq!(body["rank_records_days"], 14, "{name}");
        } else {
            assert!(body.get("rank_records_days").is_none(), "{name}: {body}");
        }
        stop(built).await;
    }
}

/// Video is processed (`media.process_video` is registered), so `/meta` reports what
/// `Media::video_available` finds: on where ffmpeg, ffprobe and the sandbox are there, and a
/// video upload refused as unavailable where they are not (DESIGN 4.15).
#[tokio::test(flavor = "multi_thread")]
async fn video_follows_what_the_media_check_finds() {
    let Some(env) = Env::with("video_check", |cfg| {
        cfg.media.video_enabled = true;
        cfg.media.ffmpeg = "ffmpeg".into();
        cfg.media.ffprobe = "ffprobe".into();
    })
    .await
    else {
        return;
    };
    let available = env.built.state.media.video_available();
    let meta = Call::new("GET", "/api/v1/meta").send(env.app()).await;
    assert_eq!(meta.json()["video_enabled"], available, "{}", meta.text());
    let sid = signup(env.app(), "ana").await;
    let resp = Call::new("POST", "/api/v1/uploads")
        .sid(&sid)
        .json(json!({"purpose": "post_video", "byte_size": 1000, "content_type": "video/mp4"}))
        .send(env.app())
        .await;
    if available {
        assert_eq!(resp.status, 201, "{}", resp.text());
    } else {
        assert_eq!(
            (resp.status, resp.code()),
            (503, "unavailable".to_owned()),
            "{}",
            resp.text()
        );
    }
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rotated_cookie_set() {
    let Some(env) = Env::new("rotated_cookie_set").await else {
        return;
    };
    let app = env.app();
    let sid = signup(app, "linus").await;
    let resp = Call::new("GET", "/api/v1/me").sid(&sid).send(app).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.sid(), None, "a fresh session is not rotated");

    age_session(&env.db, &sid).await;
    let resp = Call::new("GET", "/api/v1/me").sid(&sid).send(app).await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    let rotated = resp.sid().expect("the rotated token reaches the response");
    assert_ne!(rotated, sid);
    assert_eq!(rotated.len(), 43);
    assert_eq!(resp.header("cache-control").as_deref(), Some("no-store"));
    let cookie = resp.header("set-cookie").unwrap();
    for attribute in ["Path=/", "HttpOnly", "Secure", "SameSite=Lax"] {
        assert!(cookie.contains(attribute), "{cookie} lacks {attribute}");
    }
    let resp = Call::new("GET", "/api/v1/me").sid(&rotated).send(app).await;
    assert_eq!(resp.status, 200, "the new token works");
    assert_eq!(resp.sid(), None);
    env.finish().await;
}

/// The bytes of a blob file the development media host serves, under its shard folders.
fn put_blob(root: &std::path::Path, hex: &str, ext: &str, bytes: &[u8]) -> String {
    let rel = format!("{}/{}/{hex}.{ext}", &hex[..2], &hex[2..4]);
    let path = root.join("blobs").join(&rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    format!("/m/{rel}")
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_media_cors_and_range() {
    let (built, root) = offline("dev_media", |_| {}).await;
    let app = &built.app;
    let bytes: Vec<u8> = (0u8..100).collect();
    let hex = "ab".repeat(32);
    let url = put_blob(&root, &hex, "jpg", &bytes);
    std::fs::write(root.join("blob_key.secret.copy"), b"secret").unwrap();

    let resp = Call::new("GET", &url)
        .sid("x".repeat(43).as_str())
        .send(app)
        .await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.bytes, bytes);
    let expected = [
        ("access-control-allow-origin", ORIGIN),
        (
            "access-control-expose-headers",
            "Content-Range, Content-Length, Accept-Ranges",
        ),
        ("cross-origin-resource-policy", "cross-origin"),
        ("cache-control", "public, max-age=31536000, immutable"),
        ("x-content-type-options", "nosniff"),
        ("accept-ranges", "bytes"),
        ("content-type", "image/jpeg"),
    ];
    for (name, value) in expected {
        assert_eq!(resp.header(name).as_deref(), Some(value), "{name}");
    }
    assert_eq!(resp.header("set-cookie"), None);
    assert_eq!(resp.header("vary"), None);
    assert_eq!(resp.header("content-disposition"), None);

    let resp = Call::new("GET", &url)
        .header("range", "bytes=2-5")
        .send(app)
        .await;
    assert_eq!(resp.status, 206);
    assert_eq!(resp.bytes, &bytes[2..=5]);
    assert_eq!(
        resp.header("content-range").as_deref(),
        Some("bytes 2-5/100")
    );
    assert_eq!(
        resp.header("access-control-allow-origin").as_deref(),
        Some(ORIGIN)
    );

    let resp = Call::new("GET", &url)
        .header("range", "bytes=97-")
        .send(app)
        .await;
    assert_eq!((resp.status, resp.bytes.as_slice()), (206, &bytes[97..]));
    let resp = Call::new("GET", &url)
        .header("range", "bytes=-3")
        .send(app)
        .await;
    assert_eq!((resp.status, resp.bytes.as_slice()), (206, &bytes[97..]));
    assert_eq!(
        resp.header("content-range").as_deref(),
        Some("bytes 97-99/100")
    );
    let resp = Call::new("GET", &url)
        .header("range", "bytes=90-1000")
        .send(app)
        .await;
    assert_eq!((resp.status, resp.bytes.as_slice()), (206, &bytes[90..]));
    let resp = Call::new("GET", &url)
        .header("range", "bytes=100-")
        .send(app)
        .await;
    assert_eq!(resp.status, 416);
    assert_eq!(resp.header("content-range").as_deref(), Some("bytes */100"));

    let resp = Call::new("HEAD", &url).send(app).await;
    assert_eq!(resp.status, 200);
    assert!(resp.bytes.is_empty());
    assert_eq!(resp.header("content-length").as_deref(), Some("100"));

    let resp = Call::new("OPTIONS", &url).send(app).await;
    assert_eq!(resp.status, 204);
    for (name, value) in [
        ("access-control-allow-origin", ORIGIN),
        ("access-control-allow-methods", "GET, HEAD"),
        ("access-control-allow-headers", "Range"),
        ("access-control-max-age", "86400"),
    ] {
        assert_eq!(
            resp.header(name).as_deref(),
            Some(value),
            "preflight {name}"
        );
    }

    let attachment = put_blob(&root, &"cd".repeat(32), "bin", b"ciphertext");
    let resp = Call::new("GET", &attachment).send(app).await;
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.header("content-disposition").as_deref(),
        Some("attachment")
    );

    // The photo of an Instant is stored under an extension the media host never serves: the same
    // 404 as for a blob that is not there, so no address of it is ever worth keeping.
    let private = put_blob(&root, &"12".repeat(32), "priv", b"a photo of an instant");
    let resp = Call::new("GET", &private).send(app).await;
    assert_eq!(resp.status, 404, "a private blob is not served");
    assert_eq!(
        resp.bytes,
        Call::new("GET", &format!("/m/12/12/{}.priv", "13".repeat(32)))
            .send(app)
            .await
            .bytes,
        "the answer is the one of a missing blob"
    );

    // Only a blob's own path is served.
    for path in [
        "/m/blob_key.secret.copy".to_owned(),
        "/m/../blob_key.secret.copy".to_owned(),
        "/m/ab/cd/..%2F..%2F..%2Fblob_key.secret.copy".to_owned(),
        format!("/m/cd/ab/{hex}.jpg"),
        format!("/m/ab/cd/{hex}.png"),
        format!("/m/ab/cd/{}.jpg", "AB".repeat(32)),
        format!("/m/ab/cd/{hex}.jpg/x"),
        format!("/m/ab/cd/{}.jpg", "ef".repeat(32)),
    ] {
        let resp = Call::new("GET", &path).send(app).await;
        assert_eq!(resp.status, 404, "{path}");
    }
    stop(built).await;

    let (built, root) = offline("dev_media_off", |cfg| cfg.http.dev_serve_media = false).await;
    let url = put_blob(&root, &hex, "jpg", &bytes);
    let resp = Call::new("GET", &url).send(&built.app).await;
    assert_eq!(resp.status, 404, "production serves no media");
    stop(built).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_carry_an_id_and_are_counted() {
    let (built, _root) = offline("request_metrics", |c| c.http.dev_serve_media = true).await;
    let a = Call::new("GET", "/api/v1/healthz").send(&built.app).await;
    let b = Call::new("GET", "/api/v1/healthz").send(&built.app).await;
    let (a, b) = (
        a.header("x-request-id").unwrap(),
        b.header("x-request-id").unwrap(),
    );
    assert_eq!(a.len(), 32);
    assert!(
        a.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(a, b);
    let resp = Call::new("GET", "/api/v1/users/12/followers")
        .send(&built.app)
        .await;
    assert_eq!(resp.status, 401);
    // Every answer carries an id: a refused origin, a session that cannot be looked up (the
    // pool reaches no database), an unknown path and the development media host.
    for (call, status) in [
        (
            Call::new("POST", "/api/v1/posts")
                .origin(Some(FOREIGN))
                .json(json!({})),
            403,
        ),
        (
            Call::new("GET", "/api/v1/me").sid("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            503,
        ),
        (Call::new("GET", "/nowhere"), 404),
        (Call::new("GET", "/m/aa/missing.jpg"), 404),
    ] {
        let resp = call.send(&built.app).await;
        assert_eq!(resp.status, status, "{}", resp.text());
        assert!(
            resp.header("x-request-id").is_some(),
            "an answer {status} without X-Request-Id"
        );
    }

    let resp = Call::new("GET", "/metrics")
        .send_to(built.metrics_app.clone())
        .await;
    assert_eq!(resp.status, 200);
    let text = resp.text();
    for line in [
        "sn_http_requests_total{route=\"/api/v1/healthz\",status=\"200\"} 2",
        "sn_http_requests_total{route=\"/api/v1/users/{user_id}/followers\",status=\"401\"} 1",
        "sn_http_request_duration_us_count{route=\"/api/v1/healthz\"} 2",
        // A refused origin is answered before routing, so it counts under `unmatched`.
        "sn_http_requests_total{route=\"unmatched\",status=\"403\"} 1",
        "sn_http_requests_total{route=\"/api/v1/me\",status=\"503\"} 1",
        "sn_http_requests_total{route=\"unmatched\",status=\"404\"} 1",
        "sn_http_requests_total{route=\"/m/{*rel_path}\",status=\"404\"} 1",
    ] {
        assert!(text.contains(line), "no {line} in\n{text}");
    }
    assert!(text.contains("sn_db_pool_in_use"), "{text}");
    #[cfg(target_os = "linux")]
    {
        let rss = text
            .lines()
            .find_map(|l| l.strip_prefix("sn_process_resident_bytes "))
            .expect("resident memory exported");
        assert!(rss.parse::<u64>().unwrap() > 1_000_000, "{rss}");
    }
    // The metrics listener serves nothing else, and the application no metrics.
    let resp = Call::new("GET", "/api/v1/meta")
        .send_to(built.metrics_app.clone())
        .await;
    assert_eq!(resp.status, 404);
    let resp = Call::new("GET", "/metrics").send(&built.app).await;
    assert_eq!(resp.status, 404);
    stop(built).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dev_media_streams_and_head_reads_nothing() {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let (built, root) = offline("dev_media_stream", |_| {}).await;
    // A megabyte: served in pieces, never read whole into memory.
    let bytes: Vec<u8> = (0..1_048_576u32).map(|i| (i % 251) as u8).collect();
    let hex = "cd".repeat(32);
    let url = put_blob(&root, &hex, "jpg", &bytes);

    let request = |method: &str, range: Option<&str>| {
        let mut builder = Request::builder().method(method).uri(url.as_str());
        if let Some(range) = range {
            builder = builder.header("range", range);
        }
        builder.body(Body::empty()).unwrap()
    };
    for (range, status, want) in [
        (None, 200, &bytes[..]),
        (Some("bytes=1000-899999"), 206, &bytes[1000..900_000]),
    ] {
        let resp = built
            .app
            .clone()
            .into_service()
            .oneshot(request("GET", range))
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), status);
        assert_eq!(
            resp.headers()["content-length"].to_str().unwrap(),
            want.len().to_string()
        );
        let mut body = resp.into_body();
        let (mut frames, mut got) = (0, Vec::new());
        while let Some(frame) = body.frame().await {
            if let Ok(data) = frame.unwrap().into_data() {
                frames += 1;
                got.extend_from_slice(&data);
            }
        }
        assert_eq!(got, want, "{range:?}");
        assert!(frames > 1, "{range:?}: the body came in {frames} piece");
    }

    // HEAD answers the headers of GET from the file's metadata and reads none of it.
    let resp = built
        .app
        .clone()
        .into_service()
        .oneshot(request("HEAD", None))
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers()["content-length"].to_str().unwrap(),
        bytes.len().to_string()
    );
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(body.is_empty());
    stop(built).await;
    let _ = std::fs::remove_dir_all(&root);
}

/// A request that needs an id after serve halted its generator, having lost its node lock,
/// answers 503 with Retry-After: the restart that follows serves it again (DESIGN 4.2.1).
#[tokio::test(flavor = "multi_thread")]
async fn minting_after_a_halt_is_unavailable() {
    let Some(env) = Env::new("minting_halted").await else {
        return;
    };
    let app = env.app();
    let ada = signup(app, "ada").await;
    let _bob = signup(app, "bob").await;
    let profile = Call::new("GET", "/api/v1/users/by-username/bob")
        .sid(&ada)
        .send(app)
        .await;
    assert_eq!(profile.status, 200, "{}", profile.text());
    let bob_id = profile.json()["user"]["id"].as_str().unwrap().to_owned();
    let follow = format!("/api/v1/users/{bob_id}/follow");

    env.built.ids.halt();
    let calls = [
        // A user id and a session id (sn-accounts).
        Call::new("POST", "/api/v1/auth/signup/password").json(signup_body("cyrus")),
        // A session id.
        Call::new("POST", "/api/v1/auth/login/password")
            .json(json!({"username": "ada", "password": PASSWORD})),
        // An upload id (sn-media).
        Call::new("POST", "/api/v1/uploads").sid(&ada).json(
            json!({"purpose": "post_image", "byte_size": 1000, "content_type": "image/jpeg"}),
        ),
        // A notification id, minted inside the follow's transaction (sn-graph).
        Call::new("PUT", &follow).sid(&ada).json(json!({})),
    ];
    for call in calls {
        let (method, path) = (call.method, call.path);
        let resp = call.send(app).await;
        assert_eq!(
            (resp.status, resp.code()),
            (503, "unavailable".to_owned()),
            "{method} {path}: {}",
            resp.text()
        );
        assert_eq!(
            resp.header("retry-after").as_deref(),
            Some("1"),
            "{method} {path}"
        );
        // The same message whichever crate minted: the database was not the cause.
        assert_eq!(
            resp.json()["error"]["message"],
            "try again shortly",
            "{method} {path}"
        );
    }
    env.finish().await;
}

/// The backup the server serves names its blob under the configured media prefix, which the
/// assembly hands to sn-devices (`Devices::set_public_media_prefix`).
#[tokio::test]
async fn backup_blob_url_carries_the_configured_media_prefix() {
    let Some(env) = Env::new("backup_blob_url").await else {
        return;
    };
    let app = env.app();
    let sid = signup(app, "ana").await;
    let user: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'ana'")
        .fetch_one(&env.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, signature_key) VALUES (777, $1, 'phone', $2)",
    )
    .bind(user)
    .bind(vec![5u8; 32])
    .execute(&env.db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO backups (user_id, device_id, blob_key, byte_size, kdf_salt, format_version) \
         VALUES ($1, 777, $2, 10, $3, 1)",
    )
    .bind(user)
    .bind(vec![0xabu8; 32])
    .bind(vec![1u8; 16])
    .execute(&env.db.owner)
    .await
    .unwrap();
    let resp = Call::new("GET", "/api/v1/me/backup")
        .sid(&sid)
        .send(app)
        .await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    let hex = "ab".repeat(32);
    assert_eq!(
        resp.json()["blob_url"],
        format!("http://localhost:8080/m/ab/ab/{hex}.bin")
    );
    env.finish().await;
}
