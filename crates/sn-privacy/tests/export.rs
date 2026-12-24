#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The data export (DESIGN 4.2.16, PRD R48, THREAT-MODEL T36): what the archive holds, that a
//! user asks once a day, that the link and the blob expire, and that no one reads another
//! user's export.

mod support;

use serde_json::{Value, json};
use sn_store::BlobName;
use support::tarread::{Entry, read_tar};
use support::*;

/// The archive of the ready export `id`, read from the store.
async fn archive(w: &World, link: &str) -> Vec<Entry> {
    let rel = link.strip_prefix(MEDIA_PREFIX).expect("the media prefix");
    assert!(rel.ends_with(".tar"), "{rel}");
    read_tar(&std::fs::read(w.root.join("blobs").join(rel)).unwrap())
}

fn json_of(entries: &[Entry], name: &str) -> Value {
    let e = entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the archive"));
    serde_json::from_slice(&e.data).unwrap()
}

/// The reference count of the archive's blob row.
async fn refs(w: &World, name: BlobName) -> i64 {
    scalar(
        w,
        &format!(
            "SELECT refcount::bigint FROM blobs WHERE key = '\\x{}' AND ext = 6",
            name.key.to_hex()
        ),
    )
    .await
}

/// Requests an export and runs its job; returns the id.
async fn export_ready(w: &World, user: &User) -> String {
    let r = call(w, "POST", "/me/export", Some(json!({})), user).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    run_job(w, "user.export", json!({ "export_id": id }))
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn export_contents() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let mine = seed_everything(&w, &ana, &bob, "ANAMARK").await;
    let theirs = seed_everything(&w, &bob, &ana, "BOBMARK").await;

    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    assert_eq!(r.body["state"], "queued");
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    let queued = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(queued.status, 200);
    assert_eq!(
        queued.body,
        json!({"state": "queued", "download_url": null, "expires_at": null})
    );
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM jobs WHERE kind = 'user.export' AND dedup_key = '{id}'")
        )
        .await,
        1,
        "the request queued its job in its own transaction"
    );
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action = 'export.requested' AND object_id = {}",
                ana.id
            )
        )
        .await,
        1
    );

    run_job(&w, "user.export", json!({ "export_id": id }))
        .await
        .unwrap();
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(ready.status, 200, "{}", ready.body);
    assert_eq!(ready.body["state"], "ready");
    let link = ready.body["download_url"].as_str().unwrap();
    let days = scalar(
        &w,
        &format!("SELECT round(extract(epoch FROM expires_at - created_at) / 86400)::bigint FROM exports WHERE id = {id}"),
    )
    .await;
    assert_eq!(days, 7, "export_ttl_days");
    assert!(ready.body["expires_at"].is_string());

    let entries = archive(&w, link).await;
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    for expected in [
        "account.json",
        "social.json",
        "graph.json",
        "devices.json",
        "chat.json",
        "safety.json",
    ] {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    // Every category of PRD R48: profile and sessions, posts with their largest rendition,
    // comments, likes, follows, blocks, mutes, devices, reports made.
    let account = json_of(&entries, "account.json");
    assert_eq!(account["profile"]["username"], "ana");
    assert_eq!(account["sessions"].as_array().unwrap().len(), 1);
    let social = json_of(&entries, "social.json");
    let texts = |list: &str, key: &str| -> Vec<String> {
        social[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[key].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(texts("posts", "caption").contains(&"caption ANAMARK".to_owned()));
    assert!(texts("comments", "body").contains(&"comment ANAMARK".to_owned()));
    assert_eq!(social["likes"].as_array().unwrap().len(), 1);
    assert_eq!(social["not_interested"].as_array().unwrap().len(), 1);
    let graph = json_of(&entries, "graph.json");
    assert_eq!(graph["following"].as_array().unwrap().len(), 1);
    assert_eq!(graph["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(graph["mutes"].as_array().unwrap().len(), 1);
    let devices = json_of(&entries, "devices.json");
    assert_eq!(devices["devices"][0]["name"], "phone ANAMARK");
    let safety = json_of(&entries, "safety.json");
    assert_eq!(safety["reports"][0]["explanation"], "report ANAMARK");
    // The largest rendition only, as the file the post shows.
    let photo = entries
        .iter()
        .find(|e| e.name == format!("media/{}.jpg", mine.media))
        .expect("the post's image");
    assert_eq!(photo.data, mine.image_bytes);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.name.starts_with("media/"))
            .count(),
        1,
        "one file for one image"
    );
    // Nothing of another user, in any entry.
    for e in &entries {
        let text = String::from_utf8_lossy(&e.data);
        for foreign in ["BOBMARK", "other post by bob", "reaction of bob"] {
            assert!(!text.contains(foreign), "{foreign} in {}", e.name);
        }
        assert_ne!(
            e.data, theirs.image_bytes,
            "{} is another user's file",
            e.name
        );
    }
    // No secret: the account part never holds a hash, a token or the escrow.
    let flat = serde_json::to_string(&account).unwrap();
    for secret in ["token", "hash", "escrow", "salt"] {
        assert!(!flat.contains(secret), "{secret} in the account export");
    }
}

#[tokio::test]
async fn export_once_per_day() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let first = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(first.status, 202);
    let again = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(again.code(), "conflict");
    // The 24 hours are the user's own: another user is not held by them.
    assert_eq!(
        call(&w, "POST", "/me/export", Some(json!({})), &bob)
            .await
            .status,
        202
    );
    // A failed export still counts for the day, so a broken one cannot be retried in a loop.
    exec(
        &w,
        &format!("UPDATE exports SET state = 2 WHERE user_id = {}", ana.id),
    )
    .await;
    assert_eq!(
        call(&w, "POST", "/me/export", Some(json!({})), &ana)
            .await
            .status,
        409
    );
    // Past the 24 hours a new one is accepted.
    exec(
        &w,
        &format!(
            "UPDATE exports SET created_at = now() - interval '25 hours' WHERE user_id = {}",
            ana.id
        ),
    )
    .await;
    assert_eq!(
        call(&w, "POST", "/me/export", Some(json!({})), &ana)
            .await
            .status,
        202
    );
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM exports WHERE user_id = {}", ana.id)
        )
        .await,
        2
    );
    // A body that is not the empty object is refused before anything is written.
    let bad = call(
        &w,
        "POST",
        "/me/export",
        Some(json!({"user_id": "1"})),
        &bob,
    )
    .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
}

