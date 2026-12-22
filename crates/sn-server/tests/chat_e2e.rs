#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! Chat on the assembled server: the messages routes, the reports of messages,
//! the devices that are not leaves, the switch `chat.enabled`, the order of the purge, the
//! WebSocket frames and the body limit. The client is the native sn-mls crate, and every step
//! goes through the mounted routes and a real listener.

mod common;

use std::time::Duration;

use common::chat::*;
use common::ws;
use common::*;
use serde_json::{Value, json};

/// A stored message report: the sender's device, epoch, ciphertext, plaintext and owner.
type ReportedMessage = (
    Option<i64>,
    Option<i64>,
    Option<Vec<u8>>,
    Option<String>,
    Option<i64>,
);

/// A report of a message by a member reaches sn-safety with the envelope as chat holds it, and a
/// non member's report, or one of a message never sent, answers exactly like a missing
/// conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn message_report_end_to_end() {
    let Some(env) = Env::new("chat-report").await else {
        return;
    };
    let app = env.app().clone();
    let ana = person(&app, "ana").await;
    let bea = person(&app, "bea").await;
    let cat = person(&app, "cat").await;
    befriend(&app, &ana, &bea).await;
    let mut da = device(&app, &ana, "a").await;
    let mut db = device(&app, &bea, "b").await;
    let (cid, group) = create(&app, &mut da, &ana, &[(&bea, &db)], true).await;
    let rows = welcomes(&app, &db).await;
    assert_eq!(rows.len(), 1);
    join(&app, &mut db, &rows[0], &[&ana, &bea]).await;
    let said = "report-me-plaintext-1f9e";
    let sent = say(&app, &mut da, &cid, &group, said).await;
    assert_eq!(sent.status, 201, "{}", sent.body);
    let seq = sent.body["seq"].as_i64().unwrap();
    let envelopes = fetch(&app, &db, &cid, 0).await;
    let envelope = envelopes.iter().find(|e| e["seq"] == seq).unwrap().clone();
    let read_back = read(&app, &mut db, &envelope, &[&ana, &bea]).await;
    assert_eq!(read_back.as_deref(), Some(said));

    let body = |conversation: &str, seq: i64, plaintext: &str| {
        json!({
            "target_type": "message", "target_id": null, "category": "illegal_threat",
            "explanation": "", "conversation_id": conversation, "message_seq": seq,
            "message_plaintext": plaintext,
        })
    };
    let report = |sid: String, b: Value| {
        let app = app.clone();
        async move { call(&app, "POST", "/api/v1/reports", Some(&sid), Some(b)).await }
    };
    let ok = report(bea.sid.clone(), body(&cid, seq, said)).await;
    assert_eq!(ok.status, 201, "{}", ok.body);
    let id: i64 = ok.body["id"].as_str().unwrap().parse().unwrap();
    let row: ReportedMessage = sqlx::query_as(
        "SELECT message_sender_device, message_epoch, message_ciphertext, message_plaintext, \
             target_owner_id FROM reports WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&env.db.owner)
    .await
    .unwrap();
    assert_eq!(row.0, Some(da.id.parse().unwrap()), "the sender's device");
    assert_eq!(row.1, envelope["epoch"].as_i64(), "the epoch");
    assert_eq!(
        row.2.as_deref(),
        Some(unb64(envelope["mls_message"].as_str().unwrap()).as_slice()),
        "the stored ciphertext"
    );
    assert_eq!(row.3.as_deref(), Some(said));
    assert_eq!(
        row.4,
        Some(ana.id.parse().unwrap()),
        "the sender is the owner"
    );

    // A non member, a message never sent, and a conversation that does not exist: one answer.
    let outsider = report(cat.sid.clone(), body(&cid, seq, said)).await;
    let never_sent = report(bea.sid.clone(), body(&cid, seq + 50, said)).await;
    let missing = report(cat.sid.clone(), body("4611686018427387", seq, said)).await;
    assert_eq!(outsider.status, 404, "{}", outsider.body);
    assert_eq!(
        outsider.raw, missing.raw,
        "a non member's report differs from a missing one"
    );
    assert_eq!(never_sent.status, 404, "{}", never_sent.body);
    assert_eq!(never_sent.raw, missing.raw);
    assert_eq!(env.scalar("SELECT count(*) FROM reports").await, 1);
    env.finish().await;
}

