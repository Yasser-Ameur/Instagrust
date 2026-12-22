#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Duties 6 and 8 and the attachment route. Nobody learns from an answer whether a
//! conversation or a device exists, and nothing readable reaches a log.

mod common;

use common::msg::*;
use common::*;
use serde_json::{Value, json};

/// Every conversation route with its answer for `device` of `who` in `cid`.
async fn answers(
    app: &App,
    who: &User,
    device: i64,
    cid: i64,
    other_device: i64,
) -> Vec<(u16, Value)> {
    let mls = private_message(&[0xAB; 16], 1, 1, 60);
    let s = session_for(app, who, device);
    let mut out = Vec::new();
    let mut push = |r: Resp| out.push((r.status, r.body));
    push(
        call(
            app,
            "POST",
            &msg_path(cid),
            Some(send_body(device, &fresh_id(), &mls, None, None)),
            &s,
        )
        .await,
    );
    push(fetch_after(app, who, cid, device, 0).await);
    push(ack_to(app, who, cid, device, 1).await);
    push(rejoin(app, who, cid, device).await);
    push(claim_add(app, who, cid, device, other_device).await);
    out
}

#[tokio::test]
async fn nobody_learns_whether_a_conversation_or_device_exists() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    // One who never joined, one who left, one who was removed, one who declined a request.
    let (outsider, od) = user_with(&app, "out", 1).await;
    let (d, dd) = user_with(&app, "dee", 1).await;
    assert_eq!(add_members(&app, a, cid, a0, &[&d]).await.status, 204);
    assert_eq!(act(&app, &d, cid, "decline").await.status, 204);
    assert_eq!(act(&app, b, cid, "leave").await.status, 204);
    assert_eq!(remove(&app, a, cid, c).await.status, 204);

    let missing = cid + 424_242;
    for (who, device, label) in [
        (&outsider, od[0], "never joined"),
        (b, b0, "left"),
        (c, c0, "removed"),
        (&d, dd[0], "declined"),
    ] {
        let real = answers(&app, who, device, cid, a0).await;
        let none = answers(&app, who, device, missing, a0).await;
        assert!(none.iter().all(|r| r.0 == 404), "{label}: {none:?}");
        assert_eq!(
            real, none,
            "{label} must look like a conversation that does not exist"
        );
    }
    // A device that is not the caller's looks like a device that does not exist, in a
    // conversation they are in, and in one they are not.
    for target in [cid, missing] {
        let theirs = answers(&app, a, b0, target, a0).await;
        let nobody = answers(&app, a, 987_654_321, target, a0).await;
        assert!(theirs.iter().all(|r| r.0 == 404), "{theirs:?}");
        assert_eq!(theirs, nobody);
    }
    for path in ["welcomes", "pending-adds"] {
        let theirs = call(&app, "GET", &format!("/devices/{b0}/{path}"), None, a).await;
        let nobody = call(&app, "GET", &format!("/devices/987654321/{path}"), None, a).await;
        assert_eq!((theirs.status, theirs.body), (404, nobody.body));
    }
    // And the same for a device id that is not an id.
    let r = call(&app, "GET", "/devices/not-an-id/welcomes", None, a).await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn a_blocked_direct_conversation_answers_404() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    assert_eq!(send_app(&app, &a, cid, a0).await.status, 201);
    block(&app, &b, &a).await;
    let r = send_app(&app, &a, cid, a0).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = send_app(&app, &b, cid, b0).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let group = group_of(&app, cid).await;
    let mls = private_message(&group, 1, 1, 60);
    let missing = send_bytes(&app, &a, cid + 99, a0, &mls, None, None).await;
    assert_eq!(r.body, missing.body);
}