#[tokio::test]
async fn export_rate_rule_answers_429_after_the_day_check() {
    let _slot = db_slot().await;
    let w = world_with(sn_db::db_or_skip!(), &real_rules(), true).await;
    let ana = seed(&w, "ana").await;
    assert_eq!(
        call(&w, "POST", "/me/export", Some(json!({})), &ana)
            .await
            .status,
        202
    );
    // The day rule answers first: this is the 409 of the table, not a rate refusal.
    assert_eq!(
        call(&w, "POST", "/me/export", Some(json!({})), &ana)
            .await
            .status,
        409
    );
    // A day later the rate rule (1 an hour, burst 1) still holds the first request's unit.
    exec(
        &w,
        "UPDATE exports SET created_at = now() - interval '25 hours'",
    )
    .await;
    let limited = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(limited.status, 429, "{}", limited.body);
    assert_eq!(limited.code(), "rate_limited");
}

#[tokio::test]
async fn two_exports_requested_at_once_make_one() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let router = w.router.clone();
        let sid = ana.sid.clone();
        tasks.push(tokio::spawn(async move {
            call_as(&router, "POST", "/me/export", Some(json!({})), Some(&sid)).await
        }));
    }
    let mut statuses = Vec::new();
    for t in tasks {
        statuses.push(t.await.unwrap().status);
    }
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 409, 409, 409, 409, 409, 409, 409]);
    assert_eq!(scalar(&w, "SELECT count(*) FROM exports").await, 1);
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM jobs WHERE kind = 'user.export'").await,
        1
    );
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'export.requested'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn another_users_export_id_answers_like_an_unknown_one() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let id = export_ready(&w, &ana).await;
    let own = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(own.status, 200);
    let theirs = call(&w, "GET", &format!("/me/export/{id}"), None, &bob).await;
    let unknown = call(&w, "GET", "/me/export/4611686018427387", None, &bob).await;
    let garbage = call(&w, "GET", "/me/export/not-an-id", None, &bob).await;
    let negative = call(&w, "GET", "/me/export/-1", None, &bob).await;
    for r in [&theirs, &unknown, &garbage, &negative] {
        assert_eq!(r.status, 404, "{}", r.body);
        assert_eq!(r.body, theirs.body, "one body for every refusal");
        assert_eq!(
            r.headers.get("content-type"),
            theirs.headers.get("content-type")
        );
    }
    assert_eq!(theirs.code(), "not_found");
    // Bob's try handed out nothing and audited nothing about Ana.
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action = 'export.downloaded' AND object_id = {}",
                bob.id
            )
        )
        .await,
        0
    );
    let no_session = call_as(&w.router, "GET", &format!("/me/export/{id}"), None, None).await;
    assert_eq!(no_session.status, 401);
}

