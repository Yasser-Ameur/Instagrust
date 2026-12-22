#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

//! Helpers of the messaging tests: MLS framing built by hand, messages sent through
//! the real routes, and the scenes the tests start from.

use std::sync::atomic::{AtomicU64, Ordering};

use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::*;

/// The variable length integer of RFC 9420 section 2.1.2, in its minimal form.
pub fn varint(n: usize) -> Vec<u8> {
    if n < 64 {
        vec![u8::try_from(n).unwrap()]
    } else if n < 16_384 {
        let v = u16::try_from(n).unwrap() | 0x4000;
        v.to_be_bytes().to_vec()
    } else {
        let v = u32::try_from(n).unwrap() | 0x8000_0000;
        v.to_be_bytes().to_vec()
    }
}

/// An MLS `PrivateMessage` framed as the server reads it: version, wire format 2, group id,
/// epoch, content type, then a ciphertext of `ciphertext` bytes standing for the rest. Only the
/// framing is real.
pub fn private_message(group: &[u8], epoch: u64, content: u8, ciphertext: usize) -> Vec<u8> {
    let mut out = vec![0, 1, 0, 2];
    out.extend(varint(group.len()));
    out.extend_from_slice(group);
    out.extend_from_slice(&epoch.to_be_bytes());
    out.push(content);
    out.extend(varint(0)); // authenticated data
    out.extend(varint(24)); // encrypted sender data
    out.extend_from_slice(&[7u8; 24]);
    out.extend(varint(ciphertext));
    out.extend(std::iter::repeat_n(9u8, ciphertext));
    out
}

/// The same message with a total length of exactly `total` bytes.
pub fn private_message_of(group: &[u8], epoch: u64, content: u8, total: usize) -> Vec<u8> {
    let fixed = private_message(group, epoch, content, 0).len() - 1;
    for width in [1usize, 2, 4] {
        let ciphertext = total - fixed - width;
        if varint(ciphertext).len() == width {
            return private_message(group, epoch, content, ciphertext);
        }
    }
    panic!("no message of {total} bytes");
}

/// A Welcome as an `MLSMessage`: version 1, wire format 3, then filler.
pub fn welcome_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0, 1, 0, 3];
    out.extend(std::iter::repeat_n(5u8, len.saturating_sub(4)));
    out
}

pub fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

static MSG_IDS: AtomicU64 = AtomicU64::new(1);

/// A client message id: 32 hex characters, new on every call.
pub fn fresh_id() -> String {
    format!(
        "{:032x}",
        MSG_IDS.fetch_add(1, Ordering::Relaxed) + 0xAB00_0000
    )
}

pub async fn group_of(app: &App, cid: i64) -> Vec<u8> {
    sqlx::query_scalar("SELECT group_id FROM conversations WHERE id = $1")
        .bind(cid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

pub async fn epoch_of(app: &App, cid: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT epoch FROM conversations WHERE id = {cid}"),
    )
    .await
}

pub async fn next_seq_of(app: &App, cid: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT next_seq FROM conversations WHERE id = {cid}"),
    )
    .await
}

pub fn msg_path(cid: i64) -> String {
    format!("/conversations/{cid}/messages")
}

/// The body of a send.
pub fn send_body(
    device: i64,
    client_msg_id: &str,
    mls: &[u8],
    declared: Option<(&[i64], &[i64])>,
    welcome: Option<&[u8]>,
) -> Value {
    json!({
        "device_id": device.to_string(),
        "client_msg_id": client_msg_id,
        "mls_message": b64(mls),
        "declared": declared.map(|(a, r)| json!({ "adds": dev_ids(a), "removes": dev_ids(r) })),
        "welcome": welcome.map(b64),
    })
}

