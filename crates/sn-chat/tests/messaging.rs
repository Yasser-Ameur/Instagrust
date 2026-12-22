#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Sending, fetching, acknowledging and the retention of messages (DESIGN 4.10.3,
//! 4.10.4). The MLS bytes are framed by hand; the server reads only the header.

mod common;

use common::msg::*;
use common::*;
use serde_json::json;

fn caps() -> sn_core::ChatConfig {
    sn_core::Config::for_tests().chat
}

async fn message_rows(app: &App, cid: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT count(*) FROM chat_messages WHERE conversation_id = {cid}"),
    )
    .await
}

#[tokio::test]
async fn size_caps_by_content_type() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let cfg = caps();
    assert_eq!(cfg.max_application_bytes, 64 * 1024);
    assert_eq!(cfg.max_commit_bytes, 512 * 1024);
    assert_eq!(cfg.max_welcome_bytes, 512 * 1024);
    let (a, a0, _b, _b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let epoch = || async { u64::try_from(epoch_of(&app, cid).await).unwrap() };
    let rows = message_rows(&app, cid).await;
    let next = next_seq_of(&app, cid).await;

    // Over the cap, each content type: 413 and not a trace of it.
    for (content, cap) in [
        (1u8, cfg.max_application_bytes),
        (2, cfg.max_application_bytes),
        (3, cfg.max_commit_bytes),
    ] {
        let big = private_message_of(&group, epoch().await, content, cap + 1);
        let r = send_bytes(&app, &a, cid, a0, &big, None, None).await;
        assert_eq!(r.status, 413, "content {content}: {}", r.body);
        assert_eq!(r.code(), "payload_too_large");
    }
    assert_eq!(message_rows(&app, cid).await, rows);
    assert_eq!(next_seq_of(&app, cid).await, next);

    // At the cap: accepted.
    for (content, cap) in [
        (1u8, cfg.max_application_bytes),
        (2, cfg.max_application_bytes),
        (3, cfg.max_commit_bytes),
    ] {
        let exact = private_message_of(&group, epoch().await, content, cap);
        let r = send_bytes(&app, &a, cid, a0, &exact, None, None).await;
        assert_eq!(r.status, 201, "content {content} at its cap: {}", r.body);
    }

    // A Welcome over its cap is refused whatever else is wrong with the request.
    let commit_bytes = private_message(&group, epoch().await, 3, 100);
    let welcome = welcome_bytes(cfg.max_welcome_bytes + 1);
    let r = send_bytes(
        &app,
        &a,
        cid,
        a0,
        &commit_bytes,
        Some((&[a0 + 1], &[])),
        Some(&welcome),
    )
    .await;
    assert_eq!(r.status, 413, "{}", r.body);

    // The cap comes before any lookup: a conversation that does not exist answers 413 too, so
    // the answer says nothing about it.
    let big = private_message_of(&group, 1, 1, cfg.max_application_bytes + 1);
    let r = call(
        &app,
        "POST",
        &msg_path(cid + 123_456),
        Some(send_body(a0, &fresh_id(), &big, None, None)),
        &a,
    )
    .await;
    assert_eq!(r.status, 413, "{}", r.body);

    // Malformed input is 422: not base64, not a header, a public message, another group's.
    let ok_header = private_message(&group, epoch().await, 1, 10);
    let mut bodies = Vec::new();
    bodies.push(
        json!({"device_id": a0.to_string(), "client_msg_id": fresh_id(),
        "mls_message": "!!!not base64!!!", "declared": null, "welcome": null}),
    );
    bodies.push(send_body(a0, &fresh_id(), &[1, 2, 3], None, None));
    let mut public = ok_header.clone();
    public[3] = 1;
    bodies.push(send_body(a0, &fresh_id(), &public, None, None));
    let other_group = private_message(&[0xCD; 16], epoch().await, 1, 10);
    bodies.push(send_body(a0, &fresh_id(), &other_group, None, None));
    bodies.push(send_body(a0, "not hex", &ok_header, None, None));
    bodies.push(send_body(
        a0,
        &fresh_id(),
        &ok_header,
        Some((&[], &[])),
        None,
    ));
    for body in bodies {
        let r = call(&app, "POST", &msg_path(cid), Some(body.clone()), &a).await;
        assert_eq!(r.status, 422, "{body}: {}", r.body);
    }
}

