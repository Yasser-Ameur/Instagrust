#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The history transfer and backup tests (DESIGN 4.4.3 and 4.10.9): the
//! server holds opaque sealed bytes it never reads, so a test stands in for a completed
//! ciphertext upload by writing the rows `Media::claim_ciphertext` looks for.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const HISTORY: i16 = 7;
const BACKUP: i16 = 8;
const SALT_A: [u8; 16] = [0xA1; 16];
const SALT_B: [u8; 16] = [0xB2; 16];

static BLOBS: AtomicU64 = AtomicU64::new(1);

/// A completed upload of `owner` with `purpose` and `size` bytes, as `POST /uploads` leaves it
/// before anything registers it: its blob is held once and counted in the owner's storage.
/// Answers the blob's API name.
async fn upload_of(app: &App, owner: &User, purpose: i16, size: i64) -> String {
    let n = BLOBS.fetch_add(1, Ordering::Relaxed);
    let key = Sha256::digest(format!("history-backup-{}-{n}", std::process::id())).to_vec();
    let upload = app.seeds.next_id().unwrap().as_i64();
    sqlx::query("INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, 5, $2, 1)")
        .bind(&key)
        .bind(size)
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO uploads (id, owner_id, purpose, declared_size, received_size, content_type, \
         state, result_blob, result_ext, expires_at) \
         VALUES ($1, $2, $3, $4, $4, 'application/octet-stream', 1, $5, 5, now() + interval '24 hours')",
    )
    .bind(upload)
    .bind(owner.id)
    .bind(purpose)
    .bind(size)
    .bind(&key)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_storage (user_id, total_bytes) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET total_bytes = user_storage.total_bytes + $2",
    )
    .bind(owner.id)
    .bind(size)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.bin")
}

fn key_of(name: &str) -> Vec<u8> {
    let hex = name.strip_suffix(".bin").unwrap();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

async fn refcount(app: &App, name: &str) -> i32 {
    sqlx::query_scalar("SELECT refcount FROM blobs WHERE key = $1 AND ext = 5")
        .bind(key_of(name))
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// (registered, released) of the upload holding the blob.
async fn upload_state(app: &App, name: &str) -> (bool, bool) {
    sqlx::query_as(
        "SELECT registered_at IS NOT NULL, released_at IS NOT NULL FROM uploads WHERE result_blob = $1",
    )
    .bind(key_of(name))
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

async fn stored_bytes(app: &App, user: &User) -> i64 {
    scalar(
        app,
        &format!(
            "SELECT total_bytes FROM user_storage WHERE user_id = {}",
            user.id
        ),
    )
    .await
}

/// `PUT /devices/{target}/history` from exactly this session.
async fn put_history_as(app: &App, session: &User, target: i64, source: i64, blob: &str) -> Resp {
    call(
        app,
        "PUT",
        &format!("/devices/{target}/history"),
        Some(json!({ "source_device_id": source.to_string(), "blob": blob })),
        session,
    )
    .await
}

/// The transfer as the source device sends it: from the session bound to the source when `who`
/// has one, else from `who`'s own session.
async fn put_history(app: &App, who: &User, target: i64, source: i64, blob: &str) -> Resp {
    let session = session_for(app, who, source);
    put_history_as(app, &session, target, source, blob).await
}

async fn get_history(app: &App, who: &User, target: i64) -> Resp {
    call(app, "GET", &format!("/devices/{target}/history"), None, who).await
}

fn backup_body(device: i64, blob: &str, salt: &[u8], expected_version: i64) -> Value {
    json!({
        "device_id": device.to_string(),
        "blob": blob,
        "kdf_salt": STANDARD.encode(salt),
        "format_version": 1,
        "expected_version": expected_version,
    })
}

/// The version of the stored record, 0 when there is none: what a client that just read it holds.
async fn held_version(app: &App, who: &User) -> i64 {
    sqlx::query_scalar("SELECT version FROM backups WHERE user_id = $1")
        .bind(who.id)
        .fetch_optional(&app.db.owner)
        .await
        .unwrap()
        .unwrap_or(0)
}

/// `PUT /me/backup` from the session bound to `device`, as the backup device sends it, naming the
/// version it has just read.
async fn put_backup(app: &App, who: &User, device: i64, blob: &str, salt: &[u8]) -> Resp {
    let expected = held_version(app, who).await;
    put_expecting(app, who, device, blob, salt, expected).await
}

/// The session of one of `who`'s devices that is still certified and not revoked, or `who`'s own
/// when there is none.
async fn any_device_session(app: &App, who: &User) -> User {
    let live: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM devices WHERE certified_at IS NOT NULL AND revoked_at IS NULL ORDER BY id",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    live.into_iter()
        .map(|device| session_for(app, who, device))
        .find(|s| s.sid != who.sid)
        .unwrap_or_else(|| who.clone())
}

/// `DELETE /me/backup` from a device session of `who` after a passkey step up on it.
async fn delete_backup(app: &App, who: &User) -> Resp {
    let session = any_device_session(app, who).await;
    step_up(app, &session).await;
    call(app, "DELETE", "/me/backup", None, &session).await
}

async fn history_rows(app: &App) -> i64 {
    scalar(app, "SELECT count(*) FROM history_transfers").await
}

async fn backup_rows(app: &App) -> i64 {
    scalar(app, "SELECT count(*) FROM backups").await
}

/// What a client sees of an answer, to compare two answers byte for byte.
fn bytes_of(r: &Resp) -> String {
    format!("{} {}", r.status, r.body)
}

// ---- history

#[tokio::test]
async fn history_same_user_only() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bea = seed(&app, "bea").await;
    let (a_old, _) = active_device(&app, &ana, "old").await;
    let (a_new, _) = active_device(&app, &ana, "new").await;
    let (b_dev, _) = active_device(&app, &bea, "bea phone").await;

    let blob = upload_of(&app, &ana, HISTORY, 4096).await;
    let r = put_history(&app, &ana, a_new, a_old, &blob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(history_rows(&app).await, 1);

    // Another user's device as the target answers as an id that does not exist.
    let theirs = upload_of(&app, &bea, HISTORY, 100).await;
    let foreign = put_history(&app, &bea, a_new, b_dev, &theirs).await;
    let unknown = put_history(&app, &bea, 9_999_999_999, b_dev, &theirs).await;
    assert_eq!(foreign.status, 404, "{}", foreign.body);
    assert_eq!(bytes_of(&foreign), bytes_of(&unknown));
    // Nothing of bea's was registered, and ana's record is untouched.
    assert_eq!(upload_state(&app, &theirs).await, (false, false));
    assert_eq!(history_rows(&app).await, 1);

    // A source that is another user's device answers as a source that does not exist.
    let again = upload_of(&app, &ana, HISTORY, 100).await;
    let foreign_src = put_history(&app, &ana, a_new, b_dev, &again).await;
    let unknown_src = put_history(&app, &ana, a_new, 9_999_999_999, &again).await;
    assert_eq!(foreign_src.status, 403, "{}", foreign_src.body);
    assert_eq!(bytes_of(&foreign_src), bytes_of(&unknown_src));
    assert_eq!(upload_state(&app, &again).await, (false, false));

    // Reading is the same: bea's session sees ana's device as an id that does not exist, and
    // the record survives the attempt.
    let foreign = get_history(&app, &bea, a_new).await;
    let unknown = get_history(&app, &bea, 9_999_999_999).await;
    assert_eq!(foreign.status, 404, "{}", foreign.body);
    assert_eq!(bytes_of(&foreign), bytes_of(&unknown));
    assert_eq!(history_rows(&app).await, 1);
    assert_eq!(upload_state(&app, &blob).await, (true, false));
}

/// The record is written only from the session of the device
/// that sends it. A thief with any other session of the user (a second sign in, the session of
/// the target, the user's own unbound one) names two active devices and still answers 403 with
/// the body of a source that is not the user's, and nothing is claimed or written.
#[tokio::test]
async fn history_put_only_from_the_session_of_the_source_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;

    let thief = second_session(&app, &ana).await;
    let target_session = session_for(&app, &ana, dst);
    let unknown = put_history_as(&app, &thief, dst, 9_999_999_999, &blob).await;
    assert_eq!(unknown.status, 403, "{}", unknown.body);
    for who in [&thief, &target_session, &ana] {
        let r = put_history_as(&app, who, dst, src, &blob).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_eq!(bytes_of(&r), bytes_of(&unknown));
    }
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));

    // The source device's own session sends it.
    let own = session_for(&app, &ana, src);
    let r = put_history_as(&app, &own, dst, src, &blob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(history_rows(&app).await, 1);

    // A thief cannot replace the record the source sent.
    let junk = upload_of(&app, &ana, HISTORY, 10).await;
    let r = put_history_as(&app, &thief, dst, src, &junk).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(upload_state(&app, &junk).await, (false, false));
    assert_eq!(upload_state(&app, &blob).await, (true, false));
}

#[tokio::test]
async fn history_is_never_sent_from_a_device_to_itself() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "only").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;
    let own = session_for(&app, &ana, dev);
    let r = put_history_as(&app, &own, dev, dev, &blob).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
}

