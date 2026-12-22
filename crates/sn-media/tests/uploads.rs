#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The upload routes on a real database: resumable `PUT` by offset, the size, type, quota, open
//! asset and rate refusals, completion, and what another user's ids answer (DESIGN 4.4.3, 4.9.1;
//! THREAT-MODEL T13, section 8).

mod common;

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, StatusCode};
use common::db::{Env, generous_limits, test_config};
use common::image_fixture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_core::Id;

fn landscape() -> Vec<u8> {
    std::fs::read(image_fixture("landscape.jpg")).unwrap()
}

fn upload_id(body: &Value) -> String {
    body["upload_id"].as_str().unwrap().to_owned()
}

async fn head(env: &Env, user: Id, upload: &str) -> (StatusCode, Option<u64>) {
    let (status, headers, body) = env
        .call(
            Some(user),
            Method::HEAD,
            &format!("/uploads/{upload}"),
            &[],
            Vec::new(),
        )
        .await;
    assert!(body.is_empty(), "HEAD carries no body");
    let offset = headers
        .get("upload-offset")
        .map(|v| v.to_str().unwrap().parse().unwrap());
    (status, offset)
}

#[tokio::test]
async fn upload_resume_by_offset() {
    let Some(env) = Env::new("upload_resume_by_offset").await else {
        return;
    };
    let user = env.user().await;
    let bytes = landscape();
    let (status, body) = env
        .create(user, "post_image", bytes.len() as u64, "image/jpeg")
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["max_bytes"], json!(bytes.len()));
    let upload = upload_id(&body);
    assert_eq!(
        head(&env, user, &upload).await,
        (StatusCode::NO_CONTENT, Some(0))
    );

    let cut = 5000;
    let (status, headers, _) = env.put(user, &upload, 0, &bytes[..cut]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers["upload-offset"], cut.to_string().as_str());
    // The client lost the reply: it asks where to resume, and sends the rest from there.
    assert_eq!(
        head(&env, user, &upload).await,
        (StatusCode::NO_CONTENT, Some(cut as u64))
    );
    let (status, headers, _) = env.put(user, &upload, cut as u64, &bytes[cut..]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers["upload-offset"], bytes.len().to_string().as_str());

    let (status, body) = env.complete(user, &upload).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["media"]["state"], "uploaded");
    assert_eq!(body["media"]["kind"], "image");
    let media: i64 = body["media"]["id"].as_str().unwrap().parse().unwrap();
    let hash: Vec<u8> = sqlx::query_scalar("SELECT content_hash FROM media_assets WHERE id = $1")
        .bind(media)
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(
        hash,
        Sha256::digest(&bytes).to_vec(),
        "the two pieces were joined in order"
    );
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn offset_mismatch_409() {
    let Some(env) = Env::new("offset_mismatch_409").await else {
        return;
    };
    let user = env.user().await;
    let (_, body) = env
        .create(user, "chat_attachment", 100, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, &[1; 10]).await.0,
        StatusCode::NO_CONTENT
    );
    for wrong in [0, 5, 11, 20, 1000] {
        let (status, headers, body) = env.put(user, &upload, wrong, &[2; 10]).await;
        assert_eq!(status, StatusCode::CONFLICT, "offset {wrong}");
        assert_eq!(body["error"]["code"], "offset_mismatch");
        assert_eq!(body["error"]["extra"]["offset"], json!(10));
        assert_eq!(headers["upload-offset"], "10");
    }
    // A missing or malformed header is a bad request, not a mismatch.
    let (status, _, _) = env
        .call(
            Some(user),
            Method::PUT,
            &format!("/uploads/{upload}"),
            &[],
            vec![1],
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = env
        .call(
            Some(user),
            Method::PUT,
            &format!("/uploads/{upload}"),
            &[("upload-offset", "-1".to_owned())],
            vec![1],
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        head(&env, user, &upload).await.1,
        Some(10),
        "nothing was appended"
    );
}