#[tokio::test]
async fn export_expires_and_releases() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let id = export_ready(&w, &ana).await;
    let other = export_ready(&w, &bob).await;
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    let link = ready.body["download_url"].as_str().unwrap().to_owned();
    let name = BlobName::parse(link.rsplit('/').next().unwrap()).unwrap();
    let path = w.root.join("blobs").join(name.rel_path());
    assert!(path.exists());
    assert_eq!(
        refs(&w, name).await,
        1,
        "a ready export holds one reference"
    );

    // Not due: the run changes nothing.
    run_job(&w, "exports.expire", json!({})).await.unwrap();
    assert_eq!(refs(&w, name).await, 1);

    exec(
        &w,
        &format!("UPDATE exports SET expires_at = now() - interval '1 minute' WHERE id = {id}"),
    )
    .await;
    run_job(&w, "exports.expire", json!({})).await.unwrap();
    let gone = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(gone.status, 200);
    assert_eq!(gone.body["state"], "expired");
    assert!(gone.body["download_url"].is_null());
    assert_eq!(refs(&w, name).await, 0, "the blob is released");
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM blobs WHERE key = '\\x{}' AND zero_since IS NOT NULL",
                name.key.to_hex()
            )
        )
        .await,
        1
    );
    // A second run changes nothing: the count is not lowered twice.
    run_job(&w, "exports.expire", json!({})).await.unwrap();
    assert_eq!(refs(&w, name).await, 0);
    // Another user's export, not due, is untouched.
    let theirs = call(&w, "GET", &format!("/me/export/{other}"), None, &bob).await;
    assert_eq!(theirs.body["state"], "ready");

    // The file went with the export, not an hour later; the other export's file is still there.
    assert!(
        !path.exists(),
        "the archive file goes when its export expires"
    );
    let their_link = theirs.body["download_url"].as_str().unwrap().to_owned();
    let their_name = BlobName::parse(their_link.rsplit('/').next().unwrap()).unwrap();
    assert!(w.root.join("blobs").join(their_name.rel_path()).exists());
    // blob.gc finds the file gone, and still removes the row once its hour at zero has passed.
    exec(
        &w,
        &format!(
            "UPDATE blobs SET zero_since = now() - interval '2 hours' WHERE key = '\\x{}'",
            name.key.to_hex()
        ),
    )
    .await;
    run_media_job(&w, "blob.gc", json!({})).await;
    assert!(!path.exists());
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM blobs WHERE key = '\\x{}'",
                name.key.to_hex()
            )
        )
        .await,
        0
    );
}

/// A file that is already gone (removed by hand, or by an earlier run that stopped) does not
/// make the expiry fail: the row is still ended and the reference still given back.
#[tokio::test]
async fn an_expiry_finds_the_archive_file_already_gone() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let id = export_ready(&w, &ana).await;
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    let link = ready.body["download_url"].as_str().unwrap().to_owned();
    let name = BlobName::parse(link.rsplit('/').next().unwrap()).unwrap();
    std::fs::remove_file(w.root.join("blobs").join(name.rel_path())).unwrap();
    exec(
        &w,
        &format!("UPDATE exports SET expires_at = now() - interval '1 minute' WHERE id = {id}"),
    )
    .await;
    run_job(&w, "exports.expire", json!({})).await.unwrap();
    let gone = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(gone.body["state"], "expired");
    assert_eq!(refs(&w, name).await, 0);
}