/// One send of raw MLS bytes with a fresh client message id.
pub async fn send_bytes(
    app: &App,
    who: &User,
    cid: i64,
    device: i64,
    mls: &[u8],
    declared: Option<(&[i64], &[i64])>,
    welcome: Option<&[u8]>,
) -> Resp {
    let who = session_for(app, who, device);
    call(
        app,
        "POST",
        &msg_path(cid),
        Some(send_body(device, &fresh_id(), mls, declared, welcome)),
        &who,
    )
    .await
}

/// An application message at `epoch`.
pub async fn send_at(app: &App, who: &User, cid: i64, device: i64, epoch: i64) -> Resp {
    let group = group_of(app, cid).await;
    let mls = private_message(&group, u64::try_from(epoch).unwrap(), 1, 120);
    send_bytes(app, who, cid, device, &mls, None, None).await
}

/// An application message at the conversation's current epoch.
pub async fn send_app(app: &App, who: &User, cid: i64, device: i64) -> Resp {
    let epoch = epoch_of(app, cid).await;
    send_at(app, who, cid, device, epoch).await
}

/// A commit at the current epoch declaring `adds` and `removes`; a Welcome goes with it when it
/// adds.
pub async fn commit(
    app: &App,
    who: &User,
    cid: i64,
    device: i64,
    adds: &[i64],
    removes: &[i64],
) -> Resp {
    let group = group_of(app, cid).await;
    let epoch = u64::try_from(epoch_of(app, cid).await).unwrap();
    let mls = private_message(&group, epoch, 3, 300);
    let welcome = (!adds.is_empty()).then(|| welcome_bytes(200));
    send_bytes(
        app,
        who,
        cid,
        device,
        &mls,
        Some((adds, removes)),
        welcome.as_deref(),
    )
    .await
}

pub async fn fetch_after(app: &App, who: &User, cid: i64, device: i64, after: i64) -> Resp {
    let who = session_for(app, who, device);
    call(
        app,
        "GET",
        &format!("/conversations/{cid}/messages?device_id={device}&after_seq={after}"),
        None,
        &who,
    )
    .await
}

pub async fn ack_to(app: &App, who: &User, cid: i64, device: i64, seq: i64) -> Resp {
    let who = session_for(app, who, device);
    post(
        app,
        &who,
        &format!("/conversations/{cid}/ack"),
        json!({ "device_id": device.to_string(), "seq": seq }),
    )
    .await
}

pub async fn welcomes_of(app: &App, who: &User, device: i64) -> Resp {
    let who = session_for(app, who, device);
    call(
        app,
        "GET",
        &format!("/devices/{device}/welcomes"),
        None,
        &who,
    )
    .await
}

pub async fn pending_adds_of(app: &App, who: &User, device: i64) -> Resp {
    let who = session_for(app, who, device);
    call(
        app,
        "GET",
        &format!("/devices/{device}/pending-adds"),
        None,
        &who,
    )
    .await
}

pub async fn claim_add(app: &App, who: &User, cid: i64, claimer: i64, target: i64) -> Resp {
    let who = session_for(app, who, claimer);
    post(
        app,
        &who,
        &format!("/conversations/{cid}/pending-adds/{target}/claim"),
        json!({ "claimer_device_id": claimer.to_string() }),
    )
    .await
}

pub async fn rejoin(app: &App, who: &User, cid: i64, device: i64) -> Resp {
    let who = session_for(app, who, device);
    post(
        app,
        &who,
        &format!("/conversations/{cid}/rejoin"),
        json!({ "device_id": device.to_string() }),
    )
    .await
}

/// `count` one-time packages for `device` uploaded through the route, made by an sn-mls client
/// holding the device's own key pair.
pub async fn stock_packages(app: &App, user: &User, device: i64, count: u32) {
    let pair = app
        .device_pairs
        .lock()
        .unwrap()
        .get(&device)
        .cloned()
        .unwrap();
    let mut client =
        sn_mls::MlsClient::create(&pair, &user.id.to_string(), &device.to_string()).unwrap();
    let mut left = count;
    while left > 0 {
        let n = left.min(100);
        let list: Vec<String> = serde_json::from_str(&client.new_key_packages(n).unwrap()).unwrap();
        let session = session_for(app, user, device);
        let r = post(
            app,
            &session,
            &format!("/devices/{device}/key-packages"),
            json!({ "key_packages": list }),
        )
        .await;
        assert_eq!(r.status, 204, "{}", r.body);
        left -= n;
    }
}