#[tokio::test]
async fn epoch_cas_race() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let before = deadlocks(&app).await;
    for round in 0..60 {
        let epoch = epoch_of(&app, cid).await;
        let seq = next_seq_of(&app, cid).await;
        let mine = private_message(&group, u64::try_from(epoch).unwrap(), 3, 80);
        let theirs = private_message(&group, u64::try_from(epoch).unwrap(), 3, 90);
        let (x, y) = tokio::join!(
            send_bytes(&app, &a, cid, a0, &mine, None, None),
            send_bytes(&app, &b, cid, b0, &theirs, None, None)
        );
        let (won, lost) = if x.status == 201 { (&x, &y) } else { (&y, &x) };
        assert_eq!(won.status, 201, "round {round}: {} / {}", x.body, y.body);
        assert_eq!(won.body["seq"], seq, "round {round}");
        assert_eq!(lost.status, 409, "round {round}: {}", lost.body);
        assert_eq!(lost.code(), "epoch_conflict");
        assert_eq!(lost.body["error"]["extra"]["current_epoch"], epoch + 1);
        assert_eq!(epoch_of(&app, cid).await, epoch + 1);
        assert_eq!(next_seq_of(&app, cid).await, seq + 1);
    }
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn client_msg_id_dedup() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let id = fresh_id();
    let mls = private_message(&group, 1, 1, 100);
    let first = call(
        &app,
        "POST",
        &msg_path(cid),
        Some(send_body(a0, &id, &mls, None, None)),
        &a,
    )
    .await;
    assert_eq!(first.status, 201, "{}", first.body);
    let next = next_seq_of(&app, cid).await;

    // The retry of an ambiguous send returns the first result, and stores nothing.
    let again = call(
        &app,
        "POST",
        &msg_path(cid),
        Some(send_body(a0, &id, &mls, None, None)),
        &a,
    )
    .await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body, first.body);
    assert_eq!(next_seq_of(&app, cid).await, next);
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM chat_messages WHERE conversation_id = {cid} AND seq = {}",
                first.body["seq"]
            )
        )
        .await,
        1
    );

    // The group moves on: the retry is still answered with the first result, not an epoch conflict.
    assert_eq!(commit(&app, &b, cid, b0, &[], &[]).await.status, 201);
    assert_eq!(send_app(&app, &b, cid, b0).await.status, 201);
    let late = call(
        &app,
        "POST",
        &msg_path(cid),
        Some(send_body(a0, &id, &mls, None, None)),
        &a,
    )
    .await;
    assert_eq!(late.status, 200, "{}", late.body);
    assert_eq!(late.body, first.body);

    // The key is the sender device as well: another device with the same id is a new message.
    let other = call(
        &app,
        "POST",
        &msg_path(cid),
        Some(send_body(
            b0,
            &id,
            &private_message(&group, 2, 1, 50),
            None,
            None,
        )),
        &b,
    )
    .await;
    assert_eq!(other.status, 201, "{}", other.body);
    assert_ne!(other.body["seq"], first.body["seq"]);
}

#[tokio::test]
async fn client_msg_id_dedup_of_a_commit() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1]).await;
    let (a, b) = (&users[0], &users[1]);
    let (a0, b0) = (devices[0][0], devices[1][0]);
    let (c, cd) = user_with(&app, "cat", 1).await;
    mutual(&app, &c, a).await;
    mutual(&app, &c, b).await;
    let r = add_members(&app, a, cid, a0, &[&c]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let group = group_of(&app, cid).await;
    let epoch = u64::try_from(epoch_of(&app, cid).await).unwrap();
    let id = fresh_id();
    let mls = private_message(&group, epoch, 3, 100);
    let welcome = welcome_bytes(100);
    let body = send_body(a0, &id, &mls, Some((&[cd[0]], &[])), Some(&welcome));
    let first = call(&app, "POST", &msg_path(cid), Some(body.clone()), a).await;
    assert_eq!(first.status, 201, "{}", first.body);
    let again = call(&app, "POST", &msg_path(cid), Some(body), a).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body, first.body);
    assert_eq!(epoch_of(&app, cid).await, i64::try_from(epoch).unwrap() + 1);
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM chat_welcomes WHERE device_id = {}",
                cd[0]
            )
        )
        .await,
        1
    );
    let _ = b0;
}