#[tokio::test]
async fn declared_size_cap_413() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = u64::MAX / 4;
    cfg.quota_total_bytes = u64::MAX / 4;
    let Some(env) = Env::with("declared_size_cap_413", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let cfg = env.cfg.clone();
    for (purpose, kind, cap) in [
        ("post_image", "image/jpeg", cfg.max_image_bytes),
        ("avatar", "image/png", cfg.max_image_bytes),
        (
            "chat_attachment",
            "application/octet-stream",
            cfg.max_attachment_bytes,
        ),
        (
            "history_archive",
            "application/octet-stream",
            cfg.max_archive_bytes,
        ),
        ("backup", "application/octet-stream", cfg.max_archive_bytes),
    ] {
        let (status, body) = env.create(user, purpose, cap + 1, kind).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{purpose}: {body}");
        assert_eq!(body["error"]["code"], "payload_too_large");
        let (status, body) = env.create(user, purpose, cap, kind).await;
        assert_eq!(status, StatusCode::CREATED, "{purpose} at its cap: {body}");
    }
    let (status, _) = env.create(user, "post_image", 0, "image/jpeg").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "an empty upload");
    let (status, _, _) = env
        .json(
            user,
            Method::POST,
            "/uploads",
            json!({"purpose": "post_image", "byte_size": 10, "content_type": "image/jpeg", "owner_id": "1"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown field");
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn put_longer_than_declared_413_and_keeps_the_offset() {
    let Some(env) = Env::new("put_longer_than_declared").await else {
        return;
    };
    let user = env.user().await;
    let (_, body) = env
        .create(user, "chat_attachment", 10, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, &[1; 4]).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, _, body) = env.put(user, &upload, 4, &[2; 7]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(
        head(&env, user, &upload).await.1,
        Some(4),
        "the refused body left no byte"
    );
    let len = std::fs::metadata(env.store_staging(&upload)).unwrap().len();
    assert_eq!(len, 4, "the staging file holds only the accepted bytes");
    // The upload goes on from where it was.
    assert_eq!(
        env.put(user, &upload, 4, &[2; 6]).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(env.complete(user, &upload).await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn put_shorter_than_declared_then_complete_409() {
    let Some(env) = Env::new("put_shorter_then_complete").await else {
        return;
    };
    let user = env.user().await;
    let (_, body) = env
        .create(user, "chat_attachment", 100, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, &[1; 50]).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, body) = env.complete(user, &upload).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert_eq!(
        head(&env, user, &upload).await.1,
        Some(50),
        "still receiving"
    );
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn put_in_one_byte_chunks() {
    let Some(env) = Env::new("put_in_one_byte_chunks").await else {
        return;
    };
    let user = env.user().await;
    let bytes: Vec<u8> = (0..64u8).collect();
    let (_, body) = env
        .create(user, "chat_attachment", 64, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    for (i, b) in bytes.iter().enumerate() {
        let (status, headers, _) = env.put(user, &upload, i as u64, &[*b]).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(headers["upload-offset"], (i + 1).to_string().as_str());
    }
    let (status, body) = env.complete(user, &upload).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut hasher = env.keys.hasher();
    hasher.update(&bytes);
    let expected = sn_store::BlobName {
        key: hasher.finish(),
        ext: sn_store::Ext::Bin,
    };
    assert_eq!(body["blob"], expected.to_api());
    assert_eq!(body["byte_size"], json!(64));
    assert_eq!(std::fs::read(env.blob_path(expected)).unwrap(), bytes);
    env.check_invariant(true).await;
}

#[tokio::test]
async fn put_after_complete_404() {
    let Some(env) = Env::new("put_after_complete_404").await else {
        return;
    };
    let user = env.user().await;
    let (_, body) = env
        .create(user, "chat_attachment", 3, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, b"abc").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(env.complete(user, &upload).await.0, StatusCode::CREATED);
    let (status, _, body) = env.put(user, &upload, 3, b"d").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _, _) = env.put(user, &upload, 0, b"x").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn content_type_per_purpose_415() {
    let Some(env) = Env::new("content_type_per_purpose_415").await else {
        return;
    };
    let user = env.user().await;
    for (purpose, kind) in [
        ("post_image", "video/mp4"),
        ("post_image", "image/gif"),
        ("avatar", "application/octet-stream"),
        ("chat_attachment", "image/jpeg"),
        ("backup", "text/html"),
        ("post_video", "image/png"),
        ("reel_video", "application/octet-stream"),
    ] {
        let (status, body) = env.create(user, purpose, 10, kind).await;
        assert_eq!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{purpose} {kind}: {body}"
        );
        assert_eq!(body["error"]["code"], "unsupported_media_type");
    }
    for (purpose, kind) in [
        ("post_image", "image/jpeg"),
        ("post_image", "image/png"),
        ("post_image", "image/webp"),
        ("avatar", "image/webp"),
        ("chat_attachment", "application/octet-stream"),
        ("history_archive", "application/octet-stream"),
        ("backup", "application/octet-stream"),
    ] {
        let (status, body) = env.create(user, purpose, 10, kind).await;
        assert_eq!(status, StatusCode::CREATED, "{purpose} {kind}: {body}");
    }
    // Video needs ffmpeg and a usable sandbox, which this configuration turned off (DESIGN 4.15).
    let (status, body) = env.create(user, "post_video", 10, "video/mp4").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn open_media_cap() {
    let mut cfg = test_config();
    cfg.max_open_media_per_user = 2;
    let Some(env) = Env::with("open_media_cap", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let other = env.user().await;
    let bytes = landscape();
    let mut uploads = Vec::new();
    for _ in 0..3 {
        let (status, body) = env
            .create(user, "post_image", bytes.len() as u64, "image/jpeg")
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let upload = upload_id(&body);
        assert_eq!(
            env.put(user, &upload, 0, &bytes).await.0,
            StatusCode::NO_CONTENT
        );
        uploads.push(upload);
    }
    assert_eq!(
        env.complete(user, &uploads[0]).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        env.complete(user, &uploads[1]).await.0,
        StatusCode::ACCEPTED
    );
    let (status, body) = env.complete(user, &uploads[2]).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(body["error"]["extra"], json!({"limit": "open_media"}));
    let (status, body) = env
        .create(user, "post_image", bytes.len() as u64, "image/jpeg")
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["extra"], json!({"limit": "open_media"}));
    // Ciphertext purposes make no asset, and another user has a cap of their own.
    let (status, _) = env
        .create(user, "chat_attachment", 10, "application/octet-stream")
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = env.upload(other, "post_image", "image/jpeg", &bytes).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM media_assets WHERE owner_id = $1 AND state IN (0, 1)",
    )
    .bind(user.as_i64())
    .fetch_one(&env.db.app)
    .await
    .unwrap();
    assert_eq!(open, 2);
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn complete_enqueues_job_in_same_tx() {
    let Some(env) = Env::new("complete_enqueues_job_in_same_tx").await else {
        return;
    };
    let user = env.user().await;
    let media = env.image(user, &landscape()).await;
    let jobs: Vec<(String, String, Option<i64>, String, i32, bool)> = sqlx::query_as(
        "SELECT j.kind, j.dedup_key, j.owner_id, j.payload::text, j.max_attempts, \
                j.created_at = m.created_at \
         FROM jobs j, media_assets m WHERE m.id = $1",
    )
    .bind(media.as_i64())
    .fetch_all(&env.db.app)
    .await
    .unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let (kind, dedup, owner, payload, max_attempts, same_tx) = &jobs[0];
    assert_eq!(kind, "media.process_image");
    assert_eq!(dedup, &format!("media:{media}"));
    assert_eq!(*owner, Some(user.as_i64()));
    assert_eq!(
        serde_json::from_str::<Value>(payload).unwrap(),
        json!({"media_id": media.to_string()})
    );
    assert_eq!(*max_attempts, 8);
    // now() is the start of the transaction, so equal times mean one transaction wrote both.
    assert!(
        same_tx,
        "the job and the asset were written by one transaction"
    );
    let state: (i16, i16) = sqlx::query_as(
        "SELECT u.state, m.state FROM uploads u JOIN media_assets m ON m.id = u.result_media \
         WHERE m.id = $1",
    )
    .bind(media.as_i64())
    .fetch_one(&env.db.app)
    .await
    .unwrap();
    assert_eq!(state, (1, 0), "upload complete, asset uploaded");
}

#[tokio::test]
async fn complete_twice_in_parallel_makes_one_media_and_one_job() {
    let Some(env) = Env::new("complete_twice_in_parallel").await else {
        return;
    };
    let user = env.user().await;
    let bytes = landscape();
    for _ in 0..5 {
        let (_, body) = env
            .create(user, "post_image", bytes.len() as u64, "image/jpeg")
            .await;
        let upload = upload_id(&body);
        env.put(user, &upload, 0, &bytes).await;
        let (a, b) = tokio::join!(env.complete(user, &upload), env.complete(user, &upload));
        // The second answers the first's answer, or 409 while the first is still running.
        for (status, body) in [&a, &b] {
            assert!(
                *status == StatusCode::ACCEPTED || *status == StatusCode::CONFLICT,
                "{status} {body}"
            );
        }
        let again = env.complete(user, &upload).await;
        assert_eq!(again.0, StatusCode::ACCEPTED, "{}", again.1);
        for (status, body) in [&a, &b] {
            if *status == StatusCode::ACCEPTED {
                assert_eq!(
                    body["media"]["id"], again.1["media"]["id"],
                    "one asset for one upload"
                );
            }
        }
    }
    let (media, jobs): (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM media_assets), (SELECT count(*) FROM jobs)")
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!((media, jobs), (5, 5));

    let (_, body) = env
        .create(user, "chat_attachment", 5, "application/octet-stream")
        .await;
    let upload = upload_id(&body);
    env.put(user, &upload, 0, b"hello").await;
    let (a, b) = tokio::join!(env.complete(user, &upload), env.complete(user, &upload));
    let again = env.complete(user, &upload).await;
    assert_eq!(again.0, StatusCode::CREATED, "{}", again.1);
    for (status, body) in [&a, &b] {
        assert!(
            *status == StatusCode::CREATED || *status == StatusCode::CONFLICT,
            "{status} {body}"
        );
        if *status == StatusCode::CREATED {
            assert_eq!(body, &again.1);
        }
    }
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn other_users_upload_404() {
    let Some(env) = Env::new("other_users_upload_404").await else {
        return;
    };
    let owner = env.user().await;
    let stranger = env.user().await;
    let (_, body) = env
        .create(owner, "chat_attachment", 10, "application/octet-stream")
        .await;
    let theirs = upload_id(&body);
    env.put(owner, &theirs, 0, &[1; 5]).await;
    let unknown = "123456789";
    let media = env.image(owner, &landscape()).await;

    let put_theirs = env.put(stranger, &theirs, 5, &[1; 5]).await;
    let put_unknown = env.put(stranger, unknown, 5, &[1; 5]).await;
    assert_eq!(put_theirs.0, StatusCode::NOT_FOUND);
    assert_eq!(
        (put_theirs.0, &put_theirs.2),
        (put_unknown.0, &put_unknown.2)
    );
    assert!(
        put_theirs.1.get("upload-offset").is_none(),
        "no offset leaks"
    );
    assert_eq!(
        head(&env, stranger, &theirs).await,
        (StatusCode::NOT_FOUND, None)
    );
    assert_eq!(
        head(&env, stranger, unknown).await,
        (StatusCode::NOT_FOUND, None)
    );
    let complete_theirs = env.complete(stranger, &theirs).await;
    let complete_unknown = env.complete(stranger, unknown).await;
    assert_eq!(complete_theirs.0, StatusCode::NOT_FOUND);
    assert_eq!(complete_theirs, complete_unknown);
    let media_theirs = env
        .call(
            Some(stranger),
            Method::GET,
            &format!("/media/{media}"),
            &[],
            Vec::new(),
        )
        .await;
    let media_unknown = env
        .call(
            Some(stranger),
            Method::GET,
            &format!("/media/{unknown}"),
            &[],
            Vec::new(),
        )
        .await;
    assert_eq!(media_theirs.0, StatusCode::NOT_FOUND);
    assert_eq!(
        (media_theirs.0, media_theirs.2),
        (media_unknown.0, media_unknown.2)
    );
    for path in ["/media/abc", "/media/0123", "/media/-1"] {
        let (status, _, _) = env
            .call(Some(stranger), Method::GET, path, &[], Vec::new())
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(
        env.put(stranger, "abc", 0, b"x").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.put(stranger, "0123", 0, b"x").await.0,
        StatusCode::NOT_FOUND
    );
    // Without a session every route is 401.
    let (status, _, _) = env
        .call(None, Method::GET, "/me/storage", &[], Vec::new())
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = env
        .call(
            None,
            Method::HEAD,
            &format!("/uploads/{theirs}"),
            &[],
            Vec::new(),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        head(&env, owner, &theirs).await.1,
        Some(5),
        "the owner's upload is untouched"
    );
}

#[tokio::test]
async fn media_and_storage_views() {
    let Some(env) = Env::new("media_and_storage_views").await else {
        return;
    };
    let user = env.user().await;
    let bytes = landscape();
    let media = env.image(user, &bytes).await;
    let (status, _, body) = env
        .json(user, Method::GET, &format!("/media/{media}"), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], media.to_string());
    assert_eq!(body["state"], "uploaded");
    assert_eq!(body["renditions"], json!([]));
    assert_eq!(body["failure"], Value::Null);
    let (status, _, body) = env
        .json(user, Method::GET, "/me/storage", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    let cfg = test_config();
    assert_eq!(
        body,
        json!({"total_bytes": 0, "total_limit": cfg.quota_total_bytes,
               "day_bytes": bytes.len(), "day_limit": cfg.quota_daily_bytes})
    );
    let views = env.media.views(&[Id::from_i64(1), media]).await.unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, media);
}

#[tokio::test]
async fn parallel_uploads_at_the_daily_quota_boundary() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 10_000;
    let Some(env) = Env::with("parallel_uploads_at_quota", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let tries =
        (0..16).map(|_| env.create(user, "chat_attachment", 1000, "application/octet-stream"));
    let results = futures_util::future::join_all(tries).await;
    let created = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::CREATED)
        .count();
    let refused: Vec<&Value> = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::FORBIDDEN)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(created, 10, "{results:?}");
    assert_eq!(refused.len(), 6);
    for body in refused {
        assert_eq!(body["error"]["code"], "quota_exceeded");
        assert_eq!(body["error"]["extra"], json!({"quota": "daily"}));
    }
    let day: i64 = sqlx::query_scalar("SELECT day_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(day, 10_000);
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn daily_and_total_quotas_refused_at_create() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 1000;
    cfg.quota_total_bytes = 5000;
    let Some(env) = Env::with("quotas_at_create", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    assert_eq!(
        env.create(user, "chat_attachment", 600, "application/octet-stream")
            .await
            .0,
        StatusCode::CREATED
    );
    let (status, body) = env
        .create(user, "chat_attachment", 401, "application/octet-stream")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "daily"}));
    assert_eq!(
        env.create(user, "chat_attachment", 400, "application/octet-stream")
            .await
            .0,
        StatusCode::CREATED
    );
    // A new UTC day starts the day count again. The total counts the stored bytes and the 1000
    // declared bytes of the two open uploads.
    sqlx::query("UPDATE user_storage SET day = day - 1, total_bytes = 3500 WHERE user_id = $1")
        .bind(user.as_i64())
        .execute(&env.db.app)
        .await
        .unwrap();
    let (status, body) = env
        .create(user, "chat_attachment", 501, "application/octet-stream")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "total"}));
    assert_eq!(
        env.create(user, "chat_attachment", 500, "application/octet-stream")
            .await
            .0,
        StatusCode::CREATED
    );
    assert!(
        env.metrics
            .render()
            .contains("sn_quota_exceeded_total{quota=\"total\"} 1")
    );
    env.assert_no_open_transaction().await;
}

#[tokio::test]
async fn upload_rate_limited() {
    let Some(env) = Env::with(
        "upload_rate_limited",
        test_config(),
        sn_core::Config::for_tests().limits,
    )
    .await
    else {
        return;
    };
    let user = env.user().await;
    for _ in 0..20 {
        let (status, _) = env
            .create(user, "chat_attachment", 1, "application/octet-stream")
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, headers, body) = env
        .json(
            user,
            Method::POST,
            "/uploads",
            json!({"purpose": "chat_attachment", "byte_size": 1, "content_type": "application/octet-stream"}),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(headers.contains_key("retry-after"));
    assert_eq!(body["error"]["extra"], json!({"limit": "rate"}));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn disk_low_503_from_the_filesystem() {
    let mut cfg = test_config();
    cfg.min_free_disk_percent = 100;
    let Some(env) = Env::with("disk_low_503_linux", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let (status, body) = env
        .create(user, "chat_attachment", 1, "application/octet-stream")
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "unavailable");
}

const OCTET: &str = "application/octet-stream";

/// A body that streams what the test sends on the returned sender and ends when it is dropped.
fn held_body() -> (tokio::sync::mpsc::Sender<Vec<u8>>, Body) {
    let (feed, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, std::io::Error>(chunk), rx))
    });
    (feed, Body::from_stream(stream))
}

fn put_headers(offset: u64) -> Vec<(&'static str, String)> {
    vec![
        ("upload-offset", offset.to_string()),
        ("content-type", "application/offset+octet-stream".to_owned()),
    ]
}

/// Waits until the staging file holds `len` bytes.
async fn wait_for_len(path: &std::path::Path, len: u64) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if std::fs::metadata(path).is_ok_and(|m| m.len() == len) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} never held {len} bytes", path.display());
}