#[tokio::test]
async fn attachments_are_registered_once_and_released_by_chat_gc() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, _, b, _, _) = direct_pair(&app).await;
    let name = upload_ciphertext(&app, &a, &[7u8; 5_000]).await;
    let other = upload_ciphertext(&app, &a, &[8u8; 3_000]).await;
    let stored = scalar(
        &app,
        &format!(
            "SELECT total_bytes FROM user_storage WHERE user_id = {}",
            a.id
        ),
    )
    .await;
    assert_eq!(stored, 8_000);

    // Not the owner's, not an upload, not a name, not a chat blob name.
    for bad in [
        json!({"blob": name}),
        json!({"blob": "0".repeat(64) + ".bin"}),
        json!({"blob": "nope"}),
        json!({"blob": name.replace(".bin", ".jpg")}),
    ] {
        let r = post(&app, &b, "/attachments", bad.clone()).await;
        assert_eq!(r.status, 404, "{bad}: {}", r.body);
    }
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM attachment_blobs").await,
        0
    );
    let r = post(&app, &a, "/attachments", json!({"blob": name})).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT byte_size FROM attachment_blobs WHERE uploader_id = {}",
                a.id
            )
        )
        .await,
        5_000
    );
    // A second registration of the same upload finds nothing to claim.
    let r = post(&app, &a, "/attachments", json!({"blob": name})).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = post(&app, &a, "/attachments", json!({"blob": other})).await;
    assert_eq!(r.status, 204, "{}", r.body);

    // The younger blob stays; the older one is released after 30 days.
    exec(&app, &format!(
        "UPDATE attachment_blobs SET created_at = now() - interval '31 days' WHERE byte_size = 5000 AND uploader_id = {}",
        a.id
    )).await;
    app.run_job("chat.gc").await;
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM attachment_blobs").await,
        1
    );
    let stored = scalar(
        &app,
        &format!(
            "SELECT total_bytes FROM user_storage WHERE user_id = {}",
            a.id
        ),
    )
    .await;
    assert_eq!(stored, 3_000, "the released blob's bytes are given back");
    let key = sn_store::BlobName::parse(&name).unwrap().key.0.to_vec();
    let refcount: i32 = sqlx::query_scalar("SELECT refcount FROM blobs WHERE key = $1")
        .bind(&key)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(refcount, 0);
    app.run_job("chat.gc").await;
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM attachment_blobs").await,
        1,
        "a second run changes nothing"
    );
}

/// No readable bytes, key or secret reaches a log: a `tracing` call of this crate names ids, sizes
/// and counts, and never a field that holds a message, a Welcome, a key package or a key.
#[test]
fn logs_hold_ids_and_sizes_only() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        "body", "mls", "welcome", "package", "secret", "plain", "cipher", "payload", "declared",
        "token", "cookie", "password", "seed", "key",
    ];
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("tracing::") {
            rest = &rest[at + "tracing::".len()..];
            let Some(open) = rest.find("!(") else { break };
            let level = &rest[..open];
            if !["error", "warn", "info", "debug", "trace"].contains(&level) {
                continue;
            }
            let call = &rest[open..];
            let end = call.find(");").unwrap();
            let call = &call[..end];
            seen += 1;
            // The literal message may say what it likes; the fields may not.
            let mut fields = String::new();
            let mut in_string = false;
            for ch in call.chars() {
                match ch {
                    '"' => in_string = !in_string,
                    _ if !in_string => fields.push(ch),
                    _ => {}
                }
            }
            let fields = fields.to_lowercase();
            for word in forbidden {
                assert!(
                    !fields.contains(word),
                    "{} logs a field with `{word}`: {call}",
                    path.display()
                );
            }
        }
    }
    assert!(seen > 0, "the scan found no tracing call at all");
}

/// A message sent by a request that passed the session layer before the deletion request
/// committed is refused and stores nothing: the sender's state is read under the sender's row
/// lock (it was already, so this pins it, as it pins the other write paths).
#[tokio::test]
async fn a_message_in_flight_when_the_sender_goes_pending_is_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, _b, _b0, cid) = direct_pair(&app).await;
    assert_eq!(send_app(&app, &a, cid, a0).await.status, 201);
    let before = next_seq_of(&app, cid).await;
    let r = asked_while_going_pending(&app, &a, send_app(&app, &a, cid, a0)).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(next_seq_of(&app, cid).await, before, "a message was stored");
}