#[tokio::test]
async fn history_deleted_on_fetch() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 5000).await;
    let r = put_history(&app, &ana, dst, src, &blob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(refcount(&app, &blob).await, 1);

    // The new device reads it from its own session.
    let session = session_for(&app, &ana, dst);
    let r = get_history(&app, &session, dst).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["byte_size"], 5000);
    assert_eq!(r.body["source_device_id"], src.to_string());
    let url = r.body["blob_url"].as_str().unwrap();
    assert!(
        url.ends_with(&format!("/{}/{}/{blob}", &blob[..2], &blob[2..4])),
        "{url}"
    );

    // The record and the blob's registration are gone, and the bytes are given back.
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(refcount(&app, &blob).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (true, true));
    assert_eq!(stored_bytes(&app, &ana).await, 0);
    let again = get_history(&app, &session, dst).await;
    assert_eq!(again.status, 404, "{}", again.body);
}

#[tokio::test]
async fn history_put_replaces_and_releases_the_older_archive() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let first = upload_of(&app, &ana, HISTORY, 700).await;
    let second = upload_of(&app, &ana, HISTORY, 900).await;
    assert_eq!(put_history(&app, &ana, dst, src, &first).await.status, 204);
    // The same blob again is the same answer and changes nothing.
    assert_eq!(put_history(&app, &ana, dst, src, &first).await.status, 204);
    assert_eq!(upload_state(&app, &first).await, (true, false));
    assert_eq!(put_history(&app, &ana, dst, src, &second).await.status, 204);
    assert_eq!(history_rows(&app).await, 1);
    assert_eq!(upload_state(&app, &first).await, (true, true));
    assert_eq!(refcount(&app, &first).await, 0);
    assert_eq!(upload_state(&app, &second).await, (true, false));
    assert_eq!(stored_bytes(&app, &ana).await, 900);
}

#[tokio::test]
async fn history_needs_active_devices() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let (pending, _) = {
        let (_, public) = device_key();
        let r = register(&app, &ana, "pending", &public).await;
        assert_eq!(r.status, 201, "{}", r.body);
        (
            r.body["id"].as_str().unwrap().parse::<i64>().unwrap(),
            public,
        )
    };
    let (gone, _) = active_device(&app, &ana, "gone").await;
    assert_eq!(revoke(&app, &ana, gone).await.status, 204);
    let blob = upload_of(&app, &ana, HISTORY, 100).await;

    // An uncertified or revoked target is a device that does not exist.
    let unknown = put_history(&app, &ana, 9_999_999_999, src, &blob).await;
    for target in [pending, gone] {
        let r = put_history(&app, &ana, target, src, &blob).await;
        assert_eq!(r.status, 404, "{}", r.body);
        assert_eq!(bytes_of(&r), bytes_of(&unknown));
    }
    // An uncertified or revoked source may not send.
    let forbidden = put_history(&app, &ana, dst, 9_999_999_999, &blob).await;
    for source in [pending, gone] {
        let r = put_history_as(&app, &ana, dst, source, &blob).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_eq!(bytes_of(&r), bytes_of(&forbidden));
    }
    // A certificate that has run out is no longer an active device either.
    sqlx::query("UPDATE devices SET expires_at_ms = $2 WHERE id = $1")
        .bind(dst)
        .bind(now_ms() - 1)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let r = put_history(&app, &ana, dst, src, &blob).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
}

#[tokio::test]
async fn history_blob_must_be_the_callers_own_history_upload() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bea = seed(&app, "bea").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let wrong_purpose = upload_of(&app, &ana, BACKUP, 100).await;
    let others = upload_of(&app, &bea, HISTORY, 100).await;
    let mut refused = Vec::new();
    for blob in [
        wrong_purpose.as_str(),
        others.as_str(),
        "nothing.bin",
        "../../etc/passwd",
        &format!("{}.jpg", &wrong_purpose[..64]),
    ] {
        let r = put_history(&app, &ana, dst, src, blob).await;
        assert_eq!(r.status, 404, "{blob}: {}", r.body);
        refused.push(bytes_of(&r));
    }
    assert!(refused.windows(2).all(|w| w[0] == w[1]), "{refused:?}");
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &wrong_purpose).await, (false, false));
    assert_eq!(upload_state(&app, &others).await, (false, false));
    // A registered blob cannot be registered twice.
    let blob = upload_of(&app, &ana, HISTORY, 100).await;
    assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
    let (dst2, _) = active_device(&app, &ana, "third").await;
    assert_eq!(put_history(&app, &ana, dst2, src, &blob).await.status, 404);
    assert_eq!(history_rows(&app).await, 1);
}