/// The number of staging files `complete` has hashed.
fn hashes(env: &Env) -> u64 {
    env.metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix("sn_upload_hash_duration_us_count "))
        .map_or(0, |n| n.parse().unwrap())
}

/// The status of a request run on `runtime` if it answers within 2 s. The wait is a plain
/// channel on the test's own thread, so it ends even when a regression blocks every thread of
/// the runtime, timers included.
fn answered_within_2s(
    runtime: &tokio::runtime::Runtime,
    call: tokio::task::JoinHandle<(StatusCode, axum::http::HeaderMap, Vec<u8>)>,
) -> Option<StatusCode> {
    let (done, answer) = std::sync::mpsc::channel();
    runtime.spawn(async move {
        let _ = done.send(call.await.map(|r| r.0));
    });
    answer
        .recv_timeout(Duration::from_secs(2))
        .ok()
        .and_then(Result::ok)
}

/// One `PUT` is left streaming. A second `PUT` on the same upload answers 409 at once, and a
/// request of another user and a `PUT` on another upload still answer: the per upload mark
/// cannot stall the process. Each answer within 2 s. The runtime is the test's own and is shut
/// down without waiting, so threads a regression blocks cannot hang the test binary.
#[test]
fn second_put_on_a_busy_upload_answers_409_promptly() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap();
    let Some(env) = runtime.block_on(Env::new("second_put_busy")) else {
        return;
    };
    let (user, stranger, busy, other) = runtime.block_on(async {
        let user = env.user().await;
        let stranger = env.user().await;
        let busy = upload_id(&env.create(user, "chat_attachment", 100, OCTET).await.1);
        let other = upload_id(&env.create(user, "chat_attachment", 10, OCTET).await.1);
        (user, stranger, busy, other)
    });
    let (feed, body) = held_body();
    let first = {
        let _entered = runtime.enter();
        env.spawn_call(
            user,
            Method::PUT,
            &format!("/uploads/{busy}"),
            &put_headers(0),
            body,
        )
    };
    runtime.block_on(async {
        feed.send(vec![1; 10]).await.unwrap();
        wait_for_len(&env.store_staging(&busy), 10).await;
    });
    let _entered = runtime.enter();
    let second = answered_within_2s(
        &runtime,
        env.spawn_call(
            user,
            Method::PUT,
            &format!("/uploads/{busy}"),
            &put_headers(0),
            Body::from(vec![2; 10]),
        ),
    );
    let stranger_storage = answered_within_2s(
        &runtime,
        env.spawn_call(stranger, Method::GET, "/me/storage", &[], Body::empty()),
    );
    let elsewhere = answered_within_2s(
        &runtime,
        env.spawn_call(
            user,
            Method::PUT,
            &format!("/uploads/{other}"),
            &put_headers(0),
            Body::from(vec![3; 10]),
        ),
    );
    drop(feed);
    let first = answered_within_2s(&runtime, first);
    drop(env);
    drop(_entered);
    runtime.shutdown_background();
    assert_eq!(second, Some(StatusCode::CONFLICT), "the second PUT");
    assert_eq!(
        stranger_storage,
        Some(StatusCode::OK),
        "another user's request"
    );
    assert_eq!(
        elsewhere,
        Some(StatusCode::NO_CONTENT),
        "a PUT on another upload"
    );
    assert_eq!(first, Some(StatusCode::NO_CONTENT), "the first PUT ends");
}