#[tokio::test]
async fn application_epoch_window() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, _b, _b0, cid) = direct_pair(&app).await;
    // Epoch 1: the window is 0 to 1.
    assert_eq!(send_at(&app, &a, cid, a0, 0).await.status, 201);
    assert_eq!(send_at(&app, &a, cid, a0, 1).await.status, 201);
    let r = send_at(&app, &a, cid, a0, 2).await;
    assert_eq!((r.status, r.code()), (409, "epoch_conflict"), "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["current_epoch"], 1);

    // Three more steps: epoch 4, window 2 to 4.
    for _ in 0..3 {
        assert_eq!(commit(&app, &a, cid, a0, &[], &[]).await.status, 201);
    }
    assert_eq!(epoch_of(&app, cid).await, 4);
    for ok in [4, 3, 2] {
        let r = send_at(&app, &a, cid, a0, ok).await;
        assert_eq!(r.status, 201, "epoch {ok}: {}", r.body);
    }
    for bad in [0, 1, 5, 9] {
        let r = send_at(&app, &a, cid, a0, bad).await;
        assert_eq!(
            (r.status, r.code()),
            (409, "epoch_conflict"),
            "epoch {bad}: {}",
            r.body
        );
        assert_eq!(r.body["error"]["extra"]["current_epoch"], 4);
    }
    // Commits and proposals must be at the current epoch exactly.
    let group = group_of(&app, cid).await;
    for content in [2u8, 3] {
        for epoch in [3u64, 5] {
            let m = private_message(&group, epoch, content, 60);
            let r = send_bytes(&app, &a, cid, a0, &m, None, None).await;
            assert_eq!(r.status, 409, "content {content} at {epoch}: {}", r.body);
        }
    }
    let m = private_message(&group, 4, 2, 60);
    let r = send_bytes(&app, &a, cid, a0, &m, None, None).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let kind = scalar(
        &app,
        &format!("SELECT content_type::bigint FROM chat_messages WHERE conversation_id = {cid} AND seq = {}", r.body["seq"]),
    )
    .await;
    assert_eq!(kind, 2);
    assert_eq!(
        epoch_of(&app, cid).await,
        4,
        "a proposal does not move the epoch"
    );
}