#[tokio::test]
async fn history_body_over_the_limit_is_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 100).await;
    let pad = "x".repeat(BODY_LIMIT + 1);
    let r = call(
        &app,
        "PUT",
        &format!("/devices/{dst}/history"),
        Some(json!({ "source_device_id": src.to_string(), "blob": blob, "pad": pad })),
        &ana,
    )
    .await;
    assert_eq!(r.status, 413, "{}", r.body);
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
    // An unknown field inside the limit is a bad request, not a silent pass.
    let r = call(
        &app,
        "PUT",
        &format!("/devices/{dst}/history"),
        Some(json!({ "source_device_id": src.to_string(), "blob": blob, "pad": 1 })),
        &ana,
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
}

#[tokio::test]
async fn history_concurrent_fetches_deliver_once() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    for round in 0..3 {
        let blob = upload_of(&app, &ana, HISTORY, 1000).await;
        assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
        let session = session_for(&app, &ana, dst);
        let other = second_session(&app, &ana).await;
        let (a, b, c, d) = tokio::join!(
            get_history(&app, &session, dst),
            get_history(&app, &other, dst),
            get_history(&app, &session, dst),
            get_history(&app, &other, dst),
        );
        let statuses: Vec<u16> = [&a, &b, &c, &d].iter().map(|r| r.status).collect();
        assert_eq!(
            statuses.iter().filter(|s| **s == 200).count(),
            1,
            "round {round}: {statuses:?}"
        );
        assert!(
            statuses.iter().all(|s| *s == 200 || *s == 404),
            "{statuses:?}"
        );
        assert_eq!(history_rows(&app).await, 0);
        // Released once: a second release would have taken another upload's bytes.
        assert_eq!(refcount(&app, &blob).await, 0);
        assert_eq!(stored_bytes(&app, &ana).await, 0);
    }
}

/// Revision 65, amended: the record of a device is read only by the session that registered the
/// device. Any other session of the same user answers like an unknown device and leaves it.
#[tokio::test]
async fn history_other_session_of_the_same_user_gets_the_unknown_answer_and_no_record() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;
    assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);

    let thief = second_session(&app, &ana).await;
    let source_session = session_for(&app, &ana, src);
    let unknown = get_history(&app, &thief, 9_999_999_999).await;
    for who in [&thief, &source_session, &ana] {
        let r = get_history(&app, who, dst).await;
        assert_eq!(r.status, 404, "{}", r.body);
        assert_eq!(bytes_of(&r), bytes_of(&unknown));
    }
    // Nothing was consumed: the record and the blob's registration are still there.
    assert_eq!(history_rows(&app).await, 1);
    assert_eq!(refcount(&app, &blob).await, 1);
    assert_eq!(upload_state(&app, &blob).await, (true, false));

    // The device's own session gets it, once.
    let own = session_for(&app, &ana, dst);
    let first = get_history(&app, &own, dst).await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.body["source_device_id"], src.to_string());
    let second = get_history(&app, &own, dst).await;
    assert_eq!(bytes_of(&second), bytes_of(&unknown));
    assert_eq!(history_rows(&app).await, 0);
}

#[tokio::test]
async fn history_a_race_of_wrong_sessions_never_beats_the_right_one() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    for round in 0..3 {
        let blob = upload_of(&app, &ana, HISTORY, 1000).await;
        assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
        let own = session_for(&app, &ana, dst);
        let thief = second_session(&app, &ana).await;
        let wrong: Vec<_> = (0..20).map(|_| get_history(&app, &thief, dst)).collect();
        let (right, wrong) = tokio::join!(
            get_history(&app, &own, dst),
            futures_util::future::join_all(wrong)
        );
        assert_eq!(right.status, 200, "round {round}: {}", right.body);
        assert!(wrong.iter().all(|r| r.status == 404), "round {round}");
        assert_eq!(history_rows(&app).await, 0);
        assert_eq!(refcount(&app, &blob).await, 0);
    }
}

#[tokio::test]
async fn history_for_a_device_revoked_between_put_and_get() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;
    assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
    assert_eq!(revoke(&app, &ana, dst).await.status, 204);

    // Any session of the user, since the device's own is gone: nothing is delivered.
    let r = get_history(&app, &ana, dst).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let unknown = get_history(&app, &ana, 9_999_999_999).await;
    assert_eq!(bytes_of(&r), bytes_of(&unknown));
    // The record waits for the 7 days, then devices.gc gives the blob back.
    assert_eq!(history_rows(&app).await, 1);
    exec(
        &app,
        "UPDATE history_transfers SET expires_at = now() - interval '1 minute'",
    )
    .await;
    run_gc(&app).await;
    assert_eq!(history_rows(&app).await, 0);
    assert_eq!(refcount(&app, &blob).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (true, true));
    assert_eq!(stored_bytes(&app, &ana).await, 0);
}

#[tokio::test]
async fn history_expires_after_seven_days() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let (dst2, _) = active_device(&app, &ana, "newer").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;
    let live = upload_of(&app, &ana, HISTORY, 2000).await;
    assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
    assert_eq!(put_history(&app, &ana, dst2, src, &live).await.status, 204);
    let seven = scalar(
        &app,
        &format!(
            "SELECT count(*) FROM history_transfers \
             WHERE target_device_id = {dst} AND expires_at - created_at = interval '7 days'"
        ),
    )
    .await;
    assert_eq!(seven, 1);
    exec(
        &app,
        &format!(
            "UPDATE history_transfers SET expires_at = now() - interval '1 second' \
             WHERE target_device_id = {dst}"
        ),
    )
    .await;
    // An expired record is not delivered, whether or not the job has run.
    let session = session_for(&app, &ana, dst);
    assert_eq!(get_history(&app, &session, dst).await.status, 404);
    run_gc(&app).await;
    assert_eq!(history_rows(&app).await, 1);
    assert_eq!(upload_state(&app, &blob).await, (true, true));
    assert_eq!(upload_state(&app, &live).await, (true, false));
    assert_eq!(stored_bytes(&app, &ana).await, 2000);
}

#[tokio::test]
async fn history_and_backup_need_a_session() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    for (method, path, body) in [
        ("PUT", "/api/v1/devices/1/history", Some(json!({}))),
        ("GET", "/api/v1/devices/1/history", None),
        ("PUT", "/api/v1/me/backup", Some(json!({}))),
        ("GET", "/api/v1/me/backup", None),
        ("DELETE", "/api/v1/me/backup", None),
    ] {
        let r = send(&app.router, request(method, path, body.as_ref(), None)).await;
        assert_eq!(r.status, 401, "{method} {path}: {}", r.body);
    }
}

// ---- backup

