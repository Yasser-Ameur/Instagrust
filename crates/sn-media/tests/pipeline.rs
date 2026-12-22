#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The image job from a completed upload to a settled asset, through the harness worker: states,
//! files, blob counts and storage, settling, the lease fence, the retry policy and every hostile
//! fixture (DESIGN 4.9.2, 4.9.3, 4.11; THREAT-MODEL T14, T63).

mod common;

use axum::http::{Method, StatusCode};
use common::db::{Env, generous_limits, test_config};
use common::{image_fixture, worker_env_ready};
use serde_json::{Value, json};
use sn_core::Id;
use sn_jobs::{JobError, LeaseStatus};
use sn_store::BlobStore;

const IMAGE: &str = "media.process_image";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(image_fixture(name)).unwrap()
}

async fn storage(env: &Env, user: Id) -> i64 {
    sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

async fn settled_jobs(env: &Env, media: Id) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT dedup_key, payload::text FROM jobs WHERE kind = 'media.settled' AND dedup_key = $1",
    )
    .bind(format!("settled:{media}"))
    .fetch_all(&env.db.app)
    .await
    .unwrap()
}

/// The state, attempts and timeouts of the image job of `media`.
async fn image_job(env: &Env, media: Id) -> (i16, i32, i32) {
    sqlx::query_as("SELECT state, attempts, timeouts FROM jobs WHERE kind = $1 AND dedup_key = $2")
        .bind(IMAGE)
        .bind(format!("media:{media}"))
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn process_image_to_ready_and_settled() {
    if !worker_env_ready("process_image_to_ready_and_settled") {
        return;
    }
    let Some(env) = Env::new("process_image_to_ready_and_settled").await else {
        return;
    };
    let user = env.user().await;
    let (status, body) = env
        .upload(user, "post_image", "image/jpeg", &fixture("landscape.jpg"))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let media: Id = body["media"]["id"].as_str().unwrap().parse().unwrap();
    let upload = sqlx::query_scalar::<_, i64>("SELECT id FROM uploads WHERE result_media = $1")
        .bind(media.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert!(env.store_staging(&upload.to_string()).is_file());

    let (job, outcome) = env.drive(IMAGE).await.unwrap();
    assert_eq!(outcome, Ok(()));
    assert_eq!(env.media_state(media).await, (2, None));
    let files = env.files_of(media).await;
    assert_eq!(files.len(), 3);
    let mut total = 0;
    for name in &files {
        assert_eq!(env.refcount(*name).await, Some(1));
        total += std::fs::metadata(env.blob_path(*name)).unwrap().len() as i64;
    }
    let (byte_size, staging): (i64, Option<String>) =
        sqlx::query_as("SELECT byte_size, staging_file FROM media_assets WHERE id = $1")
            .bind(media.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!(byte_size, total);
    assert_eq!(staging, None);
    assert_eq!(storage(&env, user).await, total);
    assert!(
        !env.store_staging(&upload.to_string()).exists(),
        "the staging file is gone"
    );
    assert!(
        !env.store.work_dir(job.id).exists(),
        "the work folder is gone"
    );
    assert_eq!(settled_jobs(&env, media).await.len(), 1);

    let (status, _, view) = env
        .json(user, Method::GET, &format!("/media/{media}"), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["state"], "ready");
    assert_eq!(
        (view["width"].clone(), view["height"].clone()),
        (json!(1200), json!(800))
    );
    let widths: Vec<u64> = view["renditions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["width"].as_u64().unwrap())
        .collect();
    assert_eq!(widths, vec![1080, 640, 320]);
    for r in view["renditions"].as_array().unwrap() {
        assert!(
            r["url"]
                .as_str()
                .unwrap()
                .starts_with("https://media.test/m/")
        );
    }
    assert!(view["thumbhash"].as_str().is_some());
    let image = env.media.image_ref(media).await.unwrap().unwrap();
    assert_eq!(
        (image.width, image.height, image.renditions.len()),
        (1200, 800, 3)
    );
    assert_eq!(
        env.metrics
            .render()
            .matches("sn_media_worker_exit_total{code=\"ok\"} 1")
            .count(),
        1
    );
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settled_payload_literal() {
    if !worker_env_ready("settled_payload_literal") {
        return;
    }
    let Some(env) = Env::new("settled_payload_literal").await else {
        return;
    };
    let user = env.user().await;
    let good = env.image(user, &fixture("small.png")).await;
    let bad = env.image(user, &fixture("tiny.gif")).await;
    env.drain(IMAGE).await;
    for media in [good, bad] {
        let jobs = settled_jobs(&env, media).await;
        assert_eq!(jobs.len(), 1);
        let (dedup, payload) = &jobs[0];
        assert_eq!(dedup, &format!("settled:{media}"));
        let value: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(value, json!({"media_id": media.to_string()}));
        assert_eq!(value.as_object().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lease_lost_does_not_move_state() {
    if !worker_env_ready("lease_lost_does_not_move_state") {
        return;
    }
    let Some(env) = Env::new("lease_lost_does_not_move_state").await else {
        return;
    };
    let user = env.user().await;
    let media = env.image(user, &fixture("landscape.jpg")).await;
    let handler = env.handler(IMAGE);
    let stale = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    // The lease passes and another runner takes the job: the first runner's token is stale.
    sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(stale.id.as_i64())
        .execute(&env.db.app)
        .await
        .unwrap();
    env.queue.reap_expired().await.unwrap();
    let fresh = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_ne!(stale.lease_token, fresh.lease_token);

    let _ = handler.run(&stale).await;
    assert_eq!(
        env.media_state(media).await,
        (0, None),
        "the stale runner moved nothing"
    );
    assert!(env.files_of(media).await.is_empty());
    assert!(settled_jobs(&env, media).await.is_empty());
    assert_eq!(env.queue.complete(&stale).await.unwrap(), LeaseStatus::Lost);

    assert_eq!(
        handler.run(&fresh).await.map_err(|e| format!("{e:?}")),
        Ok(())
    );
    assert_eq!(env.media_state(media).await.0, 2);
    // A stale runner that wakes up after the asset settled changes nothing either.
    let _ = handler.run(&stale).await;
    assert_eq!(env.media_state(media).await.0, 2);
    assert_eq!(env.queue.complete(&fresh).await.unwrap(), LeaseStatus::Held);
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn media_retry_policy() {
    if !worker_env_ready("media_retry_policy") {
        return;
    }
    let Some(env) = Env::new("media_retry_policy").await else {
        return;
    };
    let user = env.user().await;

    // A deterministic failure is final at once: one attempt, failed, settled.
    let gif = env.image(user, &fixture("tiny.gif")).await;
    let (_, outcome) = env.drive(IMAGE).await.unwrap();
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        env.media_state(gif).await,
        (3, Some("unsupported_format".to_owned()))
    );
    assert_eq!(image_job(&env, gif).await, (2, 1, 0));
    assert_eq!(settled_jobs(&env, gif).await.len(), 1);

    // An internal error (a hostile reply) goes back to uploaded and is retried up to 8 times,
    // then the dead job fails the asset with `internal` and settles it.
    let hostile = env.image(user, b"test-mode-escape").await;
    for attempt in 1..=8 {
        sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = $1 AND state = 0")
            .bind(IMAGE)
            .execute(&env.db.app)
            .await
            .unwrap();
        let (_, outcome) = env.drive(IMAGE).await.unwrap();
        assert!(
            outcome.unwrap_err().starts_with("Retryable"),
            "attempt {attempt}"
        );
        if attempt < 8 {
            assert_eq!(
                env.media_state(hostile).await,
                (0, None),
                "attempt {attempt}"
            );
            assert!(settled_jobs(&env, hostile).await.is_empty());
        }
    }
    assert_eq!(image_job(&env, hostile).await.0, 3, "dead after 8 attempts");
    assert_eq!(
        env.media_state(hostile).await,
        (3, Some("internal".to_owned()))
    );
    assert_eq!(settled_jobs(&env, hostile).await.len(), 1);

    // A timeout goes back to uploaded and is retried once; the second timeout is final, with
    // code timeout, settled by the dead job's hook.
    let hang = env.image(user, b"test-mode-hang").await;
    let (job, outcome) = env.drive(IMAGE).await.unwrap();
    assert!(outcome.unwrap_err().starts_with("RetryOnce"));
    assert_eq!(env.media_state(hang).await, (0, None));
    assert_eq!(image_job(&env, hang).await, (0, 1, 1));
    let handler = env.handler(IMAGE);
    let second = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(second.id, job.id);
    let err = JobError::RetryOnce("timeout: the worker did not answer within 30 s".to_owned());
    assert_eq!(
        env.queue
            .fail(&second, &err, handler.as_ref())
            .await
            .unwrap(),
        LeaseStatus::Held
    );
    assert_eq!(image_job(&env, hang).await.0, 3);
    assert_eq!(env.media_state(hang).await, (3, Some("timeout".to_owned())));
    assert_eq!(settled_jobs(&env, hang).await.len(), 1);

    // A job whose process died at its last attempt is failed by the runner without running.
    let dying = env.image(user, &fixture("small.png")).await;
    sqlx::query("UPDATE jobs SET attempts = max_attempts WHERE dedup_key = $1")
        .bind(format!("media:{dying}"))
        .execute(&env.db.app)
        .await
        .unwrap();
    let spent = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    let err = JobError::Permanent("lease expired at max attempts".to_owned());
    env.queue
        .fail(&spent, &err, handler.as_ref())
        .await
        .unwrap();
    assert_eq!(
        env.media_state(dying).await,
        (3, Some("internal".to_owned()))
    );
    assert_eq!(settled_jobs(&env, dying).await.len(), 1);
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_fixtures_end_in_the_right_state() {
    if !worker_env_ready("hostile_fixtures_end_in_the_right_state") {
        return;
    }
    let mut cfg = test_config();
    cfg.max_open_media_per_user = 100;
    let Some(env) = Env::with("hostile_fixtures", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let cases: &[(&str, Option<&str>)] = &[
        ("landscape.jpg", None),
        ("small.png", None),
        ("alpha.png", None),
        ("still.webp", None),
        ("orient6_gps.jpg", None),
        ("iccp_bomb.png", None),
        ("bad_crc.png", Some("corrupt")),
        ("truncated.jpg", Some("corrupt")),
        ("bomb.png", Some("too_many_pixels")),
        ("bomb_64mp.png", Some("too_many_pixels")),
        ("bomb.jpg", Some("too_many_pixels")),
        ("rgba16_7071.png", Some("too_many_pixels")),
        ("wrong_magic.jpg", Some("unsupported_format")),
        ("tiny.gif", Some("unsupported_format")),
        ("animated.webp", Some("unsupported_format")),
    ];
    let mut assets = Vec::new();
    for (name, expected) in cases {
        assets.push((env.image(user, &fixture(name)).await, *name, *expected));
    }
    // Hostile workers: an output flood is a permanent `too_large`; a reply naming paths outside
    // `out` or files that do not match is `internal`, retried.
    let flood = env.image(user, b"test-mode-many-files").await;
    let escape = env.image(user, b"test-mode-absolute").await;
    let wrong = env.image(user, b"test-mode-wrong-size").await;
    for _ in 0..cases.len() + 3 {
        let _ = env.drive(IMAGE).await.unwrap();
        env.check_invariant(true).await;
    }
    for (media, name, expected) in assets {
        let (state, failure) = env.media_state(media).await;
        match expected {
            None => assert_eq!((state, failure), (2, None), "{name}"),
            Some(code) => {
                assert_eq!((state, failure.as_deref()), (3, Some(code)), "{name}");
                assert!(env.files_of(media).await.is_empty(), "{name}");
            }
        }
        assert_eq!(settled_jobs(&env, media).await.len(), 1, "{name}");
    }
    assert_eq!(
        env.media_state(flood).await,
        (3, Some("too_large".to_owned()))
    );
    for media in [escape, wrong] {
        assert_eq!(
            env.media_state(media).await,
            (0, None),
            "back to uploaded for a retry"
        );
        assert_eq!(image_job(&env, media).await.0, 0);
    }
    // Nothing is left in staging but the two uploads that wait for their retry.
    let staging = env.store.staging_path("x").parent().unwrap().to_path_buf();
    let left: Vec<_> = std::fs::read_dir(staging)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_bytes_from_two_users_share_one_blob() {
    if !worker_env_ready("identical_bytes_from_two_users_share_one_blob") {
        return;
    }
    let Some(env) = Env::new("identical_bytes_two_users").await else {
        return;
    };
    let alice = env.user().await;
    let bob = env.user().await;
    let bytes = fixture("landscape.jpg");
    let a = env.image(alice, &bytes).await;
    let b = env.image(bob, &bytes).await;
    env.drain(IMAGE).await;
    let files = env.files_of(a).await;
    assert_eq!(
        files,
        env.files_of(b).await,
        "the same renditions, the same blobs"
    );
    for name in &files {
        assert_eq!(env.refcount(*name).await, Some(2));
    }
    assert!(storage(&env, alice).await > 0);
    assert_eq!(storage(&env, alice).await, storage(&env, bob).await);

    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, a).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(storage(&env, alice).await, 0);
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    for name in &files {
        assert_eq!(env.refcount(*name).await, Some(1));
        let bytes = env.store.read_range(*name, 0..16).await.unwrap();
        assert_eq!(bytes.len(), 16, "bob's rendition is still readable");
    }
    let (status, _, view) = env
        .json(bob, Method::GET, &format!("/media/{b}"), Value::Null)
        .await;
    assert_eq!(
        (status, view["state"].clone()),
        (StatusCode::OK, json!("ready"))
    );
    let (status, _, _) = env
        .json(alice, Method::GET, &format!("/media/{a}"), Value::Null)
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a deleted asset is gone for its owner too"
    );
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quotas() {
    if !worker_env_ready("quotas") {
        return;
    }
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 100_000;
    cfg.quota_total_bytes = 200_000;
    let Some(env) = Env::with("quotas", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let bytes = fixture("landscape.jpg");
    let media = env.image(user, &bytes).await;
    env.drain(IMAGE).await;
    let stored = storage(&env, user).await;
    assert!(stored > 0);
    let (status, _, view) = env
        .json(user, Method::GET, "/me/storage", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["total_bytes"], json!(stored));
    assert_eq!(view["day_bytes"], json!(bytes.len()));

    // Daily: declared bytes started today.
    let (status, body) = env
        .create(
            user,
            "post_image",
            100_000 - bytes.len() as u64 + 1,
            "image/jpeg",
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "quota_exceeded");
    assert_eq!(body["error"]["extra"], json!({"quota": "daily"}));

    // Total: stored bytes, with today's declared bytes counted as on their way in. Other
    // stored bytes leave 1000 bytes of room.
    let other = 200_000 - stored - 1000;
    sqlx::query(
        "UPDATE user_storage SET day = day - 1, day_bytes = 0, total_bytes = total_bytes + $2 \
         WHERE user_id = $1",
    )
    .bind(user.as_i64())
    .bind(other)
    .execute(&env.db.app)
    .await
    .unwrap();
    let (status, body) = env.create(user, "post_image", 1001, "image/jpeg").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "total"}));

    // A release returns the asset's storage, and the same upload then fits.
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, media).await.unwrap();
    env.media.release(&mut tx, media).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        storage(&env, user).await,
        other,
        "released once, however often called"
    );
    let (status, body) = env.create(user, "post_image", 1001, "image/jpeg").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unattached_media_released() {
    if !worker_env_ready("unattached_media_released") {
        return;
    }
    let Some(env) = Env::new("unattached_media_released").await else {
        return;
    };
    let user = env.user().await;
    let kept = env.image(user, &fixture("landscape.jpg")).await;
    let dropped = env.image(user, &fixture("small.png")).await;
    let failed = env.image(user, &fixture("tiny.gif")).await;
    env.drain(IMAGE).await;
    let mut tx = env.db.app.begin().await.unwrap();
    let summaries = env.media.attach(&mut tx, user, &[kept]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].media_id, kept);
    assert_eq!(summaries[0].state, sn_media::MediaState::Ready);
    assert_eq!(summaries[0].purpose, sn_media::UploadPurpose::PostImage);
    sqlx::query("UPDATE media_assets SET created_at = now() - interval '25 hours'")
        .execute(&env.db.app)
        .await
        .unwrap();
    let before = storage(&env, user).await;
    let dropped_files = env.files_of(dropped).await;
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(env.media_state(kept).await.0, 2, "an attached asset stays");
    assert_eq!(env.media_state(dropped).await.0, 4);
    assert_eq!(env.media_state(failed).await.0, 4);
    for name in dropped_files {
        assert_eq!(env.refcount(name).await, Some(0));
    }
    assert!(storage(&env, user).await < before);
    // Attaching twice, someone else's asset or a deleted one is refused.
    let stranger = env.user().await;
    let mut tx = env.db.app.begin().await.unwrap();
    let err = env
        .media
        .attach(&mut tx, stranger, &[kept])
        .await
        .unwrap_err();
    assert_eq!(err.code, sn_core::ErrorCode::NotFound);
    let err = env
        .media
        .attach(&mut tx, user, &[dropped])
        .await
        .unwrap_err();
    assert_eq!(err.code, sn_core::ErrorCode::NotFound);
    let err = env.media.attach(&mut tx, user, &[kept]).await.unwrap_err();
    assert_eq!(err.code, sn_core::ErrorCode::ValidationFailed);
    tx.rollback().await.unwrap();
    env.check_invariant(true).await;
    env.check_storage().await;
}

/// Waits on a gate of the store for up to 30 s, off the runtime's threads.
async fn reached(paused: std::sync::mpsc::Receiver<()>) -> bool {
    tokio::task::spawn_blocking(move || {
        paused
            .recv_timeout(std::time::Duration::from_secs(30))
            .is_ok()
    })
    .await
    .unwrap()
}

/// The lease is lost after the asset moved to processing and before the store transaction: the
/// stale run is held between its worker and its transaction while the job is reclaimed and the
/// fresh run gets as far, then the stale run goes first. It writes no state, no file rows, no
/// blob rows and no storage; the fresh run then finishes the job in its second attempt, and each
/// run's work folder goes with it.
#[tokio::test(flavor = "multi_thread")]
async fn lease_lost_after_start_writes_nothing() {
    if !worker_env_ready("lease_lost_after_start_writes_nothing") {
        return;
    }
    let Some(env) = Env::new("lease_lost_after_start").await else {
        return;
    };
    let user = env.user().await;
    let media = env.image(user, &fixture("landscape.jpg")).await;
    let handler = env.handler(IMAGE);
    let stale = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    let (stale_paused, stale_release) = env.gate_tmp();
    let run_stale = {
        let (handler, job) = (handler.clone(), stale.clone());
        tokio::spawn(async move { handler.run(&job).await.map_err(|e| format!("{e:?}")) })
    };
    assert!(
        reached(stale_paused).await,
        "the stale run never reached its store"
    );
    assert_eq!(
        env.media_state(media).await,
        (1, None),
        "the stale run started"
    );
    sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(stale.id.as_i64())
        .execute(&env.db.app)
        .await
        .unwrap();
    env.queue.reap_expired().await.unwrap();
    let fresh = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_ne!(stale.lease_token, fresh.lease_token);
    let (fresh_paused, fresh_release) = env.gate_tmp();
    let run_fresh = {
        let (handler, job) = (handler.clone(), fresh.clone());
        tokio::spawn(async move { handler.run(&job).await.map_err(|e| format!("{e:?}")) })
    };
    let fresh_reached = reached(fresh_paused).await;
    stale_release.send(()).unwrap();
    let _ = run_stale.await.unwrap();
    assert!(fresh_reached, "the fresh run never reached its store");
    assert_eq!(
        env.media_state(media).await,
        (1, None),
        "the stale run moved no state"
    );
    assert!(env.files_of(media).await.is_empty(), "no file rows");
    assert!(settled_jobs(&env, media).await.is_empty(), "no settling");
    let (blob_rows, stored): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM blobs), \
           (SELECT coalesce(sum(total_bytes), 0)::bigint FROM user_storage)",
    )
    .fetch_one(&env.db.app)
    .await
    .unwrap();
    assert_eq!((blob_rows, stored), (0, 0), "no blob rows and no storage");
    assert_eq!(env.queue.complete(&stale).await.unwrap(), LeaseStatus::Lost);

    fresh_release.send(()).unwrap();
    assert_eq!(run_fresh.await.unwrap(), Ok(()));
    assert_eq!(env.queue.complete(&fresh).await.unwrap(), LeaseStatus::Held);
    assert_eq!(env.media_state(media).await, (2, None));
    assert_eq!(image_job(&env, media).await, (2, 2, 0), "two attempts");
    let left: Vec<_> = std::fs::read_dir(env.root.join("work"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "work folders left: {left:?}");
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// The runner hands an image job it dropped at shutdown to the handler's `stopped`, which removes
/// that lease's work folder before the runner releases the job.
#[tokio::test(flavor = "multi_thread")]
async fn image_stopped_removes_its_work_folder() {
    let Some(env) = Env::new("image_stopped_removes_its_work_folder").await else {
        return;
    };
    let user = env.user().await;
    env.image(user, &fixture("landscape.jpg")).await;
    let handler = env.handler(IMAGE);
    let job = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    let work = env
        .root
        .join("work")
        .join(format!("{}-{}", job.id, job.lease_token));
    std::fs::create_dir_all(work.join("out")).unwrap();
    std::fs::write(work.join("out").join("img_1080.jpg"), b"partial").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), handler.stopped(&job))
        .await
        .unwrap();
    assert!(!work.exists(), "{work:?} left");
}

/// `upload.gc` removes the work folders of leases no longer held and keeps the folder of a held
/// lease and any folder whose name is not a lease's.
#[tokio::test(flavor = "multi_thread")]
async fn stale_work_folders_swept() {
    let Some(env) = Env::new("stale_work_folders_swept").await else {
        return;
    };
    let user = env.user().await;
    env.image(user, &fixture("landscape.jpg")).await;
    let handler = env.handler(IMAGE);
    let held = env
        .queue
        .claim(&[IMAGE], handler.lease(), 1, handler.per_owner())
        .await
        .unwrap()
        .pop()
        .unwrap();
    let work = env.root.join("work");
    let held_dir = work.join(format!("{}-{}", held.id, held.lease_token));
    let lost_dir = work.join(format!("{}-{}", held.id, held.lease_token + 1000));
    let unknown_dir = work.join("123-456");
    let other_dir = work.join("not-a-lease");
    for dir in [&held_dir, &lost_dir, &unknown_dir, &other_dir] {
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("out").join("file"), b"x").unwrap();
    }
    env.run_periodic("upload.gc").await.unwrap();
    assert!(held_dir.is_dir(), "a held lease keeps its folder");
    assert!(!lost_dir.exists(), "a lost lease's folder goes");
    assert!(!unknown_dir.exists(), "a finished job's folder goes");
    assert!(other_dir.is_dir(), "a folder that is not a lease's stays");
}

/// The photo of an Instant is processed like a post image and has no address anywhere: its files
/// carry an extension the media host never serves, no view lists them, no placeholder is kept, and
/// only the reads made for the Instants routes reach the bytes.
#[tokio::test(flavor = "multi_thread")]
async fn an_instant_photo_has_no_address_and_keeps_nothing_that_names_it() {
    if !worker_env_ready("an_instant_photo_has_no_address_and_keeps_nothing_that_names_it") {
        return;
    }
    let Some(env) =
        Env::new("an_instant_photo_has_no_address_and_keeps_nothing_that_names_it").await
    else {
        return;
    };
    let user = env.user().await;
    // The camera makes a JPEG, so a PNG is no photo of an Instant.
    let (png, _) = env.create(user, "instant_image", 1000, "image/png").await;
    assert_eq!(png, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (status, body) = env
        .upload(
            user,
            "instant_image",
            "image/jpeg",
            &fixture("landscape.jpg"),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let media: Id = body["media"]["id"].as_str().unwrap().parse().unwrap();
    let (_, outcome) = env.drive(IMAGE).await.unwrap();
    assert_eq!(outcome, Ok(()));
    assert_eq!(env.media_state(media).await, (2, None));
    // Every file is under the private extension, which the media host answers 404 for.
    let files = env.files_of(media).await;
    assert_eq!(files.len(), 3);
    for name in &files {
        assert_eq!(name.ext, sn_store::Ext::Private);
        assert!(env.blob_path(*name).to_string_lossy().ends_with(".priv"));
    }
    // The view says it is ready and lists nothing: no rendition, no poster, no placeholder.
    let (status, _, view) = env
        .json(user, Method::GET, &format!("/media/{media}"), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["state"], "ready");
    assert_eq!(view["renditions"], json!([]));
    assert!(
        view["thumbhash"].is_null() && view["poster"].is_null(),
        "{view}"
    );
    assert!(!view.to_string().contains("https://media.test"), "{view}");
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT thumbhash FROM media_assets WHERE id = $1")
            .bind(media.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!(stored, None, "no placeholder of the photo is kept");
    // The reads of the Instants routes reach the bytes: the largest rendition, a whole JPEG.
    let (bytes, width, _) = env.media.read_image(media).await.unwrap().unwrap();
    assert_eq!((width, bytes.starts_with(&[0xFF, 0xD8])), (1080, true));
    let mut conn = env.db.app.acquire().await.unwrap();
    let place = env
        .media
        .image_source(&mut conn, media)
        .await
        .unwrap()
        .unwrap();
    drop(conn);
    assert_eq!(
        (place.ext, place.width, place.bytes),
        (7, 1080, bytes.len() as u64)
    );
    assert_eq!(
        env.media.read_private(&place.key, place.ext).await.unwrap(),
        Some(bytes)
    );
    // Nothing else can be read this way: not a public extension, not another purpose's photo.
    assert_eq!(env.media.read_private(&place.key, 1).await.unwrap(), None);
    let post = env.image(user, &fixture("landscape.jpg")).await;
    assert!(env.media.read_image(post).await.unwrap().is_none());
    // Released, the asset keeps no placeholder and no hash of the original.
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, media).await.unwrap();
    tx.commit().await.unwrap();
    let (state, thumb, hash): (i16, Option<Vec<u8>>, Vec<u8>) =
        sqlx::query_as("SELECT state, thumbhash, content_hash FROM media_assets WHERE id = $1")
            .bind(media.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!((state, thumb, hash.len()), (4, None, 0));
    // A post image keeps its own on release, as before.
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, post).await.unwrap();
    tx.commit().await.unwrap();
    let hash: Vec<u8> = sqlx::query_scalar("SELECT content_hash FROM media_assets WHERE id = $1")
        .bind(post.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(hash.len(), 32);
}