#[tokio::test]
async fn removal_pending_blocks_messages() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    assert_eq!(send_app(&app, b, cid, b0).await.status, 201);

    let r = remove(&app, a, cid, c).await;
    assert_eq!(r.status, 204, "{}", r.body);
    // Every member device is refused, and told which leaves to remove.
    for (who, device) in [(a, a0), (b, b0)] {
        let r = send_app(&app, who, cid, device).await;
        assert_eq!((r.status, r.code()), (409, "removal_pending"), "{}", r.body);
        assert_eq!(
            r.body["error"]["extra"]["pending_removals"],
            json!([c0.to_string()])
        );
    }
    // The removed user's own device is not a member's: 404.
    assert_eq!(send_app(&app, c, cid, c0).await.status, 404);
    // Handshakes are not application messages: a proposal still goes through.
    let group = group_of(&app, cid).await;
    let epoch = u64::try_from(epoch_of(&app, cid).await).unwrap();
    let proposal = private_message(&group, epoch, 2, 60);
    assert_eq!(
        send_bytes(&app, b, cid, b0, &proposal, None, None)
            .await
            .status,
        201
    );
    // A removal of a leaf nobody asked to remove is refused, and changes nothing.
    let epoch_before = epoch_of(&app, cid).await;
    let r = commit(&app, b, cid, b0, &[], &[a0]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(epoch_of(&app, cid).await, epoch_before);
    assert_eq!(leaves(&app, cid).await.len(), 3);

    // The removal commit is accepted at once, by any member device.
    let r = commit(&app, b, cid, b0, &[], &[c0]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(epoch_of(&app, cid).await, epoch_before + 1);
    assert_eq!(
        leaves(&app, cid)
            .await
            .iter()
            .map(|l| l.0)
            .collect::<Vec<_>>(),
        vec![a0, b0]
    );
    assert!(removals(&app, cid).await.is_empty());
    let r = send_app(&app, a, cid, a0).await;
    assert_eq!(r.status, 201, "{}", r.body);
    // The commit reached the two remaining devices and not the removed one.
    assert_eq!(
        seqs_for(&app, a, cid, a0, 0).await.last().copied(),
        r.body["seq"].as_i64()
    );
    assert_eq!(fetch_after(&app, c, cid, c0, 0).await.status, 404);
}

#[tokio::test]
async fn delivery_after_add() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 1).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    let (c, cd) = user_with(&app, "cat", 1).await;
    mutual(&app, &a, &b).await;
    mutual(&app, &a, &c).await;
    mutual(&app, &b, &c).await;
    let (a0, b0, c0) = (ad[0], bd[0], cd[0]);
    let cid = created(&app, &a, a0, &[&b], false).await;
    // A message before the add: seq 1 at epoch 0.
    assert_eq!(send_app(&app, &a, cid, a0).await.body["seq"], 1);
    let r = commit(&app, &a, cid, a0, &[b0], &[]).await;
    assert_eq!(
        (r.status, r.body["seq"].clone()),
        (201, json!(2)),
        "{}",
        r.body
    );
    assert_eq!(epoch_of(&app, cid).await, 1);
    // The new leaf starts after its commit.
    assert_eq!(
        leaves(&app, cid).await,
        vec![(a0, false, 1, 0), (b0, false, 3, 0)]
    );

    let w = welcomes_of(&app, &b, b0).await;
    assert_eq!(w.status, 200, "{}", w.body);
    let list = w.body.as_array().unwrap();
    assert_eq!(list.len(), 1);
    let first = &list[0];
    let group = group_of(&app, cid).await;
    // What the joiner is told comes from the server's state at the commit.
    assert_eq!(first["conversation_id"], cid.to_string());
    assert_eq!(first["commit_seq"], 2);
    assert_eq!(first["epoch"], 1);
    assert_eq!(first["group_id"], b64(&group));
    // Device ids only, as decimal strings in ascending order: no user id is named.
    assert_eq!(first["roster"], json!([a0.to_string(), b0.to_string()]));
    assert_eq!(first["added"], json!([b0.to_string()]));
    assert!(!first.to_string().contains(&a.id.to_string()));
    assert!(!first.to_string().contains(&b.id.to_string()));
    assert!(first["welcome"].as_str().is_some_and(|w| !w.is_empty()));
    assert!(first["id"].as_str().is_some());

    // Nothing before the add is delivered to the new device, the commit itself included.
    assert_eq!(seqs_for(&app, &b, cid, b0, 0).await, Vec::<i64>::new());
    let sent = send_app(&app, &a, cid, a0).await;
    assert_eq!(sent.body["seq"], 3);
    let got = fetch_after(&app, &b, cid, b0, 0).await;
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(got.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(got.body["items"][0]["seq"], 3);
    assert_eq!(got.body["items"][0]["sender_device_id"], a0.to_string());
    assert_eq!(got.body["items"][0]["content_type"], "application");
    assert_eq!(got.body["last_seq"], 3);
    assert!(got.body["gap"].is_null());
    // The sender reads everything from its own start.
    assert_eq!(seqs_for(&app, &a, cid, a0, 0).await, vec![1, 2, 3]);

    // A second commit adds the third user's device: its roster holds all three, and the first
    // welcome keeps what it said.
    assert_eq!(add_members(&app, &a, cid, a0, &[&c]).await.status, 204);
    let r = commit(&app, &a, cid, a0, &[c0], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let second = welcomes_of(&app, &c, c0).await.body[0].clone();
    assert_eq!(second["epoch"], 2);
    assert_eq!(
        second["roster"],
        json!([a0.to_string(), b0.to_string(), c0.to_string()])
    );
    assert_eq!(second["added"], json!([c0.to_string()]));
    let again = welcomes_of(&app, &b, b0).await.body[0].clone();
    assert_eq!(again, *first);

    // A welcome is deleted by its own device, once.
    let id = first["id"].as_str().unwrap();
    let r = call(
        &app,
        "DELETE",
        &format!("/devices/{b0}/welcomes/{id}"),
        None,
        &session_for(&app, &b, b0),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(welcomes_of(&app, &b, b0).await.body, json!([]));
    let r = call(
        &app,
        "DELETE",
        &format!("/devices/{b0}/welcomes/{id}"),
        None,
        &session_for(&app, &b, b0),
    )
    .await;
    assert_eq!(r.status, 404);
    // Another user's device sees a missing device, as for one that does not exist.
    let theirs = call(&app, "GET", &format!("/devices/{b0}/welcomes"), None, &c).await;
    let none = call(&app, "GET", "/devices/999999999/welcomes", None, &c).await;
    assert_eq!((theirs.status, &theirs.body), (404, &none.body));
    assert_eq!(none.status, 404);
}

#[tokio::test]
async fn revoked_device_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 2]).await;
    let (a, b) = (&users[0], &users[1]);
    let (a0, b0, b1) = (devices[0][0], devices[1][0], devices[1][1]);
    assert_eq!(send_app(&app, b, cid, b1).await.status, 201);

    // Revoked, and the hook has not run: no pending removal exists yet.
    assert_eq!(revoke(&app, b, b1).await.status, 204);
    assert!(removals(&app, cid).await.is_empty());
    // The revocation ended the session bound to the device; the user's own session asks.
    app.device_sessions.lock().unwrap().remove(&b1);
    // The revoked device is a missing device on every route.
    let s = session_for(&app, b, b1);
    assert_eq!(send_app(&app, &s, cid, b1).await.status, 404);
    assert_eq!(fetch_after(&app, &s, cid, b1, 0).await.status, 404);
    assert_eq!(ack_to(&app, &s, cid, b1, 1).await.status, 404);
    assert_eq!(welcomes_of(&app, &s, b1).await.status, 404);
    assert_eq!(pending_adds_of(&app, &s, b1).await.status, 404);
    assert_eq!(rejoin(&app, &s, cid, b1).await.status, 404);
    // Application messages of the others are refused at once, naming the revoked leaf.
    for (who, device) in [(a, a0), (b, b0)] {
        let r = send_app(&app, who, cid, device).await;
        assert_eq!((r.status, r.code()), (409, "removal_pending"), "{}", r.body);
        assert_eq!(
            r.body["error"]["extra"]["pending_removals"],
            json!([b1.to_string()])
        );
    }
    // The hook's removal does not change the answer.
    app.deliver().await;
    assert_eq!(removals(&app, cid).await.len(), 1);
    let r = send_app(&app, a, cid, a0).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(
        r.body["error"]["extra"]["pending_removals"],
        json!([b1.to_string()])
    );
    // The removal commit goes through, and messages flow again.
    let r = commit(&app, a, cid, a0, &[], &[b1]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(removals(&app, cid).await.is_empty());
    assert_eq!(send_app(&app, a, cid, a0).await.status, 201);
    assert_eq!(send_app(&app, b, cid, b0).await.status, 201);
}