#[tokio::test]
async fn backup_single_writer() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (first, _) = active_device(&app, &ana, "first").await;
    let (second, _) = active_device(&app, &ana, "second").await;
    let mine = upload_of(&app, &ana, BACKUP, 3000).await;
    let r = put_backup(&app, &ana, first, &mine, &SALT_A).await;
    assert_eq!(r.status, 200, "{}", r.body);

    // Another device may not replace it, and its upload is released at once.
    let intruder = upload_of(&app, &ana, BACKUP, 4000).await;
    let r = put_backup(&app, &ana, second, &intruder, &SALT_B).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    assert_eq!(upload_state(&app, &intruder).await, (true, true));
    assert_eq!(upload_state(&app, &mine).await, (true, false));
    let kept = get_backup(&app, &ana).await;
    assert_eq!(kept.body["device_id"], first.to_string());
    assert_eq!(kept.body["byte_size"], 3000);

    // The writer may replace its own.
    let next = upload_of(&app, &ana, BACKUP, 3500).await;
    let r = put_backup(&app, &ana, first, &next, &SALT_B).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(backup_rows(&app).await, 1);
}

async fn get_backup(app: &App, who: &User) -> Resp {
    call(app, "GET", "/me/backup", None, who).await
}

#[tokio::test]
async fn backup_replace_releases_blob() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    assert_eq!(get_backup(&app, &ana).await.status, 404);

    let first = upload_of(&app, &ana, BACKUP, 1000).await;
    let second = upload_of(&app, &ana, BACKUP, 1200).await;
    assert_eq!(
        put_backup(&app, &ana, dev, &first, &SALT_A).await.status,
        200
    );
    assert_eq!(stored_bytes(&app, &ana).await, 2200);
    assert_eq!(
        put_backup(&app, &ana, dev, &second, &SALT_B).await.status,
        200
    );

    // The first blob is given back, the second is held and served.
    assert_eq!(refcount(&app, &first).await, 0);
    assert_eq!(upload_state(&app, &first).await, (true, true));
    assert_eq!(refcount(&app, &second).await, 1);
    assert_eq!(upload_state(&app, &second).await, (true, false));
    assert_eq!(stored_bytes(&app, &ana).await, 1200);
    let r = get_backup(&app, &ana).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["device_id"], dev.to_string());
    assert_eq!(r.body["byte_size"], 1200);
    assert_eq!(r.body["kdf_salt"], STANDARD.encode(SALT_B));
    assert_eq!(r.body["format_version"], 1);
    assert!(r.body["updated_at"].as_str().unwrap().contains('T'));
    assert!(r.body["blob_url"].as_str().unwrap().ends_with(&second));

    // Many replaces count once.
    for round in 0..5 {
        let blob = upload_of(&app, &ana, BACKUP, 1500 + round).await;
        assert_eq!(
            put_backup(&app, &ana, dev, &blob, &SALT_A).await.status,
            200
        );
    }
    assert_eq!(stored_bytes(&app, &ana).await, 1504);

    // DELETE releases the held blob, and a second DELETE is the same answer.
    let held = scalar(&app, "SELECT count(*) FROM blobs WHERE refcount = 1").await;
    assert_eq!(held, 1);
    let r = delete_backup(&app, &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM blobs WHERE refcount = 1").await,
        0
    );
    assert_eq!(stored_bytes(&app, &ana).await, 0);
    assert_eq!(backup_rows(&app).await, 0);
    assert_eq!(get_backup(&app, &ana).await.status, 404);
    assert_eq!(delete_backup(&app, &ana).await.status, 204);
}

#[tokio::test]
async fn backup_device_revoked_stops() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (writer, _) = active_device(&app, &ana, "writer").await;
    let (other, _) = active_device(&app, &ana, "other").await;
    let blob = upload_of(&app, &ana, BACKUP, 1000).await;
    assert_eq!(
        put_backup(&app, &ana, writer, &blob, &SALT_A).await.status,
        200
    );
    assert_eq!(revoke(&app, &ana, writer).await.status, 204);

    // The revoked device writes nothing: its own session ended with it, and any other session
    // of the user that names it is not bound to it.
    let next = upload_of(&app, &ana, BACKUP, 1100).await;
    let r = put_backup(&app, &ana, writer, &next, &SALT_B).await;
    assert_eq!(r.status, 401, "{}", r.body);
    let r = call(
        &app,
        "PUT",
        "/me/backup",
        Some(backup_body(writer, &next, &SALT_B, 0)),
        &ana,
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    // Nor does another device until it takes the role by deleting the backup.
    let r = put_backup(&app, &ana, other, &next, &SALT_B).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(upload_state(&app, &next).await, (true, true));
    // The backup itself stays readable, for a restore.
    let r = get_backup(&app, &ana).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["device_id"], writer.to_string());
    assert_eq!(delete_backup(&app, &ana).await.status, 204);
    // A refused upload is gone, so the device that takes the role sends a new one.
    let taken = upload_of(&app, &ana, BACKUP, 100).await;
    let r = put_backup(&app, &ana, other, &taken, &SALT_B).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        get_backup(&app, &ana).await.body["device_id"],
        other.to_string()
    );
    // The revoked device's row is still named by nothing, so devices.gc may remove it later.
    assert_eq!(upload_state(&app, &blob).await, (true, true));
}