/// `DELETE /uploads/{id}` on an upload a `PUT` is streaming into answers 409 at once and leaves
/// the upload alone; once the `PUT` ends the same discard succeeds. A discard that took the
/// upload from under a running `PUT` would refund bytes the `PUT` is still writing.
#[test]
fn discarding_an_upload_a_put_holds_answers_409() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap();
    let Some(env) = runtime.block_on(Env::new("discard_busy")) else {
        return;
    };
    let (user, busy) = runtime.block_on(async {
        let user = env.user().await;
        let busy = upload_id(&env.create(user, "chat_attachment", 100, OCTET).await.1);
        (user, busy)
    });
    let (feed, body) = held_body();
    let first = {
        let _entered = runtime.enter();
        env.spawn_call(
            user,
            Method::PUT,
            &format!("/uploads/{busy}"),
            &put_headers(0),
            body,
        )
    };
    runtime.block_on(async {
        feed.send(vec![1; 10]).await.unwrap();
        wait_for_len(&env.store_staging(&busy), 10).await;
    });
    let _entered = runtime.enter();
    let discard_call = answered_within_2s(
        &runtime,
        env.spawn_call(
            user,
            Method::DELETE,
            &format!("/uploads/{busy}"),
            &[],
            Body::empty(),
        ),
    );
    let state_while_held: i16 = runtime.block_on(async {
        sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
            .bind(busy.parse::<i64>().unwrap_or(0))
            .fetch_optional(&env.db.app)
            .await
            .unwrap()
            .unwrap_or(-1)
    });
    drop(feed);
    let first = answered_within_2s(&runtime, first);
    let later = runtime.block_on(discard(&env, user, &busy)).0;
    drop(env);
    drop(_entered);
    runtime.shutdown_background();
    assert_eq!(discard_call, Some(StatusCode::CONFLICT), "the discard");
    assert_ne!(state_while_held, 2, "the upload was not discarded");
    assert_eq!(first, Some(StatusCode::NO_CONTENT), "the PUT ends");
    assert_eq!(later, StatusCode::NO_CONTENT, "the discard after the PUT");
}