#[tokio::test]
async fn a_revoked_leaf_is_removed_before_its_removal_is_recorded() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 2]).await;
    let (a, b) = (&users[0], &users[1]);
    let (a0, b1) = (devices[0][0], devices[1][1]);
    assert_eq!(revoke(&app, b, b1).await.status, 204);
    app.device_sessions.lock().unwrap().remove(&b1);
    // No pending removal and no hook: the commit that removes the revoked device is still taken.
    assert!(removals(&app, cid).await.is_empty());
    let r = commit(&app, a, cid, a0, &[], &[b1]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(leaves(&app, cid).await.iter().all(|l| l.0 != b1));
    assert_eq!(send_app(&app, a, cid, a0).await.status, 201);
}

#[tokio::test]
async fn gap_reported_after_retention() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let mut seqs = Vec::new();
    for _ in 0..5 {
        seqs.push(
            send_app(&app, &a, cid, a0).await.body["seq"]
                .as_i64()
                .unwrap(),
        );
    }
    assert_eq!(seqs, vec![2, 3, 4, 5, 6]);
    // Nothing is missing yet.
    let r = fetch_after(&app, &b, cid, b0, 0).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 5);
    assert!(r.body["gap"].is_null());

    // The first three are older than the retention.
    exec(
        &app,
        &format!(
            "UPDATE chat_messages SET created_at = now() - interval '31 days' \
         WHERE conversation_id = {cid} AND seq BETWEEN 2 AND 4"
        ),
    )
    .await;
    app.run_job("chat.gc").await;
    assert_eq!(seqs_for(&app, &b, cid, b0, 0).await, vec![5, 6]);
    let r = fetch_after(&app, &b, cid, b0, 0).await;
    assert_eq!(r.body["gap"], json!({"from": 2, "to": 4}));
    assert_eq!(r.body["last_seq"], 6);
    let r = fetch_after(&app, &b, cid, b0, 3).await;
    assert_eq!(r.body["gap"], json!({"from": 4, "to": 4}));
    assert_eq!(r.body["items"].as_array().unwrap().len(), 2);
    for after in [4, 5, 6] {
        let r = fetch_after(&app, &b, cid, b0, after).await;
        assert!(r.body["gap"].is_null(), "after {after}: {}", r.body);
    }
    // Everything gone: the whole range is the gap.
    exec(&app, &format!("UPDATE chat_messages SET created_at = now() - interval '31 days' WHERE conversation_id = {cid}")).await;
    app.run_job("chat.gc").await;
    let r = fetch_after(&app, &b, cid, b0, 1).await;
    assert_eq!(r.body["items"], json!([]));
    assert_eq!(r.body["gap"], json!({"from": 2, "to": 6}));
    assert_eq!(r.body["last_seq"], 6);
    // The limit pages the items, and the next page continues from the last seq.
    let (a2, a20, b2, b20, cid2) = direct_pair(&app).await;
    for _ in 0..4 {
        send_app(&app, &a2, cid2, a20).await;
    }
    let r = call(
        &app,
        "GET",
        &format!("/conversations/{cid2}/messages?device_id={b20}&after_seq=0&limit=3"),
        None,
        &b2,
    )
    .await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 3);
    // The largest cursor a client can send answers an empty page: it must not overflow.
    let r = fetch_after(&app, &b2, cid2, b20, i64::MAX).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body["items"], json!([]));
}