#[tokio::test]
async fn backup_needs_an_active_device_and_valid_fields() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bea = seed(&app, "bea").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let (theirs, _) = active_device(&app, &bea, "theirs").await;
    let (_, public) = device_key();
    let r = register(&app, &ana, "pending", &public).await;
    let pending: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let blob = upload_of(&app, &ana, BACKUP, 100).await;

    // A foreign device, an unknown one and an uncertified one answer alike.
    let unknown = put_backup(&app, &ana, 9_999_999_999, &blob, &SALT_A).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    for device in [theirs, pending] {
        let r = put_backup(&app, &ana, device, &blob, &SALT_A).await;
        assert_eq!(bytes_of(&r), bytes_of(&unknown));
    }
    // A salt that is not 16 bytes, and a format that is not 1, fail validation, and the upload the
    // body names is handed back like any refused PUT's.
    let spare = upload_of(&app, &ana, BACKUP, 100).await;
    let r = put_backup(&app, &ana, dev, &spare, &[1u8; 15]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(upload_state(&app, &spare).await, (true, true));
    let spare = upload_of(&app, &ana, BACKUP, 100).await;
    let mut body = backup_body(dev, &spare, &SALT_A, 0);
    body["format_version"] = json!(2);
    let r = call(&app, "PUT", "/me/backup", Some(body), &ana).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(upload_state(&app, &spare).await, (true, true));
    let spare = upload_of(&app, &ana, BACKUP, 100).await;
    let mut body = backup_body(dev, &spare, &SALT_A, 0);
    body["kdf_salt"] = json!("not base64!");
    let r = call(&app, "PUT", "/me/backup", Some(body), &ana).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(upload_state(&app, &spare).await, (true, true));
    // A history blob is not a backup.
    let history = upload_of(&app, &ana, HISTORY, 100).await;
    let r = put_backup(&app, &ana, dev, &history, &SALT_A).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(backup_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
    // Another user's backup is not readable or deletable.
    assert_eq!(
        put_backup(&app, &ana, dev, &blob, &SALT_A).await.status,
        200
    );
    assert_eq!(get_backup(&app, &bea).await.status, 404);
    assert_eq!(delete_backup(&app, &bea).await.status, 204);
    assert_eq!(backup_rows(&app).await, 1);
    assert_eq!(upload_state(&app, &blob).await, (true, false));
}

#[tokio::test]
async fn backup_body_over_the_limit_is_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let blob = upload_of(&app, &ana, BACKUP, 100).await;
    let mut body = backup_body(dev, &blob, &SALT_A, 0);
    body["pad"] = json!("x".repeat(BODY_LIMIT + 1));
    let r = call(&app, "PUT", "/me/backup", Some(body), &ana).await;
    assert_eq!(r.status, 413, "{}", r.body);
    assert_eq!(backup_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
}

#[tokio::test]
async fn backup_concurrent_puts_have_one_writer_and_no_orphan() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (first, _) = active_device(&app, &ana, "first").await;
    let (second, _) = active_device(&app, &ana, "second").await;

    // Two devices race for the role: one writer wins, the other is told 409 and holds nothing.
    for round in 0..3 {
        let a = upload_of(&app, &ana, BACKUP, 1000).await;
        let b = upload_of(&app, &ana, BACKUP, 2000).await;
        let (ra, rb) = tokio::join!(
            put_backup(&app, &ana, first, &a, &SALT_A),
            put_backup(&app, &ana, second, &b, &SALT_B),
        );
        let mut statuses = [ra.status, rb.status];
        statuses.sort_unstable();
        assert_eq!(
            statuses,
            [200, 409],
            "round {round}: {} {}",
            ra.body,
            rb.body
        );
        let (won, lost) = if ra.status == 200 { (&a, &b) } else { (&b, &a) };
        let size = if ra.status == 200 { 1000 } else { 2000 };
        assert_eq!(upload_state(&app, won).await, (true, false));
        // The refused PUT's upload is released at once, whichever of the two ran first: nothing
        // waits for upload.gc and the quota holds only the copy that is stored.
        assert_eq!(upload_state(&app, lost).await, (true, true));
        assert_eq!(stored_bytes(&app, &ana).await, size);
        assert_eq!(backup_rows(&app).await, 1);
        let stored = get_backup(&app, &ana).await;
        assert_eq!(stored.body["byte_size"], size);
        // Reset for the next round: the loser's unclaimed upload goes the way upload.gc takes it.
        assert_eq!(delete_backup(&app, &ana).await.status, 204);
        for gone in [&a, &b] {
            sqlx::query(
                "UPDATE uploads SET released_at = coalesce(released_at, now()) WHERE result_blob = $1",
            )
            .bind(key_of(gone))
            .execute(&app.db.owner)
            .await
            .unwrap();
        }
        exec(&app, "UPDATE user_storage SET total_bytes = 0").await;
    }

    // Two replaces from the one writer: both succeed in turn and exactly one blob stays held.
    let x = upload_of(&app, &ana, BACKUP, 1000).await;
    let y = upload_of(&app, &ana, BACKUP, 2000).await;
    let z = upload_of(&app, &ana, BACKUP, 3000).await;
    assert_eq!(put_backup(&app, &ana, first, &x, &SALT_A).await.status, 200);
    let (ry, rz) = tokio::join!(
        put_backup(&app, &ana, first, &y, &SALT_A),
        put_backup(&app, &ana, first, &z, &SALT_B),
    );
    // Both name the version they read. The one that runs first lands and the other is refused for
    // naming a version that has moved on: which of the two runs first is not decided here.
    for r in [&ry, &rz] {
        assert!(r.status == 200 || r.status == 409, "{}", r.body);
        if r.status == 409 {
            assert_eq!(r.body["error"]["extra"]["reason"], "version", "{}", r.body);
        }
    }
    assert!(
        ry.status == 200 || rz.status == 200,
        "{} {}",
        ry.body,
        rz.body
    );
    let held: Vec<(bool, bool)> = vec![
        upload_state(&app, &x).await,
        upload_state(&app, &y).await,
        upload_state(&app, &z).await,
    ];
    assert_eq!(
        held.iter().filter(|s| **s == (true, false)).count(),
        1,
        "{held:?}"
    );
    assert_eq!(held[0], (true, true));
    let stored = get_backup(&app, &ana).await;
    let size = stored.body["byte_size"].as_i64().unwrap();
    // The refused one's upload is released at once, as in the rounds above.
    assert_eq!(stored_bytes(&app, &ana).await, size);
    let mut refs = 0;
    for blob in [&x, &y, &z] {
        refs += refcount(&app, blob).await;
    }
    // The held copy only.
    assert_eq!(refs, 1);
}

// ---- the two gaps of the review

/// Review finding M12: a fetch that meets a revocation of its target in progress waits for the
/// user's row, then finds the device revoked and delivers nothing. The revocation is held open
/// in a transaction of this test, which is the whole race, so the outcome never depends on timing.
#[tokio::test]
async fn history_fetch_waits_for_a_revocation_in_progress_and_then_delivers_nothing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    let (dst, _) = active_device(&app, &ana, "new").await;
    let blob = upload_of(&app, &ana, HISTORY, 1000).await;
    assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
    let own = session_for(&app, &ana, dst);

    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(ana.id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let fetch = get_history(&app, &own, dst);
    tokio::pin!(fetch);
    let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut fetch).await;
    assert!(
        early.is_err(),
        "the fetch answered while the user's row was held by a revocation"
    );
    sqlx::query("UPDATE devices SET revoked_at = now() WHERE id = $1")
        .bind(dst)
        .execute(&mut *holder)
        .await
        .unwrap();
    holder.commit().await.unwrap();

    let r = fetch.await;
    assert_eq!(r.status, 404, "{}", r.body);
    // Nothing was taken: the record waits for its 7 days and the blob is still held.
    assert_eq!(history_rows(&app).await, 1);
    assert_eq!(refcount(&app, &blob).await, 1);
    assert_eq!(upload_state(&app, &blob).await, (true, false));
}