/// An export queued before `DELETE /me` is not built during the grace: the job ends dead, no
/// archive is made and no blob is held.
#[tokio::test]
async fn an_export_queued_before_a_deletion_request_is_not_built() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    step_up(&w, &ana).await;
    let r = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ana", "password": null})),
        &ana,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let built = run_job(&w, "user.export", json!({ "export_id": id })).await;
    assert!(
        matches!(built, Err(sn_jobs::JobError::Permanent(_))),
        "{built:?}"
    );
    assert_eq!(
        scalar(&w, &format!("SELECT count(*) FROM exports WHERE id = {id}")).await,
        0,
        "the refused export left no row"
    );
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM blobs WHERE ext = 6").await,
        0
    );
}

/// An export refused because of a pending deletion is no export of the user's: after a
/// restore the day rule has no row to count, and a new export is accepted at once.
#[tokio::test]
async fn an_export_refused_for_a_pending_deletion_does_not_count_after_a_restore() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    step_up(&w, &ana).await;
    let r = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ana", "password": null})),
        &ana,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    let built = run_job(&w, "user.export", json!({ "export_id": id })).await;
    assert!(
        matches!(built, Err(sn_jobs::JobError::Permanent(_))),
        "{built:?}"
    );
    // The job is dead: the hook the queue runs then.
    let handlers = w.privacy.handlers();
    let h = handlers.iter().find(|h| h.kind() == "user.export").unwrap();
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "user.export".to_owned(),
        payload: json!({ "export_id": id }),
        attempt: 5,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    let mut conn = w.db.app.acquire().await.unwrap();
    h.on_dead(&mut conn, &job, "the user is pending deletion")
        .await
        .unwrap();
    drop(conn);
    let (sid, _) = session(&w, ana.id).await;
    let r = call_as(
        &w.router,
        "POST",
        "/me/restore",
        Some(json!({})),
        Some(&sid),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let again = call_as(&w.router, "POST", "/me/export", Some(json!({})), Some(&sid)).await;
    assert_eq!(
        again.status, 202,
        "a refused export counted toward the day: {}",
        again.body
    );
}

#[tokio::test]
async fn the_download_is_audited_once() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let id = export_ready(&w, &ana).await;
    for _ in 0..3 {
        let r = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
        assert_eq!(r.body["state"], "ready");
    }
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action = 'export.downloaded' AND object_id = {}",
                ana.id
            )
        )
        .await,
        1
    );
}

#[tokio::test]
async fn the_export_job_is_safe_to_run_again() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let id = export_ready(&w, &ana).await;
    let before = scalar(&w, "SELECT sum(refcount)::bigint FROM blobs WHERE ext = 6").await;
    run_job(&w, "user.export", json!({ "export_id": id }))
        .await
        .unwrap();
    assert_eq!(
        scalar(&w, "SELECT sum(refcount)::bigint FROM blobs WHERE ext = 6").await,
        before,
        "a ready export is not built or counted again"
    );
    // An export that no longer exists, a payload that names none, and a user purged meanwhile
    // all end the job without error: a retry could never change them.
    run_job(
        &w,
        "user.export",
        json!({ "export_id": "4611686018427387" }),
    )
    .await
    .unwrap();
    assert!(run_job(&w, "user.export", json!({})).await.is_err());
}

#[tokio::test]
async fn a_dead_export_is_marked_failed() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    let handlers = w.privacy.handlers();
    let h = handlers.iter().find(|h| h.kind() == "user.export").unwrap();
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "user.export".to_owned(),
        payload: json!({ "export_id": id }),
        attempt: 5,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    let mut conn = w.db.app.acquire().await.unwrap();
    h.on_dead(&mut conn, &job, "the disk is full")
        .await
        .unwrap();
    drop(conn);
    let failed = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(failed.body["state"], "failed");
    assert!(failed.body["download_url"].is_null());
}