/// Eight completes at once on one large upload hash it once; every caller answers the first
/// answer or 409 while it runs, for a ciphertext and a media purpose.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_completes_hash_once() {
    let Some(env) = Env::new("parallel_completes_hash_once").await else {
        return;
    };
    let user = env.user().await;
    let big = vec![7u8; 8 << 20];
    for (purpose, content_type, ok) in [
        ("chat_attachment", OCTET, StatusCode::CREATED),
        ("post_image", "image/jpeg", StatusCode::ACCEPTED),
    ] {
        let upload = upload_id(
            &env.create(user, purpose, big.len() as u64, content_type)
                .await
                .1,
        );
        assert_eq!(
            env.put(user, &upload, 0, &big).await.0,
            StatusCode::NO_CONTENT
        );
        let answers =
            futures_util::future::join_all((0..8).map(|_| env.complete(user, &upload))).await;
        let again = env.complete(user, &upload).await;
        assert_eq!(again.0, ok, "{}", again.1);
        for (status, body) in &answers {
            assert!(
                *status == ok || *status == StatusCode::CONFLICT,
                "{purpose}: {status} {body}"
            );
            if *status == ok {
                assert_eq!(body, &again.1, "{purpose}: one answer");
            }
        }
    }
    assert_eq!(hashes(&env), 2, "one hash per upload");
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// The total quota counts the stored bytes and the declared bytes of open uploads, once: 6000
/// stored today under a quota of 10000 leaves room for 3000 more, not for 4001.
#[tokio::test]
async fn total_quota_counts_stored_and_open_bytes_once() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 1_000_000;
    cfg.quota_total_bytes = 10_000;
    let Some(env) = Env::with("total_quota_once", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    env.ciphertext(user, &[5; 6000]).await;
    let (status, body) = env.create(user, "chat_attachment", 3000, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = env.create(user, "chat_attachment", 4001, OCTET).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "total"}));

    // Sixteen at once at the boundary: exactly the 4000 bytes of room are granted.
    let other = env.user().await;
    env.ciphertext(other, &[6; 6000]).await;
    let tries = (0..16).map(|_| env.create(other, "chat_attachment", 1000, OCTET));
    let results = futures_util::future::join_all(tries).await;
    let created = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::CREATED)
        .count();
    assert_eq!(created, 4, "{results:?}");
    for (status, body) in &results {
        if *status != StatusCode::CREATED {
            assert_eq!(*status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(body["error"]["extra"], json!({"quota": "total"}));
        }
    }
    env.assert_no_open_transaction().await;
}

/// Uploads that expire without completing give their declared bytes back to the day when
/// `upload.gc` abandons them, never below 0.
#[tokio::test]
async fn expired_uploads_refund_the_daily_quota() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 10_000;
    let Some(env) = Env::with("expired_refund_daily", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    for _ in 0..10 {
        assert_eq!(
            env.create(user, "chat_attachment", 1000, OCTET).await.0,
            StatusCode::CREATED
        );
    }
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "daily"}));
    sqlx::query("UPDATE uploads SET expires_at = now() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    let day: i64 = sqlx::query_scalar("SELECT day_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(day, 0, "the abandoned bytes are given back");
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // An upload from yesterday refunds nothing from today.
    sqlx::query(
        "UPDATE uploads SET expires_at = now() - interval '1 second', \
         created_at = now() - interval '2 days'",
    )
    .execute(&env.db.app)
    .await
    .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    let day: i64 = sqlx::query_scalar("SELECT day_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(day, 1000);
}

/// An expired upload's declared bytes stop counting against the total at once, before
/// `upload.gc` runs.
#[tokio::test]
async fn expired_uploads_stop_counting_against_the_total() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 1_000_000;
    cfg.quota_total_bytes = 10_000;
    let Some(env) = Env::with("expired_total", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    for _ in 0..10 {
        assert_eq!(
            env.create(user, "chat_attachment", 1000, OCTET).await.0,
            StatusCode::CREATED
        );
    }
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["extra"], json!({"quota": "total"}));
    sqlx::query("UPDATE uploads SET expires_at = now() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// At most `media.max_open_uploads_per_user` uploads receive at once; the next is 429 naming
/// the limit, and a completed one makes room.
#[tokio::test]
async fn open_uploads_cap() {
    let Some(env) = Env::new("open_uploads_cap").await else {
        return;
    };
    let user = env.user().await;
    let cap = test_config().max_open_uploads_per_user;
    let mut first = None;
    for _ in 0..cap {
        let (status, body) = env.create(user, "chat_attachment", 1, OCTET).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        first.get_or_insert(upload_id(&body));
    }
    let (status, body) = env.create(user, "post_image", 1, "image/jpeg").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["extra"], json!({"limit": "open_uploads"}));
    let first = first.unwrap();
    assert_eq!(
        env.put(user, &first, 0, b"x").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(env.complete(user, &first).await.0, StatusCode::CREATED);
    assert_eq!(
        env.create(user, "chat_attachment", 1, OCTET).await.0,
        StatusCode::CREATED
    );
    let other = env.user().await;
    assert_eq!(
        env.create(other, "chat_attachment", 1, OCTET).await.0,
        StatusCode::CREATED,
        "another user has a cap of their own"
    );
}

/// A body that stops sending for longer than `media.upload_idle_timeout_ms` ends its `PUT`,
/// which keeps the bytes that arrived and frees the upload for the client's next `PUT`.
#[tokio::test(flavor = "multi_thread")]
async fn stalled_put_times_out_and_frees_the_upload() {
    let mut cfg = test_config();
    cfg.upload_idle_timeout_ms = 300;
    let Some(env) = Env::with("stalled_put_times_out", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let upload = upload_id(&env.create(user, "chat_attachment", 10, OCTET).await.1);
    let (feed, body) = held_body();
    let stalled = env.spawn_call(
        user,
        Method::PUT,
        &format!("/uploads/{upload}"),
        &put_headers(0),
        body,
    );
    feed.send(vec![1; 4]).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(3), stalled).await;
    let Ok(answer) = answer else {
        panic!("a stalled PUT never ended");
    };
    let (status, _, body) = answer.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["extra"]["offset"], 4);
    assert_eq!(
        head(&env, user, &upload).await,
        (StatusCode::NO_CONTENT, Some(4))
    );
    assert_eq!(
        env.put(user, &upload, 4, &[1; 6]).await.0,
        StatusCode::NO_CONTENT
    );
    drop(feed);
}

/// 10:00 UTC today, a time of day far from midnight, so an hour later is the same UTC day.
fn ten_today() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc().replace_time(time::Time::from_hms(10, 0, 0).unwrap())
}