/// A fetch and a revocation of the target that really run together: whichever commits first
/// decides, and the books agree with the answer every time (delivered means the record and its
/// registration are gone, refused means both are still there).
#[tokio::test]
async fn history_fetch_racing_a_revocation_ends_one_way_or_the_other() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (src, _) = active_device(&app, &ana, "old").await;
    // A revocation makes the next certificate wait for a rotation, so the targets are made first.
    let mut targets = Vec::new();
    for _ in 0..6 {
        targets.push(active_device(&app, &ana, "new").await.0);
    }
    for (round, dst) in targets.into_iter().enumerate() {
        let blob = upload_of(&app, &ana, HISTORY, 1000).await;
        assert_eq!(put_history(&app, &ana, dst, src, &blob).await.status, 204);
        let own = session_for(&app, &ana, dst);
        let path = format!("/me/devices/{dst}");
        let (fetched, revoked) = tokio::join!(
            get_history(&app, &own, dst),
            call(&app, "DELETE", &path, None, &own)
        );
        assert_eq!(revoked.status, 204, "round {round}: {}", revoked.body);
        let rows = scalar(
            &app,
            &format!("SELECT count(*) FROM history_transfers WHERE target_device_id = {dst}"),
        )
        .await;
        match fetched.status {
            200 => {
                assert_eq!(rows, 0, "round {round}");
                assert_eq!(refcount(&app, &blob).await, 0, "round {round}");
                assert_eq!(
                    upload_state(&app, &blob).await,
                    (true, true),
                    "round {round}"
                );
            }
            // The revocation ends the device's own session, so a fetch that comes after it is
            // a 401, and one that was already past the session check is a 404.
            401 | 404 => {
                assert_eq!(rows, 1, "round {round}");
                assert_eq!(refcount(&app, &blob).await, 1, "round {round}");
                assert_eq!(
                    upload_state(&app, &blob).await,
                    (true, false),
                    "round {round}"
                );
            }
            other => panic!(
                "round {round}: the fetch answered {other}: {}",
                fetched.body
            ),
        }
    }
}

/// The purge of an account (DESIGN 6.2, steps 1 and 5): the devices step deletes the history
/// record and the backup row, and the media step gives back the blobs they held, so nothing of
/// the account's archives stays counted in storage. Another user's archives are not touched.
#[tokio::test]
async fn account_purge_releases_history_and_backup_blobs() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bea = seed(&app, "bea").await;
    let (a_src, _) = active_device(&app, &ana, "old").await;
    let (a_dst, _) = active_device(&app, &ana, "new").await;
    let (b_src, _) = active_device(&app, &bea, "old").await;
    let (b_dst, _) = active_device(&app, &bea, "new").await;

    let a_history = upload_of(&app, &ana, HISTORY, 1000).await;
    let a_backup = upload_of(&app, &ana, BACKUP, 2000).await;
    let b_history = upload_of(&app, &bea, HISTORY, 300).await;
    let b_backup = upload_of(&app, &bea, BACKUP, 400).await;
    assert_eq!(
        put_history(&app, &ana, a_dst, a_src, &a_history)
            .await
            .status,
        204
    );
    assert_eq!(
        put_backup(&app, &ana, a_src, &a_backup, &SALT_A)
            .await
            .status,
        200
    );
    assert_eq!(
        put_history(&app, &bea, b_dst, b_src, &b_history)
            .await
            .status,
        204
    );
    assert_eq!(
        put_backup(&app, &bea, b_src, &b_backup, &SALT_B)
            .await
            .status,
        200
    );
    // An upload nothing registered yet is given back by the purge too.
    let loose = upload_of(&app, &ana, HISTORY, 50).await;
    assert_eq!(stored_bytes(&app, &ana).await, 3050);

    app.devices.purge_user(ana.id()).await.unwrap();
    assert_eq!(history_rows(&app).await, 1, "only bea's record is left");
    assert_eq!(backup_rows(&app).await, 1, "only bea's backup is left");
    // The rows are gone but the blobs are still held until the media step runs.
    assert_eq!(refcount(&app, &a_history).await, 1);
    assert_eq!(refcount(&app, &a_backup).await, 1);

    app.media.purge_user(ana.id()).await.unwrap();
    for name in [&a_history, &a_backup, &loose] {
        assert_eq!(refcount(&app, name).await, 0, "{name}");
    }
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM uploads WHERE owner_id = {}", ana.id)
        )
        .await,
        0
    );
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM user_storage WHERE user_id = {}",
                ana.id
            )
        )
        .await,
        0
    );
    // Bea's archives are exactly as they were.
    assert_eq!(refcount(&app, &b_history).await, 1);
    assert_eq!(refcount(&app, &b_backup).await, 1);
    assert_eq!(upload_state(&app, &b_history).await, (true, false));
    assert_eq!(upload_state(&app, &b_backup).await, (true, false));
    assert_eq!(stored_bytes(&app, &bea).await, 700);
    // A second run changes nothing.
    app.devices.purge_user(ana.id()).await.unwrap();
    app.media.purge_user(ana.id()).await.unwrap();
    assert_eq!(refcount(&app, &a_history).await, 0);
}

/// The sweep of expired transfers reads them through an index on `expires_at`, not the whole
/// table (migration 0016). The table holds 6000 rows of which three are expired, as it does when
/// every transfer is fetched within a day; the plan, printed with `--nocapture`, is the proof.
#[tokio::test]
async fn history_expiry_sweep_reads_the_expiry_index() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let base = 7_000_000_000_000_i64;
    exec(
        &app,
        &format!(
            "INSERT INTO devices (id, user_id, name, signature_key) \
             SELECT {base} + g, {}, 'bulk', decode(lpad(to_hex(g), 64, '0'), 'hex') \
             FROM generate_series(1, 6000) g",
            ana.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO history_transfers \
               (target_device_id, source_device_id, blob_key, byte_size, expires_at) \
             SELECT {base} + g, {base} + 1, decode(lpad(to_hex(g), 64, '0'), 'hex'), 1, \
                    CASE WHEN g <= 3 THEN now() - interval '1 hour' \
                         ELSE now() + interval '7 days' END \
             FROM generate_series(2, 6000) g"
        ),
    )
    .await;
    exec(&app, "ANALYZE history_transfers").await;
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS) {}",
        sn_devices::EXPIRED_HISTORY_SQL
    )))
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    let plan = plan.join("\n");
    println!("{plan}");
    assert!(
        plan.contains("history_transfers_expires_at"),
        "the sweep does not use the expiry index:\n{plan}"
    );
    assert!(!plan.contains("Seq Scan on history_transfers"), "{plan}");
}

// ---- the server rules of the backup record (Revision 77)

/// A salt as the client writes it: eight random bytes, the marker `sbk1`, the sequence as four
/// big endian bytes.
fn marked_salt(seq: u32) -> [u8; 16] {
    let mut salt = [0x5A; 16];
    salt[8..12].copy_from_slice(b"sbk1");
    salt[12..16].copy_from_slice(&seq.to_be_bytes());
    salt
}

async fn put_expecting(
    app: &App,
    who: &User,
    device: i64,
    blob: &str,
    salt: &[u8],
    expected_version: i64,
) -> Resp {
    let session = session_for(app, who, device);
    call(
        app,
        "PUT",
        "/me/backup",
        Some(backup_body(device, blob, salt, expected_version)),
        &session,
    )
    .await
}