/// A device that is not certified, one that is certified and not a leaf, and one of another
/// user cannot send, fetch or get frames.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghost_device_refused() {
    let Some(env) = Env::new("chat-ghost").await else {
        return;
    };
    let app = env.app().clone();
    let server = ws::serve(&env).await;
    let ana = person(&app, "ana").await;
    let bea = person(&app, "bea").await;
    befriend(&app, &ana, &bea).await;
    let mut da = device(&app, &ana, "a").await;
    let mut db = device(&app, &bea, "b").await;
    let (cid, group) = create(&app, &mut da, &ana, &[(&bea, &db)], true).await;
    let rows = welcomes(&app, &db).await;
    join(&app, &mut db, &rows[0], &[&ana, &bea]).await;
    // Ana's two ghosts: registered and never certified, and certified after the commit, so a
    // pending add exists and no commit has made it a leaf.
    let uncertified = register(&app, &ana, "uncertified").await;
    let not_leaf = device(&app, &ana, "not-a-leaf").await;
    assert_eq!(
        env.scalar(&format!(
            "SELECT count(*) FROM conversation_devices WHERE device_id = {}",
            not_leaf.id
        ))
        .await,
        0
    );

    let mut sa = server.connect(&da.sid, Some(&da.id)).await;
    ws::ready(&mut sa).await;
    let mut ghost_socket = server.connect(&not_leaf.sid, Some(&not_leaf.id)).await;
    ws::ready(&mut ghost_socket).await;

    // Sending and fetching: each ghost, and a device id that does not exist, answer one way.
    let out: Value = serde_json::from_str(&da.client.encrypt(&group, b"ghost").unwrap()).unwrap();
    let mls = out["mls_message"].as_str().unwrap().to_owned();
    let nowhere = "4611686018427387";
    let mut sends = Vec::new();
    let mut fetches = Vec::new();
    for (sid, device) in [
        (&ana.sid, nowhere),
        (&ana.sid, uncertified.id.as_str()),
        (&not_leaf.sid, not_leaf.id.as_str()),
        (&ana.sid, db.id.as_str()),
    ] {
        sends.push(send_raw(&app, sid, &cid, device, &mls, None, None).await);
        fetches.push(
            call(
                &app,
                "GET",
                &format!(
                    "/api/v1/conversations/{cid}/messages?device_id={device}&after_seq=0&limit=50"
                ),
                Some(sid),
                None,
            )
            .await,
        );
    }
    for (i, r) in sends.iter().chain(fetches.iter()).enumerate() {
        assert_eq!(r.status, 404, "request {i}: {}", r.body);
    }
    assert_eq!(
        sends[0].raw, sends[1].raw,
        "an uncertified device is not a missing one"
    );
    assert_eq!(
        sends[0].raw, sends[2].raw,
        "a device that is not a leaf is not a missing one"
    );
    assert_eq!(
        sends[0].raw, sends[3].raw,
        "another user's device is not a missing one"
    );
    assert_eq!(fetches[0].raw, fetches[1].raw);
    assert_eq!(fetches[0].raw, fetches[2].raw);
    assert_eq!(fetches[0].raw, fetches[3].raw);
    assert_eq!(
        env.scalar(&format!(
            "SELECT count(*) FROM chat_messages WHERE conversation_id = {cid} AND seq > 1"
        ))
        .await,
        0,
        "a ghost's message was stored"
    );

    // Frames: a socket naming an uncertified device or another user's is closed with 4003, and
    // a certified device that is not a leaf is in and gets nothing of the conversation.
    let mut refused = server.connect(&ana.sid, Some(&uncertified.id)).await;
    assert_eq!(ws::closed(&mut refused).await, 4003);
    let mut theirs = server.connect(&ana.sid, Some(&db.id)).await;
    assert_eq!(ws::closed(&mut theirs).await, 4003);
    let sent = say(&app, &mut db, &cid, &group, "to the leaf").await;
    assert_eq!(sent.status, 201, "{}", sent.body);
    let frame = ws::expect(&mut sa, "msg").await;
    assert_eq!(frame["envelope"]["seq"], sent.body["seq"]);
    ws::silent(&mut ghost_socket, Duration::from_millis(700)).await;
    server.stop().await;
    env.finish().await;
}