#[tokio::test]
async fn large_envelope_sent_as_fetch() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let limit = caps().ws_push_max_bytes;
    assert_eq!(limit, 256 * 1024);
    let envelope = |len: usize| sn_hub::Envelope {
        conversation_id: sn_core::Id::from_i64(cid),
        seq: 9,
        sender_device_id: sn_core::Id::from_i64(a0),
        content_type: "commit".into(),
        epoch: 1,
        mls_message: "A".repeat(len),
        declared: None,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    let base = serde_json::to_vec(&envelope(0)).unwrap().len();
    // The frame is the envelope itself up to the limit, and a fetch frame above it.
    assert!(matches!(
        sn_chat::push_frame(envelope(limit - base), limit),
        sn_hub::ServerFrame::Msg { .. }
    ));
    match sn_chat::push_frame(envelope(limit - base + 1), limit) {
        sn_hub::ServerFrame::Fetch {
            conversation_id,
            seq,
        } => {
            assert_eq!((conversation_id.as_i64(), seq), (cid, 9));
        }
        other => panic!("expected a fetch frame, got {other:?}"),
    }
    // The same message is read whole over REST.
    let big = private_message_of(&group, 1, 3, 400 * 1024);
    let r = send_bytes(&app, &a, cid, a0, &big, Some((&[], &[])), None).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let got = fetch_after(&app, &b, cid, b0, 0).await;
    assert_eq!(got.status, 200, "{}", got.status);
    let item = &got.body["items"][0];
    assert_eq!(item["content_type"], "commit");
    assert_eq!(
        item["mls_message"].as_str().unwrap().len(),
        (400 * 1024usize).div_ceil(3) * 4
    );
}