/// A ready video asset of `owner` with the files given as (name in the asset, bytes, extension).
async fn video(
    w: &World,
    owner: &User,
    files: &[(&str, Vec<u8>, sn_store::Ext)],
) -> (i64, Vec<BlobName>) {
    let media = w.seeds.next_id().unwrap().as_i64();
    exec(
        w,
        &format!(
            "INSERT INTO media_assets (id, owner_id, purpose, state, attached_at, content_hash) \
             VALUES ({media}, {}, 2, 2, now(), '\\x{}')",
            owner.id,
            "11".repeat(32)
        ),
    )
    .await;
    let mut names = Vec::new();
    for (file, bytes, ext) in files {
        let name = put_blob(w, bytes, *ext).await;
        let width: Option<i32> = file.ends_with("index.m3u8").then_some(720);
        sqlx::query(
            "INSERT INTO media_files (media_id, name, blob_key, blob_ext, width, byte_size) \
             VALUES ($1, $2, $3, $4, $5, 1)",
        )
        .bind(media)
        .bind(*file)
        .bind(name.key.0.to_vec())
        .bind(name.ext.as_i16())
        .bind(width)
        .execute(&w.db.owner)
        .await
        .unwrap();
        names.push(name);
    }
    (media, names)
}

#[tokio::test]
async fn a_media_file_that_cannot_go_in_the_archive_is_listed_and_left_out() {
    use sn_store::Ext;
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let (media, names) = video(
        &w,
        &ana,
        &[
            ("poster", unique_bytes(700), Ext::Jpg),
            ("hls/720/index.m3u8", unique_bytes(300), Ext::M3u8),
            ("hls/720/init.mp4", unique_bytes(400), Ext::Mp4),
            ("hls/720/seg_00001.m4s", unique_bytes(1500), Ext::M4s),
            ("hls/720/seg_00002.m4s", unique_bytes(1600), Ext::M4s),
            // Names no worker of ours writes: a backslash and a colon.
            ("hls/720/..\\evil.m4s", unique_bytes(200), Ext::M4s),
            ("hls/720/c:evil.m4s", unique_bytes(210), Ext::M4s),
        ],
    )
    .await;
    // The blob of the second segment is gone from the store while its row remains.
    std::fs::remove_file(w.root.join("blobs").join(names[4].rel_path())).unwrap();

    let id = export_ready(&w, &ana).await;
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    assert_eq!(ready.body["state"], "ready", "{}", ready.body);
    let entries = archive(&w, ready.body["download_url"].as_str().unwrap()).await;
    for e in &entries {
        assert!(
            !e.name.contains('\\')
                && !e.name.contains(':')
                && !e.name.split('/').any(|p| p == ".."),
            "{:?} is a name that can leave the folder",
            e.name
        );
    }
    let got: Vec<&str> = entries
        .iter()
        .filter(|e| e.name.starts_with("media/"))
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(
        got,
        [
            format!("media/{media}/poster.jpg"),
            format!("media/{media}/init.mp4"),
            format!("media/{media}/seg_00001.m4s"),
        ]
    );
    let manifest = json_of(&entries, "manifest.json");
    assert_eq!(
        manifest["media_files_missing"],
        json!([format!("media/{media}/seg_00002.m4s")])
    );
    assert_eq!(manifest["media_files_refused"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn the_handlers_are_the_three_jobs_of_the_table() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let mut rows: Vec<(String, u64, usize)> = w
        .privacy
        .handlers()
        .iter()
        .map(|h| (h.kind().to_owned(), h.lease().as_secs(), h.concurrency()))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            ("exports.expire".to_owned(), 300, 1),
            ("user.export".to_owned(), 1800, 1),
            ("user.purge".to_owned(), 1800, 1),
        ]
    );
}