/// The routes chat mounts, as a method and the path under `/api/v1`; `authz.rs` checks them
/// against DESIGN 4.4.3 (`chat_routes_match_the_design_table`).
const CHAT_ROUTES: &[(&str, &str)] = &[
    ("POST", "/conversations"),
    ("GET", "/conversations"),
    ("GET", "/conversations/{conversation_id}"),
    ("POST", "/conversations/{conversation_id}/reopen"),
    ("POST", "/conversations/{conversation_id}/members"),
    (
        "POST",
        "/conversations/{conversation_id}/members/{user_id}/remove",
    ),
    ("POST", "/conversations/{conversation_id}/accept"),
    ("POST", "/conversations/{conversation_id}/decline"),
    ("POST", "/conversations/{conversation_id}/leave"),
    ("POST", "/conversations/{conversation_id}/messages"),
    ("GET", "/conversations/{conversation_id}/messages"),
    ("POST", "/conversations/{conversation_id}/ack"),
    ("GET", "/devices/{device_id}/welcomes"),
    ("DELETE", "/devices/{device_id}/welcomes/{welcome_id}"),
    ("GET", "/devices/{device_id}/pending-adds"),
    (
        "POST",
        "/conversations/{conversation_id}/pending-adds/{device_id}/claim",
    ),
    ("POST", "/conversations/{conversation_id}/rejoin"),
    ("POST", "/attachments"),
];

fn concrete(path: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for c in path.chars() {
        match c {
            '{' => {
                skipping = true;
                out.push('1');
            }
            '}' => skipping = false,
            c if !skipping => out.push(c),
            _ => {}
        }
    }
    format!("/api/v1{out}")
}

/// `chat.enabled = false` mounts no chat route: each answers as an unknown path, byte for byte,
/// signed in or not; `/meta` says so; the socket carries no device; and no chat job is queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_disabled_hides_routes() {
    let Some(env) = Env::with("chat-off", |cfg| cfg.chat.enabled = false).await else {
        return;
    };
    let app = env.app().clone();
    let ana = person(&app, "ana").await;
    let d = device(&app, &ana, "a").await;
    for (method, template) in CHAT_ROUTES {
        let path = concrete(template);
        for sid in [Some(ana.sid.as_str()), None] {
            let body = (*method == "POST").then(|| json!({}));
            let unknown = call(&app, method, "/api/v1/no-such-route", sid, body.clone()).await;
            let hidden = call(&app, method, &path, sid, body).await;
            assert_eq!(unknown.status, 404, "{}", unknown.body);
            assert_eq!(
                (hidden.status, &hidden.raw),
                (unknown.status, &unknown.raw),
                "{method} {template} (signed in: {}) differs from an unknown path",
                sid.is_some()
            );
        }
    }
    let meta = call(&app, "GET", "/api/v1/meta", None, None).await;
    assert_eq!(meta.body["chat_enabled"], false);
    // A device named on the socket is refused, as before chat existed.
    let server = ws::serve(&env).await;
    let mut socket = server.connect(&d.sid, Some(&d.id)).await;
    assert_eq!(ws::closed(&mut socket).await, 4003);
    let mut plain = server.connect(&ana.sid, None).await;
    ws::ready(&mut plain).await;
    // The periodic jobs enqueue at once; give them their time.
    tokio::time::sleep(Duration::from_secs(3)).await;
    // The collection of stored ciphertext runs whatever the switch says; nothing else of chat does.
    assert_eq!(
        env.scalar("SELECT count(*) FROM jobs WHERE kind LIKE 'chat.%' AND kind <> 'chat.gc'")
            .await,
        0,
        "a chat job other than the collector was queued"
    );
    assert!(
        env.scalar("SELECT count(*) FROM jobs WHERE kind = 'devices.gc'")
            .await
            >= 1
    );
    server.stop().await;
    env.finish().await;
}