#[tokio::test]
async fn backup_put_comes_only_from_the_session_bound_to_the_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let (other, _) = active_device(&app, &ana, "tablet").await;
    let blob = upload_of(&app, &ana, BACKUP, 100).await;
    let thief = second_session(&app, &ana).await;
    let others = session_for(&app, &ana, other);
    let mut seen = Vec::new();
    for who in [&thief, &others, &ana] {
        let r = call(
            &app,
            "PUT",
            "/me/backup",
            Some(backup_body(dev, &blob, &SALT_A, 0)),
            who,
        )
        .await;
        assert_eq!(r.status, 403, "{}", r.body);
        seen.push(bytes_of(&r));
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]));
    assert_eq!(backup_rows(&app).await, 0);
    assert_eq!(upload_state(&app, &blob).await, (false, false));
    assert_eq!(
        put_backup(&app, &ana, dev, &blob, &SALT_A).await.status,
        200
    );
}

#[tokio::test]
async fn backup_delete_needs_a_certified_device_session_and_a_step_up() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let blob = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(
        put_backup(&app, &ana, dev, &blob, &SALT_A).await.status,
        200
    );
    let session = session_for(&app, &ana, dev);
    // No step up: refused, and the row stays.
    let r = call(&app, "DELETE", "/me/backup", None, &session).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "step_up_required");
    // A thief's session with a step up but no device of its own: refused too.
    let thief = second_session(&app, &ana).await;
    step_up(&app, &thief).await;
    let r = call(&app, "DELETE", "/me/backup", None, &thief).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(backup_rows(&app).await, 1);
    // The device's own session with a step up deletes it.
    step_up(&app, &session).await;
    let r = call(&app, "DELETE", "/me/backup", None, &session).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(backup_rows(&app).await, 0);
}

#[tokio::test]
async fn backup_put_names_the_version_it_read() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let first = upload_of(&app, &ana, BACKUP, 100).await;
    let second = upload_of(&app, &ana, BACKUP, 100).await;
    let third = upload_of(&app, &ana, BACKUP, 100).await;
    // No record: the version to name is 0, and the server answers the version it stored.
    let r = put_expecting(&app, &ana, dev, &first, &SALT_A, 0).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["version"], 1);
    // A version that is not the stored one, higher or lower, is refused with the stored one.
    for expected in [0, 2, 5, i64::MAX] {
        let r = put_expecting(&app, &ana, dev, &second, &SALT_B, expected).await;
        assert_eq!(r.status, 409, "{}", r.body);
        assert_eq!(r.body["error"]["extra"]["reason"], "version");
        assert_eq!(r.body["error"]["extra"]["version"], 1);
    }
    let r = put_expecting(&app, &ana, dev, &second, &SALT_B, -1).await;
    assert_eq!(r.status, 422, "{}", r.body);
    // It was refused for its version above, so its upload is released.
    assert_eq!(upload_state(&app, &second).await, (true, true));
    // The same upload again is a retry whatever version it names, and answers the stored one.
    let r = put_expecting(&app, &ana, dev, &first, &SALT_A, 0).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["version"], 1);
    let r = put_expecting(&app, &ana, dev, &third, &SALT_B, 1).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["version"], 2);
    assert_eq!(get_backup(&app, &ana).await.body["version"], 2);
    assert_eq!(get_backup(&app, &ana).await.body["byte_size"], 100);
    // A turn off removes the row and its version: the next first copy names 0 again.
    let after = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(delete_backup(&app, &ana).await.status, 204);
    let r = put_expecting(&app, &ana, dev, &after, &SALT_A, 2).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["version"], 0);
    let again = upload_of(&app, &ana, BACKUP, 100).await;
    let r = put_expecting(&app, &ana, dev, &again, &SALT_A, 0).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["version"], 1);
}

#[tokio::test]
async fn backup_salt_must_not_come_from_an_earlier_identity() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "phone").await;
    // At the first identity a salt without the marker is accepted, and so is one with it.
    let plain = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(put_backup(&app, &ana, a, &plain, &SALT_A).await.status, 200);
    let rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]);
    let r = rotate_from(&app, &ana, a, rot.body).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(identity_seq(&app, &ana).await, 2);
    let old_marked = upload_of(&app, &ana, BACKUP, 100).await;
    let r = put_backup(&app, &ana, a, &old_marked, &marked_salt(1)).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["reason"], "old_identity");
    assert_eq!(r.body["error"]["extra"]["identity_seq"], 2);
    // A salt without the marker cannot be told from one under a removed key.
    let r = put_backup(&app, &ana, a, &old_marked, &SALT_B).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["reason"], "old_identity");
    assert_eq!(upload_state(&app, &old_marked).await, (true, true));
    // The current sequence, or a later one, is accepted, with an upload of its own.
    let current = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(
        put_backup(&app, &ana, a, &current, &marked_salt(2))
            .await
            .status,
        200
    );
    let next = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(
        put_backup(&app, &ana, a, &next, &marked_salt(3))
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn devices_list_the_identity_sequence_of_their_certificate() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "phone").await;
    let (_, p_pub) = device_key();
    let pending = register(&app, &ana, "new", &p_pub).await;
    let pending_id = pending.body["id"].as_str().unwrap().to_owned();
    let rows = |r: &Resp| r.body.as_array().unwrap().clone();
    let r = call(&app, "GET", "/me/devices", None, &ana).await;
    for row in rows(&r) {
        let want = if row["id"] == pending_id {
            Value::Null
        } else {
            json!(1)
        };
        assert_eq!(row["identity_seq"], want, "{row}");
    }
    let rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub)]);
    assert_eq!(rotate_from(&app, &ana, a, rot.body).await.status, 204);
    let r = call(&app, "GET", "/me/devices", None, &ana).await;
    let active = rows(&r)
        .into_iter()
        .find(|d| d["id"].as_str() == Some(&a.to_string()))
        .unwrap();
    assert_eq!(active["identity_seq"], 2);
}

/// The freeze attack of the review's HIGH 1: the holder device's own session sends a garbage blob
/// with the largest number it can name, and the honest holder must still be able to replace it.
#[tokio::test]
async fn backup_a_counter_chosen_by_a_thief_does_not_freeze_the_holder() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (dev, _) = active_device(&app, &ana, "phone").await;
    let first = upload_of(&app, &ana, BACKUP, 100).await;
    let garbage = upload_of(&app, &ana, BACKUP, 100).await;
    let honest = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(
        put_expecting(&app, &ana, dev, &first, &SALT_A, 0)
            .await
            .status,
        200
    );
    // A thief with the holder's cookie names the largest version, and then the version it read.
    let refused = upload_of(&app, &ana, BACKUP, 100).await;
    let r = put_expecting(&app, &ana, dev, &refused, &SALT_B, i64::MAX).await;
    assert_eq!(r.status, 409, "{}", r.body);
    let r = put_expecting(&app, &ana, dev, &garbage, &SALT_B, 1).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The holder notices, reads the record (version 2) and seals again: that lands.
    let r = put_expecting(&app, &ana, dev, &honest, &SALT_A, 2).await;
    assert_eq!(r.status, 200, "the holder is frozen out: {}", r.body);
    assert_eq!(r.body["version"], 3);
}