/// The export of a user does not name another user who is pending deletion when it is built:
/// not as a follower, a followee, a requester or a target of a request, and not as a member of
/// a conversation (PRD R49). The users who are not pending are still listed.
#[tokio::test]
async fn an_export_built_during_another_users_grace_does_not_name_them() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let cyd = seed(&w, "cyd").await;
    let conversation = w.seeds.next_id().unwrap().as_i64();
    exec(
        &w,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) VALUES \
               ({a}, {b}), ({b}, {a}), ({a}, {c}), ({c}, {a}); \
             INSERT INTO follow_requests (requester_id, target_id) VALUES ({a}, {b}), ({b}, {a}); \
             INSERT INTO conversations (id, group_id, is_direct, admin_user_id, created_by) \
               VALUES ({conversation}, '\\x{conversation:064x}', false, {a}, {a}); \
             INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
               VALUES ({conversation}, {a}, 1, {a}), ({conversation}, {b}, 1, {a}), \
                      ({conversation}, {c}, 1, {a})",
            a = ana.id,
            b = bob.id,
            c = cyd.id,
        ),
    )
    .await;
    exec(
        &w,
        &format!(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = {}",
            bob.id
        ),
    )
    .await;
    let id = export_ready(&w, &ana).await;
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    let entries = archive(&w, ready.body["download_url"].as_str().unwrap()).await;
    let graph = json_of(&entries, "graph.json");
    let chat = json_of(&entries, "chat.json");
    let named = |v: &Value| v.to_string().contains(&bob.id.to_string());
    assert!(!named(&graph), "bob in graph.json: {graph}");
    assert!(!named(&chat), "bob in chat.json: {chat}");
    let users = |list: &str| -> Vec<String> {
        graph[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["user_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(users("following"), [cyd.id.to_string()]);
    assert_eq!(users("followers"), [cyd.id.to_string()]);
    let members = chat["conversations"][0]["members"].as_array().unwrap();
    assert_eq!(members.len(), 2, "ana and cyd: {chat}");
}

/// A ready export's link stops working at the deletion request: the row ends and the file goes
/// in the request's own transaction and just after it, not at the 7 days of its expiry.
#[tokio::test]
async fn a_ready_export_ends_at_the_deletion_request() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let id = export_ready(&w, &ana).await;
    let ready = call(&w, "GET", &format!("/me/export/{id}"), None, &ana).await;
    let link = ready.body["download_url"].as_str().unwrap().to_owned();
    let name = BlobName::parse(link.rsplit('/').next().unwrap()).unwrap();
    let path = w.root.join("blobs").join(name.rel_path());
    assert!(path.exists());
    step_up(&w, &ana).await;
    let r = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ana", "password": null})),
        &ana,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT state::bigint FROM exports WHERE id = {id}")
        )
        .await,
        3,
        "the export row is expired"
    );
    assert_eq!(refs(&w, name).await, 0, "the blob is released");
    assert!(!path.exists(), "the archive file is still served");
}

/// A build that passed the check at its start and reaches its commit after the deletion request
/// committed publishes nothing: the date is read again under the user's row lock. The row is
/// held by another connection while the job runs, so the commit waits at that lock.
#[tokio::test]
async fn an_export_built_across_a_deletion_request_is_not_published() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.body["export_id"].as_str().unwrap().to_owned();
    let mut holder = w.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(ana.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let build = run_job(&w, "user.export", json!({ "export_id": id }));
    let request = async {
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        sqlx::query("UPDATE users SET deletion_due_at = now() + interval '30 days' WHERE id = $1")
            .bind(ana.id)
            .execute(&mut *holder)
            .await
            .unwrap();
        holder.commit().await.unwrap();
    };
    let (built, ()) = tokio::join!(build, request);
    assert!(
        matches!(built, Err(sn_jobs::JobError::Permanent(_))),
        "{built:?}"
    );
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM exports WHERE id = {id} AND state = 1")
        )
        .await,
        0,
        "the export was published"
    );
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM blobs WHERE ext = 6").await,
        0
    );
}

/// The job takes its batch after it skips what another transaction holds, so a locked oldest
/// export leaves the run a full batch and it goes on.
#[tokio::test]
async fn a_locked_export_does_not_shorten_the_batch() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    // One more than a batch, the lowest id the oldest.
    exec(
        &w,
        &format!(
            "INSERT INTO exports (id, user_id, state, expires_at) \
             SELECT g, {}, 1, now() - interval '1 day' + g * interval '1 second' \
             FROM generate_series(1, 101) g",
            ana.id
        ),
    )
    .await;
    let mut holder = w.db.owner.begin().await.unwrap();
    sqlx::query("SELECT id FROM exports WHERE id = 1 FOR UPDATE")
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    run_job(&w, "exports.expire", json!({})).await.unwrap();
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM exports WHERE state = 3").await,
        100
    );
    holder.rollback().await.unwrap();
}