/// `POST /conversations/{id}/messages` takes `chat.message_body_limit_bytes` (2 MiB) and no
/// more, answered 413 by the body layer before any handler; every other route keeps
/// `http.max_json_body_bytes`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn body_limit() {
    let Some(env) = Env::new("chat-limit").await else {
        return;
    };
    let app = env.app().clone();
    let ana = person(&app, "ana").await;
    let limit = env.built.state.cfg.chat.message_body_limit_bytes;
    let small = env.built.state.cfg.http.max_json_body_bytes;
    assert_eq!(limit, 2 * 1024 * 1024);
    let send = |path: &'static str, size: usize| {
        let app = app.clone();
        let sid = ana.sid.clone();
        async move {
            call_from(
                &app,
                LOOPBACK,
                "POST",
                path,
                Some(&sid),
                &[("content-type", "application/json")],
                axum::body::Body::from(vec![b'x'; size]),
            )
            .await
        }
    };
    let messages = "/api/v1/conversations/1/messages";
    let over = send(messages, limit + 1).await;
    assert_eq!(over.status, 413, "{}", over.body);
    assert_eq!(
        over.body["error"]["code"], "payload_too_large",
        "{}",
        over.body
    );
    let at = send(messages, limit).await;
    assert_ne!(at.status, 413, "the limit itself is refused: {}", at.body);
    // Not JSON: it got past the length check and failed to parse, which is the handler's layer.
    assert!(
        at.status == 400 || at.status == 415 || at.status == 422,
        "{}",
        at.body
    );
    let other = send("/api/v1/conversations", small + 1).await;
    assert_eq!(other.status, 413, "{}", other.body);
    let other_at = send("/api/v1/conversations", small).await;
    assert_ne!(other_at.status, 413, "{}", other_at.body);
    let attach = send("/api/v1/attachments", small + 1).await;
    assert_eq!(attach.status, 413, "{}", attach.body);

    // A well formed body past the small limit reaches the handler of the messages route: an
    // unknown field is the handler's own 4xx, not the 413 of a body limit.
    let padding = "A".repeat(small * 2);
    let big = call(
        &app,
        "POST",
        "/api/v1/conversations/1/messages",
        Some(&ana.sid),
        Some(json!({"device_id": "1", "padding": padding})),
    )
    .await;
    assert!(
        big.status == 400 || big.status == 422,
        "{}: {}",
        big.status,
        big.body
    );
    env.finish().await;
}

/// The purge takes chat before the devices: the pending removals of the purged user's leaves
/// survive, so the other members can still remove them from the tree.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_purge_before_devices() {
    let Some(env) = Env::new("chat-purge").await else {
        return;
    };
    let app = env.app().clone();
    let ana = person(&app, "ana").await;
    let bea = person(&app, "bea").await;
    befriend(&app, &ana, &bea).await;
    let mut da = device(&app, &ana, "a").await;
    let mut db = device(&app, &bea, "b").await;
    let (cid, _) = create(&app, &mut da, &ana, &[(&bea, &db)], true).await;
    let rows = welcomes(&app, &db).await;
    join(&app, &mut db, &rows[0], &[&ana, &bea]).await;
    let leaf = format!(
        "SELECT count(*) FROM conversation_devices WHERE conversation_id = {cid} AND device_id = {}",
        da.id
    );
    assert_eq!(env.scalar(&leaf).await, 1);
    let id = ana.id.parse::<i64>().unwrap();
    env.built
        .state
        .purge_chat_then_devices(sn_core::Id::from_i64(id))
        .await
        .unwrap();
    assert_eq!(
        env.scalar(&format!(
            "SELECT count(*) FROM devices WHERE user_id = {id}"
        ))
        .await,
        0
    );
    let removals = env
        .scalar(&format!(
            "SELECT count(*) FROM pending_removals WHERE conversation_id = {cid} AND device_id = {}",
            da.id
        ))
        .await;
    assert_eq!(
        removals, 1,
        "the purged user's leaf is named by no pending removal"
    );
    env.finish().await;
}