fn minutes(n: i64) -> time::Duration {
    time::Duration::minutes(n)
}

async fn upload_state(env: &Env, upload: &str) -> i16 {
    sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
        .bind(upload.parse::<i64>().unwrap())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

async fn day_bytes(env: &Env, user: Id) -> i64 {
    sqlx::query_scalar("SELECT day_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// Twenty uploads created and never written expire after the idle hour (not after 24 hours),
/// give their daily bytes back on the same day and make room under the open uploads cap.
#[tokio::test(flavor = "multi_thread")]
async fn idle_uploads_expire_after_an_hour_and_refund() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = 20_000;
    let Some(env) = Env::with("idle_expiry_refund", cfg, generous_limits()).await else {
        return;
    };
    let start = ten_today();
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let mut ids = Vec::new();
    for _ in 0..20 {
        let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        ids.push(upload_id(&body));
    }
    assert_eq!(day_bytes(&env, user).await, 20_000);
    let (status, _) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    env.media.set_clock(Some(start + minutes(59)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &ids[0]).await, 0, "alive at 59 minutes");

    env.media.set_clock(Some(start + minutes(61)));
    env.run_periodic("upload.gc").await.unwrap();
    for id in &ids {
        assert_eq!(
            upload_state(&env, id).await,
            2,
            "expired after the idle hour"
        );
        assert!(!env.store_staging(id).exists(), "its part is removed");
    }
    assert_eq!(
        day_bytes(&env, user).await,
        0,
        "the day's bytes are given back"
    );
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(day_bytes(&env, user).await, 1000);
}

/// An upload that receives a chunk every 59 minutes stays open until 24 hours after its
/// creation, and no longer.
#[tokio::test(flavor = "multi_thread")]
async fn upload_fed_every_59_minutes_lives_24_hours() {
    let Some(env) = Env::new("idle_expiry_fed").await else {
        return;
    };
    let start = ten_today();
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let (status, body) = env.create(user, "chat_attachment", 100, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = upload_id(&body);
    for i in 1..=24u64 {
        env.media.set_clock(Some(start + minutes(59 * i as i64)));
        env.run_periodic("upload.gc").await.unwrap();
        let (status, _, body) = env.put(user, &upload, i - 1, &[7]).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "chunk {i}: {body}");
    }
    env.media.set_clock(Some(start + minutes(24 * 60 - 1)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(
        head(&env, user, &upload).await,
        (StatusCode::NO_CONTENT, Some(24))
    );
    env.media.set_clock(Some(start + minutes(24 * 60 + 1)));
    assert_eq!(
        head(&env, user, &upload).await.0,
        StatusCode::NOT_FOUND,
        "24 h is the cap"
    );
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &upload).await, 2);
    assert!(!env.store_staging(&upload).exists());
}

/// A resume after the idle hour answers exactly what an unknown upload answers.
#[tokio::test(flavor = "multi_thread")]
async fn resume_after_the_idle_hour_is_an_unknown_upload() {
    let Some(env) = Env::new("idle_expiry_resume").await else {
        return;
    };
    let start = ten_today();
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let (_, body) = env.create(user, "chat_attachment", 100, OCTET).await;
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, &[1; 10]).await.0,
        StatusCode::NO_CONTENT
    );
    env.media.set_clock(Some(start + minutes(61)));
    let unknown = env.put(user, "4242424242", 10, &[1; 10]).await;
    let late = env.put(user, &upload, 10, &[1; 10]).await;
    assert_eq!((late.0, &late.2), (unknown.0, &unknown.2));
    assert_eq!(late.0, StatusCode::NOT_FOUND);
    assert_eq!(head(&env, user, &upload).await.0, StatusCode::NOT_FOUND);
    assert_eq!(env.complete(user, &upload).await.0, StatusCode::NOT_FOUND);
}

/// `upload.gc` and a `PUT` meet at an upload's idle deadline. Either may win; the counters stay
/// exact and no part outlives its upload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gc_and_a_put_at_the_idle_deadline() {
    let mut cfg = test_config();
    cfg.max_open_uploads_per_user = 100;
    let Some(env) = Env::with("idle_expiry_race", cfg, generous_limits()).await else {
        return;
    };
    let start = ten_today();
    env.media.set_clock(Some(start));
    let setup = Instant::now();
    let user = env.user().await;
    let mut ids = Vec::new();
    for _ in 0..30 {
        let (_, body) = env.create(user, "chat_attachment", 100, OCTET).await;
        let upload = upload_id(&body);
        assert_eq!(
            env.put(user, &upload, 0, &[1; 10]).await.0,
            StatusCode::NO_CONTENT
        );
        ids.push(upload);
    }
    // The test clock runs on, so the deadlines (an hour after each first chunk) are spread over
    // the setup. Start the race in the middle of them: the earlier ones have passed, the later
    // ones pass while the PUTs and the collector run.
    let spread = setup.elapsed();
    env.media.set_clock(Some(start + minutes(60) + spread / 2));
    let puts = async {
        let mut alive = 0;
        for upload in &ids {
            if env.put(user, upload, 10, &[2; 10]).await.0 == StatusCode::NO_CONTENT {
                alive += 1;
            }
        }
        alive
    };
    let gcs = async {
        for _ in 0..10 {
            env.run_periodic("upload.gc").await.unwrap();
        }
    };
    let (alive, ()) = tokio::join!(puts, gcs);
    env.media.set_clock(Some(start + minutes(61)));
    env.run_periodic("upload.gc").await.unwrap();
    let mut open = 0;
    for upload in &ids {
        let part = env.store_staging(upload);
        match upload_state(&env, upload).await {
            0 => {
                open += 1;
                assert_eq!(
                    std::fs::metadata(&part).unwrap().len(),
                    20,
                    "the chunk is kept"
                );
            }
            2 => assert!(!part.exists(), "no part outlives its upload"),
            s => panic!("state {s}"),
        }
    }
    assert_eq!(
        open, alive,
        "an upload is open exactly when its PUT was accepted"
    );
    assert_eq!(
        day_bytes(&env, user).await,
        100 * open,
        "the day counts the open uploads only"
    );
    println!("idle race: {alive} PUTs accepted, {open} uploads open");
}