#[tokio::test]
async fn chat_gc_retention() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    // Commit seq 1; messages 2, 3, 4 and 5.
    for _ in 0..4 {
        assert_eq!(send_app(&app, a, cid, a0).await.status, 201);
    }
    app.run_job("chat.gc").await;
    assert_eq!(message_rows(&app, cid).await, 5, "nobody acked: all stay");
    // Two of three devices acked: all stay.
    assert_eq!(ack_to(&app, a, cid, a0, 5).await.status, 204);
    assert_eq!(ack_to(&app, b, cid, b0, 4).await.status, 204);
    app.run_job("chat.gc").await;
    // Seq 1 is the commit that added the other two, which they never fetch: only the sender's
    // own ack counts for it.
    assert_eq!(seqs_for(&app, a, cid, a0, 0).await, vec![2, 3, 4, 5]);
    // The third acks 3: seq 1 to 3 are acked by all, 4 and 5 are not.
    assert_eq!(ack_to(&app, c, cid, c0, 3).await.status, 204);
    app.run_job("chat.gc").await;
    assert_eq!(seqs_for(&app, a, cid, a0, 0).await, vec![4, 5]);
    // An ack never goes back, and not past the last seq.
    assert_eq!(ack_to(&app, c, cid, c0, 1).await.status, 204);
    assert_eq!(
        leaves(&app, cid)
            .await
            .iter()
            .find(|l| l.0 == c0)
            .unwrap()
            .3,
        3
    );
    assert_eq!(ack_to(&app, c, cid, c0, 6).await.status, 422);
    assert_eq!(ack_to(&app, c, cid, c0, -1).await.status, 422);
    // A message older than the retention goes whoever has not acked it.
    exec(&app, &format!("UPDATE chat_messages SET created_at = now() - interval '31 days' WHERE conversation_id = {cid} AND seq = 4")).await;
    app.run_job("chat.gc").await;
    assert_eq!(seqs_for(&app, a, cid, a0, 0).await, vec![5]);
    // A device that is on its way out holds nothing back: the member whose removal is pending.
    assert_eq!(remove(&app, a, cid, c).await.status, 204);
    app.run_job("chat.gc").await;
    assert_eq!(message_rows(&app, cid).await, 1, "b has not acked seq 5");
    assert_eq!(ack_to(&app, b, cid, b0, 5).await.status, 204);
    app.run_job("chat.gc").await;
    assert_eq!(
        message_rows(&app, cid).await,
        0,
        "the removed device cannot hold seq 5 back"
    );

    // Welcomes older than the retention are deleted, younger ones kept.
    let welcomes = scalar(&app, "SELECT count(*) FROM chat_welcomes").await;
    assert!(welcomes >= 2);
    exec(&app, &format!("UPDATE chat_welcomes SET created_at = now() - interval '31 days' WHERE device_id = {b0}")).await;
    app.run_job("chat.gc").await;
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM chat_welcomes WHERE device_id = {b0}")
        )
        .await,
        0
    );
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM chat_welcomes WHERE device_id = {c0}")
        )
        .await,
        1
    );

    // Claims that ran out are released; a live claim is kept.
    let (users2, devices2, cid2) = group_of_users(&app, &[1, 1]).await;
    let (n, nd) = user_with(&app, "newcomer", 1).await;
    mutual(&app, &n, &users2[0]).await;
    assert_eq!(
        add_members(&app, &users2[0], cid2, devices2[0][0], &[&n])
            .await
            .status,
        204
    );
    assert_eq!(
        adds(&app, cid2).await,
        vec![(nd[0], Some(devices2[0][0]), false)]
    );
    app.run_job("chat.gc").await;
    assert_eq!(adds(&app, cid2).await.len(), 1);
    assert_eq!(
        adds(&app, cid2).await[0].1,
        Some(devices2[0][0]),
        "a live claim stays"
    );
    exec(&app, &format!("UPDATE pending_device_adds SET claimed_until = now() - interval '1 minute' WHERE conversation_id = {cid2}")).await;
    app.run_job("chat.gc").await;
    assert_eq!(adds(&app, cid2).await, vec![(nd[0], None, false)]);
    assert_eq!(scalar(&app, &format!("SELECT count(*) FROM pending_device_adds WHERE conversation_id = {cid2} AND claimed_until IS NOT NULL")).await, 0);
}

#[tokio::test]
async fn the_stored_envelope_is_readable_for_a_report() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, _b, _b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let mls = private_message(&group, 1, 1, 77);
    let r = send_bytes(&app, &a, cid, a0, &mls, None, None).await;
    let seq = r.body["seq"].as_i64().unwrap();
    let found = app
        .chat
        .envelope(sn_core::Id::from_i64(cid), seq)
        .await
        .unwrap();
    assert_eq!(found, Some((sn_core::Id::from_i64(a0), 1, mls)));
    assert_eq!(
        app.chat
            .envelope(sn_core::Id::from_i64(cid), seq + 50)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        app.chat
            .envelope(sn_core::Id::from_i64(cid + 9), seq)
            .await
            .unwrap(),
        None
    );
}