/// The frames of chat on a real socket: Welcome, message, pending removal, and the conversation
/// frame of a group reopen; and a socket naming another user's device gets nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ws_chat_frames() {
    let Some(env) = Env::new("chat-ws").await else {
        return;
    };
    let app = env.app().clone();
    let server = ws::serve(&env).await;
    let ana = person(&app, "ana").await;
    let bea = person(&app, "bea").await;
    let cat = person(&app, "cat").await;
    for (x, y) in [(&ana, &bea), (&ana, &cat), (&bea, &cat)] {
        befriend(&app, x, y).await;
    }
    let mut da = device(&app, &ana, "a").await;
    let mut db = device(&app, &bea, "b").await;
    let mut dc = device(&app, &cat, "c").await;
    let mut sa = server.connect(&da.sid, Some(&da.id)).await;
    let mut sb = server.connect(&db.sid, Some(&db.id)).await;
    let mut sc = server.connect(&dc.sid, Some(&dc.id)).await;
    for s in [&mut sa, &mut sb, &mut sc] {
        ws::ready(s).await;
    }
    // A three person group: the Welcome of the creating commit arrives as a frame.
    let (cid, group) = create(&app, &mut da, &ana, &[(&bea, &db), (&cat, &dc)], false).await;
    let everyone = [&ana, &bea, &cat];
    let welcome_b = ws::expect(&mut sb, "welcome").await;
    let welcome_c = ws::expect(&mut sc, "welcome").await;
    eprintln!("SHAPE welcome frame: {}", short(&welcome_b));
    assert_eq!(welcome_b["welcome"]["conversation_id"], cid);
    assert_eq!(welcome_c["welcome"]["conversation_id"], cid);
    let row_b = welcomes(&app, &db).await;
    join(&app, &mut db, &row_b[0], &everyone).await;
    let row_c = welcomes(&app, &dc).await;
    join(&app, &mut dc, &row_c[0], &everyone).await;

    // A message from Bea reaches Ana's and Cat's devices as frames, and they read it.
    let said = "frame-plaintext-77c1";
    let sent = say(&app, &mut db, &cid, &group, said).await;
    assert_eq!(sent.status, 201, "{}", sent.body);
    for (socket, dev) in [(&mut sa, &mut da), (&mut sc, &mut dc)] {
        let frame = ws::expect(socket, "msg").await;
        assert_eq!(frame["envelope"]["seq"], sent.body["seq"]);
        assert_eq!(frame["envelope"]["conversation_id"], cid);
        let text = read(&app, dev, &frame["envelope"], &everyone).await;
        assert_eq!(text.as_deref(), Some(said));
    }

    // A socket naming another user's device is closed and delivers nothing.
    let mut stolen = server.connect(&cat.sid, Some(&da.id)).await;
    assert_eq!(ws::closed(&mut stolen).await, 4003);

    // Cat's device is revoked: the others are told to remove it, and until a member does, an
    // application message is refused with the list of devices.
    let revoked = call(
        &app,
        "DELETE",
        &format!("/api/v1/me/devices/{}", dc.id),
        Some(&dc.sid),
        None,
    )
    .await;
    assert_eq!(revoked.status, 204, "{}", revoked.body);
    for socket in [&mut sa, &mut sb] {
        let frame = ws::expect(socket, "pending_removal").await;
        eprintln!("SHAPE pending_removal frame: {}", short(&frame));
        assert_eq!(frame["conversation_id"], cid);
        assert_eq!(frame["device_ids"], json!([dc.id]));
    }
    let refused = say(&app, &mut db, &cid, &group, "too early").await;
    eprintln!("SHAPE removal_pending 409 body: {}", refused.body);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.raw.windows(15).any(|w| w == b"removal_pending"),
        "{}",
        refused.body
    );

    // The admin reopens the group with a new MLS group: members get the conversation frame.
    let fresh = da.client.create_group().unwrap();
    let reopened = call(
        &app,
        "POST",
        &format!("/api/v1/conversations/{cid}/reopen"),
        Some(&da.sid),
        Some(json!({"device_id": da.id, "group_id": fresh})),
    )
    .await;
    assert_eq!(reopened.status, 200, "{}", reopened.body);
    let frame = ws::expect(&mut sb, "conversation").await;
    eprintln!("SHAPE conversation frame after reopen: {}", short(&frame));
    assert_eq!(frame["conversation"]["id"], cid);
    assert_eq!(frame["conversation"]["group_id"], fresh);
    assert_eq!(frame["conversation"]["epoch"], 0);

    // The periodic jobs of chat were queued.
    for kind in ["chat.gc", "chat.reconcile"] {
        let queued = env
            .scalar(&format!("SELECT count(*) FROM jobs WHERE kind = '{kind}'"))
            .await;
        assert!(queued >= 1, "{kind} was never queued");
    }
    server.stop().await;
    env.finish().await;
}

fn short(v: &Value) -> String {
    let text = v.to_string();
    let mut cut = text.len().min(600);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_owned()
}