async fn result_media(env: &Env, upload: &str) -> Option<i64> {
    sqlx::query_scalar("SELECT result_media FROM uploads WHERE id = $1")
        .bind(upload.parse::<i64>().unwrap())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// The asset a completion made is released between its commit and its answer. The completion
/// succeeded, so it answers 202 with the asset its own transaction wrote; a repeated complete
/// then asks about an asset already gone and answers 404.
#[tokio::test(flavor = "multi_thread")]
async fn complete_answers_what_it_committed_when_released_before_the_answer() {
    let Some(env) = Env::new("complete_then_release").await else {
        return;
    };
    let user = env.user().await;
    let bytes = landscape();
    let (status, body) = env
        .create(user, "post_image", bytes.len() as u64, "image/jpeg")
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = upload_id(&body);
    assert_eq!(
        env.put(user, &upload, 0, &bytes).await.0,
        StatusCode::NO_CONTENT
    );
    let (pool, media) = (env.db.app.clone(), env.media.clone());
    env.media
        .set_after_commit(Some(std::sync::Arc::new(move |upload: Id| {
            let (pool, media) = (pool.clone(), media.clone());
            Box::pin(async move {
                let asset: Option<i64> =
                    sqlx::query_scalar("SELECT result_media FROM uploads WHERE id = $1")
                        .bind(upload.as_i64())
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                let mut tx = pool.begin().await.unwrap();
                media
                    .release(&mut tx, Id::from_i64(asset.unwrap()))
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            })
        })));
    let (status, body) = env.complete(user, &upload).await;
    env.media.set_after_commit(None);
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let asset = result_media(&env, &upload).await.unwrap();
    assert_eq!(body["media"]["id"], asset.to_string());
    assert_eq!(body["media"]["state"], "uploaded");
    let (status, body) = env.complete(user, &upload).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// `hh:mm:ss` UTC today.
fn today_at(h: u8, m: u8, s: u8) -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc().replace_time(time::Time::from_hms(h, m, s).unwrap())
}

async fn counter_day(env: &Env, user: Id) -> (time::Date, i64) {
    sqlx::query_as("SELECT day, day_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// Created at 23:30 and expired at 00:31 the next day: the bytes go back to the counter of the
/// day it was created on, and a create of the new day counts only its own bytes.
#[tokio::test(flavor = "multi_thread")]
async fn expiry_after_midnight_refunds_the_creation_day() {
    let Some(env) = Env::new("midnight_refund").await else {
        return;
    };
    let start = today_at(23, 30, 0);
    let today = start.date();
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let (status, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = upload_id(&body);
    assert_eq!(counter_day(&env, user).await, (today, 1000));

    env.media.set_clock(Some(start + minutes(61)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &upload).await, 2);
    assert_eq!(
        counter_day(&env, user).await,
        (today, 0),
        "the creation day gets its bytes back"
    );
    let (status, body) = env.create(user, "chat_attachment", 300, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        counter_day(&env, user).await,
        (today.next_day().unwrap(), 300),
        "the new day counts its own bytes only"
    );
}

/// Created at 23:59:59, fed a chunk at 00:30: alive until an hour after the chunk, then its
/// bytes go back to the day it was created on.
#[tokio::test(flavor = "multi_thread")]
async fn upload_created_before_midnight_fed_after_it() {
    let Some(env) = Env::new("midnight_fed").await else {
        return;
    };
    let start = today_at(23, 59, 59);
    let today = start.date();
    let midnight = start + time::Duration::seconds(1);
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let (status, body) = env.create(user, "chat_attachment", 100, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = upload_id(&body);

    env.media.set_clock(Some(midnight + minutes(30)));
    assert_eq!(
        env.put(user, &upload, 0, &[1; 10]).await.0,
        StatusCode::NO_CONTENT
    );
    env.media.set_clock(Some(midnight + minutes(89)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &upload).await, 0, "the chunk moved it");
    assert_eq!(counter_day(&env, user).await, (today, 100));

    env.media.set_clock(Some(midnight + minutes(91)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &upload).await, 2);
    assert!(!env.store_staging(&upload).exists());
    assert_eq!(
        counter_day(&env, user).await,
        (today, 0),
        "the creation day gets its bytes back"
    );
}

/// The counter moved on to a new day before the upload of the old day expired: the old day's
/// count is gone, so nothing is refunded, nothing fails and the new day's count stays.
#[tokio::test(flavor = "multi_thread")]
async fn expiry_after_the_counter_moved_on_changes_nothing() {
    let Some(env) = Env::new("midnight_moved_on").await else {
        return;
    };
    let start = today_at(23, 30, 0);
    let tomorrow = start.date().next_day().unwrap();
    env.media.set_clock(Some(start));
    let user = env.user().await;
    let (_, body) = env.create(user, "chat_attachment", 1000, OCTET).await;
    let old = upload_id(&body);
    env.media.set_clock(Some(start + minutes(40)));
    let (status, body) = env.create(user, "chat_attachment", 300, OCTET).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let new = upload_id(&body);
    assert_eq!(counter_day(&env, user).await, (tomorrow, 300));

    env.media.set_clock(Some(start + minutes(61)));
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(upload_state(&env, &old).await, 2);
    assert_eq!(upload_state(&env, &new).await, 0);
    assert_eq!(
        counter_day(&env, user).await,
        (tomorrow, 300),
        "the new day is untouched"
    );
}

/// A body that is a JSON array of the fields in order is refused: bodies are objects.
#[tokio::test]
async fn array_body_400() {
    let Some(env) = Env::new("array_body_400").await else {
        return;
    };
    let user = env.user().await;
    let (status, _, _) = env
        .json(
            user,
            Method::POST,
            "/uploads",
            json!(["post_image", 10, "image/jpeg"]),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    env.assert_no_open_transaction().await;
}

/// `DELETE /uploads/{id}` (DECISIONS Revision 66): the owner discards an upload they will not
/// finish.
async fn discard(env: &Env, user: Id, upload: &str) -> (StatusCode, Vec<u8>) {
    let (status, _, body) = env
        .call(
            Some(user),
            Method::DELETE,
            &format!("/uploads/{upload}"),
            &[],
            Vec::new(),
        )
        .await;
    (status, body)
}

async fn total_bytes(env: &Env, user: Id) -> i64 {
    sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// A receiving upload is gone at once: its part, its row's use, its day's bytes. A second
/// discard finds nothing and refunds nothing more.
#[tokio::test]
async fn discarding_an_open_upload_frees_it_once() {
    let Some(env) = Env::new("discard_open").await else {
        return;
    };
    let user = env.user().await;
    let mine = upload_id(&env.create(user, "chat_attachment", 1000, OCTET).await.1);
    let kept = upload_id(&env.create(user, "chat_attachment", 500, OCTET).await.1);
    assert_eq!(
        env.put(user, &mine, 0, &[1; 400]).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(env.store_staging(&mine).exists());
    assert_eq!(day_bytes(&env, user).await, 1500);

    let (status, body) = discard(&env, user, &mine).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(body.is_empty());
    assert!(!env.store_staging(&mine).exists(), "the part is removed");
    assert_eq!(upload_state(&env, &mine).await, 2);
    assert_eq!(day_bytes(&env, user).await, 500, "its bytes are given back");
    assert_eq!(head(&env, user, &mine).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        env.put(user, &mine, 400, &[1; 10]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(env.complete(user, &mine).await.0, StatusCode::NOT_FOUND);

    // The second discard is the answer for an unknown upload and refunds nothing.
    let (status, _) = discard(&env, user, &mine).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(day_bytes(&env, user).await, 500, "released once");
    assert_eq!(
        upload_state(&env, &kept).await,
        0,
        "the other upload is untouched"
    );
    env.assert_no_open_transaction().await;
}

/// A ciphertext upload that completed but was never registered gives its stored bytes and its
/// blob reference back, once; one a message registered is no longer the upload's to discard.
#[tokio::test]
async fn discarding_a_completed_unregistered_ciphertext_releases_the_blob_once() {
    let Some(env) = Env::new("discard_completed").await else {
        return;
    };
    let user = env.user().await;
    let bytes = [7u8; 300];
    let (_, body) = env.create(user, "chat_attachment", 300, OCTET).await;
    let upload = upload_id(&body);
    env.put(user, &upload, 0, &bytes).await;
    let (status, body) = env.complete(user, &upload).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let name = sn_store::BlobName::parse(body["blob"].as_str().unwrap()).unwrap();
    assert_eq!(env.refcount(name).await, Some(1));
    assert_eq!(total_bytes(&env, user).await, 300);

    let (status, _) = discard(&env, user, &upload).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        env.refcount(name).await,
        Some(0),
        "the reference is given back"
    );
    assert_eq!(total_bytes(&env, user).await, 0);
    let (status, _) = discard(&env, user, &upload).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(env.refcount(name).await, Some(0), "not lowered twice");
    assert_eq!(total_bytes(&env, user).await, 0);

    // A registered upload is not discardable: the registration holds the blob.
    let other = env.ciphertext(user, &[9u8; 200]).await;
    let upload: i64 = sqlx::query_scalar("SELECT id FROM uploads WHERE result_blob = $1")
        .bind(other.key.0.to_vec())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    let mut conn = env.db.app.acquire().await.unwrap();
    env.media
        .claim_ciphertext(
            &mut conn,
            user,
            other,
            sn_media::UploadPurpose::ChatAttachment,
        )
        .await
        .unwrap();
    drop(conn);
    let (status, _) = discard(&env, user, &upload.to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(env.refcount(other).await, Some(1));
}

/// Another user's upload and an id nobody made answer alike, and the upload stays.
#[tokio::test]
async fn discarding_another_users_upload_is_the_answer_for_an_unknown_one() {
    let Some(env) = Env::new("discard_foreign").await else {
        return;
    };
    let owner = env.user().await;
    let stranger = env.user().await;
    let theirs = upload_id(&env.create(owner, "chat_attachment", 100, OCTET).await.1);
    let foreign = discard(&env, stranger, &theirs).await;
    let unknown = discard(&env, stranger, "123456789").await;
    assert_eq!(foreign.0, StatusCode::NOT_FOUND);
    assert_eq!(foreign, unknown);
    assert_eq!(upload_state(&env, &theirs).await, 0, "still open");
    assert_eq!(day_bytes(&env, owner).await, 100);
    // An id that is no number.
    assert_eq!(discard(&env, owner, "nope").await.0, StatusCode::NOT_FOUND);
}

/// A completion by a request that passed the session layer before the account was suspended or
/// marked for deletion makes no asset: the user's state is read under the user's row lock, held
/// here as the change holds it while the request waits.
#[tokio::test]
async fn a_complete_in_flight_when_the_account_stops_being_active_makes_nothing() {
    let Some(env) = Env::new("a_complete_in_flight_when_the_account_stops_being_active").await
    else {
        return;
    };
    for state in [2, 1] {
        let user = env.user().await;
        let bytes = landscape();
        let (status, body) = env
            .create(user, "post_image", bytes.len() as u64, "image/jpeg")
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let upload = body["upload_id"].as_str().unwrap().to_owned();
        let (status, _, body) = env.put(user, &upload, 0, &bytes).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let mut holder = env.db.owner.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(user.as_i64())
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        let flip = async {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            sqlx::query("UPDATE users SET state = $2 WHERE id = $1")
                .bind(user.as_i64())
                .bind(state as i16)
                .execute(&mut *holder)
                .await
                .unwrap();
            holder.commit().await.unwrap();
        };
        let ((status, body), ()) = tokio::join!(env.complete(user, &upload), flip);
        assert_eq!(status, StatusCode::NOT_FOUND, "state {state}: {body}");
        let made: i64 = sqlx::query_scalar("SELECT count(*) FROM media_assets WHERE owner_id = $1")
            .bind(user.as_i64())
            .fetch_one(&env.db.owner)
            .await
            .unwrap();
        assert_eq!(made, 0, "state {state}: an asset was made");
    }
}

#[tokio::test]
async fn an_upload_records_the_session_that_made_it() {
    let Some(env) = Env::new("an_upload_records_the_session_that_made_it").await else {
        return;
    };
    let user = env.user().await;
    let (status, body) = env
        .create(user, "chat_attachment", 100, "application/octet-stream")
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id: i64 = upload_id(&body).parse().unwrap();
    // The test caller's session id is its user id.
    let session: Option<i64> = sqlx::query_scalar("SELECT session_id FROM uploads WHERE id = $1")
        .bind(id)
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(session, Some(user.as_i64()));
}