/// Two users who follow each other, a device each, and a direct conversation created by the
/// first user's device whose commit added the second user's device: (a, a0, b, b0, conversation).
/// The group is at epoch 1 and the next seq is 2.
pub async fn direct_pair(app: &App) -> (User, i64, User, i64, i64) {
    let (a, ad) = user_with(app, &format!("a{}", &fresh_id()[24..]), 1).await;
    let (b, bd) = user_with(app, &format!("b{}", &fresh_id()[24..]), 1).await;
    mutual(app, &a, &b).await;
    let cid = created(app, &a, ad[0], &[&b], true).await;
    let r = commit(app, &a, cid, ad[0], &[bd[0]], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    (a, ad[0], b, bd[0], cid)
}

/// A group of `owner` and `others`, each with the devices given, every device added by one commit
/// of the owner's first device: the users and their devices, and the conversation. The group is
/// at epoch 1 and the next seq is 2.
pub async fn group_of_users(app: &App, devices_each: &[usize]) -> (Vec<User>, Vec<Vec<i64>>, i64) {
    let mut users = Vec::new();
    let mut devices = Vec::new();
    for (i, n) in devices_each.iter().enumerate() {
        let (u, d) = user_with(app, &format!("g{i}x{}", &fresh_id()[24..]), *n).await;
        users.push(u);
        devices.push(d);
    }
    for i in 0..users.len() {
        for j in (i + 1)..users.len() {
            mutual(app, &users[i], &users[j]).await;
        }
    }
    let others: Vec<&User> = users.iter().skip(1).collect();
    let cid = created(app, &users[0], devices[0][0], &others, false).await;
    let adds: Vec<i64> = devices
        .iter()
        .enumerate()
        .flat_map(|(i, d)| d.iter().skip(usize::from(i == 0)).copied())
        .collect();
    let r = commit(app, &users[0], cid, devices[0][0], &adds, &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    (users, devices, cid)
}

/// The deliverable envelopes the device sees after `after`, by seq.
pub async fn seqs_for(app: &App, who: &User, cid: i64, device: i64, after: i64) -> Vec<i64> {
    let r = fetch_after(app, who, cid, device, after).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_i64().unwrap())
        .collect()
}

/// (device, stale, added_at_seq, acked_seq) of the conversation's leaves.
pub async fn leaves(app: &App, cid: i64) -> Vec<(i64, bool, i64, i64)> {
    sqlx::query_as(
        "SELECT device_id, stale, added_at_seq, acked_seq FROM conversation_devices \
         WHERE conversation_id = $1 ORDER BY device_id",
    )
    .bind(cid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

/// A chat attachment ciphertext uploaded and completed through the media routes: its blob name
/// (`<64 hex>.bin`), not yet registered with chat.
pub async fn upload_ciphertext(app: &App, who: &User, bytes: &[u8]) -> String {
    let r = post(
        app,
        who,
        "/uploads",
        json!({
            "purpose": "chat_attachment",
            "byte_size": bytes.len(),
            "content_type": "application/octet-stream",
        }),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let upload = r.body["upload_id"].as_str().unwrap().to_owned();
    let mut req = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/api/v1/uploads/{upload}"))
        .header("cookie", format!("sid={}", who.sid))
        .header("upload-offset", "0")
        .header("content-type", "application/offset+octet-stream")
        .body(axum::body::Body::from(bytes.to_vec()))
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [10, 0, 0, 1],
            40_000,
        ))));
    let r = send(&app.router, req).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let r = post(app, who, &format!("/uploads/{upload}/complete"), json!({})).await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.body["blob"].as_str().unwrap().to_owned()
}