#[tokio::test]
async fn backup_a_refused_put_releases_only_an_upload_of_its_own_session() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (phone, _) = active_device(&app, &ana, "phone").await;
    let (tablet, _) = active_device(&app, &ana, "tablet").await;
    let held = upload_of(&app, &ana, BACKUP, 100).await;
    assert_eq!(
        put_expecting(&app, &ana, phone, &held, &SALT_A, 0)
            .await
            .status,
        200
    );
    // The tablet made an upload and has not registered it yet.
    let theirs = upload_of(&app, &ana, BACKUP, 100).await;
    sqlx::query("UPDATE uploads SET session_id = $1 WHERE result_blob = $2")
        .bind(session_for(&app, &ana, tablet).session_id)
        .bind(key_of(&theirs))
        .execute(&app.db.owner)
        .await
        .unwrap();
    // The phone names the tablet's upload with a version it did not read: refused, and the
    // tablet's upload is not the phone's to release.
    let r = put_expecting(&app, &ana, phone, &theirs, &SALT_B, 99).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(upload_state(&app, &theirs).await, (false, false));
    // The tablet's own refused PUT hands its upload back at once.
    let r = put_expecting(&app, &ana, tablet, &theirs, &SALT_B, 0).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(upload_state(&app, &theirs).await, (true, true));
}

#[tokio::test]
async fn backup_a_put_refused_at_validation_releases_the_upload_of_its_own_session() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (phone, _) = active_device(&app, &ana, "phone").await;
    let (tablet, _) = active_device(&app, &ana, "tablet").await;
    let phone_session = session_for(&app, &ana, phone);
    let tablet_session = session_for(&app, &ana, tablet);
    let invalid: [(&str, serde_json::Value); 4] = [
        ("format_version", json!(2)),
        ("expected_version", json!(-1)),
        ("kdf_salt", json!("AAAA")),
        ("kdf_salt", json!("not base64 at all!")),
    ];
    for (field, value) in invalid {
        let mine = upload_of(&app, &ana, BACKUP, 100).await;
        sqlx::query("UPDATE uploads SET session_id = $1 WHERE result_blob = $2")
            .bind(phone_session.session_id)
            .bind(key_of(&mine))
            .execute(&app.db.owner)
            .await
            .unwrap();
        let theirs = upload_of(&app, &ana, BACKUP, 100).await;
        sqlx::query("UPDATE uploads SET session_id = $1 WHERE result_blob = $2")
            .bind(tablet_session.session_id)
            .bind(key_of(&theirs))
            .execute(&app.db.owner)
            .await
            .unwrap();
        // The tablet's upload named by the phone is not the phone's to release.
        let mut body = backup_body(phone, &theirs, &SALT_A, 0);
        body[field] = value.clone();
        let r = call(&app, "PUT", "/me/backup", Some(body), &phone_session).await;
        assert!(
            matches!(r.status, 400 | 422),
            "{field}: {} {}",
            r.status,
            r.body
        );
        assert_eq!(upload_state(&app, &theirs).await, (false, false), "{field}");
        // Its own upload is handed back at once, as for a conflict.
        let mut body = backup_body(phone, &mine, &SALT_A, 0);
        body[field] = value;
        let r = call(&app, "PUT", "/me/backup", Some(body), &phone_session).await;
        assert!(
            matches!(r.status, 400 | 422),
            "{field}: {} {}",
            r.status,
            r.body
        );
        assert_eq!(upload_state(&app, &mine).await, (true, true), "{field}");
    }
}

/// (session, registered, released) of every upload row holding the blob, oldest first.
async fn rows_of(app: &App, name: &str) -> Vec<(Option<i64>, bool, bool)> {
    sqlx::query_as(
        "SELECT session_id, registered_at IS NOT NULL, released_at IS NOT NULL FROM uploads \
         WHERE result_blob = $1 ORDER BY created_at, id",
    )
    .bind(key_of(name))
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

/// A second upload row for a blob that `upload_of` made: the same bytes sent again, which hold
/// the one blob a second time.
async fn same_bytes_again(app: &App, owner: &User, name: &str, size: i64, session: i64) {
    let upload = app.seeds.next_id().unwrap().as_i64();
    sqlx::query("UPDATE blobs SET refcount = refcount + 1 WHERE key = $1 AND ext = 5")
        .bind(key_of(name))
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO uploads (id, owner_id, purpose, declared_size, received_size, content_type, \
         state, result_blob, result_ext, expires_at, session_id, created_at) \
         VALUES ($1, $2, $3, $4, $4, 'application/octet-stream', 1, $5, 5, \
                 now() + interval '24 hours', $6, now() + interval '1 second')",
    )
    .bind(upload)
    .bind(owner.id)
    .bind(BACKUP)
    .bind(size)
    .bind(key_of(name))
    .bind(session)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("UPDATE user_storage SET total_bytes = total_bytes + $2 WHERE user_id = $1")
        .bind(owner.id)
        .bind(size)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

#[tokio::test]
async fn backup_identical_bytes_from_two_sessions_are_released_one_session_at_a_time() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (phone, _) = active_device(&app, &ana, "phone").await;
    let (tablet, _) = active_device(&app, &ana, "tablet").await;
    let phone_session = session_for(&app, &ana, phone);
    let tablet_session = session_for(&app, &ana, tablet);
    // The phone and the tablet each uploaded the same ciphertext: one blob, two upload rows, the
    // tablet's the newer.
    let bytes = upload_of(&app, &ana, BACKUP, 100).await;
    sqlx::query("UPDATE uploads SET session_id = $1 WHERE result_blob = $2")
        .bind(phone_session.session_id)
        .bind(key_of(&bytes))
        .execute(&app.db.owner)
        .await
        .unwrap();
    same_bytes_again(&app, &ana, &bytes, 100, tablet_session.session_id).await;
    assert_eq!(refcount(&app, &bytes).await, 2);
    // The tablet's PUT is refused: its own row goes back and the phone's stays.
    let r = put_expecting(&app, &ana, tablet, &bytes, &SALT_B, 7).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(
        rows_of(&app, &bytes).await,
        vec![
            (Some(phone_session.session_id), false, false),
            (Some(tablet_session.session_id), true, true)
        ]
    );
    assert_eq!(refcount(&app, &bytes).await, 1);
    // The phone's own refused PUT then gives its row back.
    let r = put_expecting(&app, &ana, phone, &bytes, &SALT_B, 7).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(
        rows_of(&app, &bytes).await,
        vec![
            (Some(phone_session.session_id), true, true),
            (Some(tablet_session.session_id), true, true)
        ]
    );
    assert_eq!(refcount(&app, &bytes).await, 0);
}
