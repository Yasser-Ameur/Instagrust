#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The tests of THREAT-MODEL section 9 for devices and identity, with the
//! native sn-mls as the client: it makes every identity, certificate and rotation the server
//! checks.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use serde_json::{Value, json};
use sn_core::Id;
use sn_devices::DeviceChange;

fn tampered(bytes: &[u8], at: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[at] ^= 0x01;
    out
}

/// Wrong signer, user, device, key or time, a tampered byte in each field, a replay, a revoked
/// signer and a wrong seq: each is refused and changes nothing.
#[tokio::test]
async fn certificate_verified() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (_, public) = device_key();
    let r = register(&app, &ana, "laptop", &public).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "pending");
    let device: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let (bob_device, _) = active_device(&app, &bob, "phone").await;
    let (_, other_public) = device_key();
    let now = now_ms();
    let (issued, expires) = (now - 1_000, now + 14 * DAY_MS - 1_000);
    let good = sign(&ana.seed, ana.id, device, &public, issued, expires);

    let before = snapshot(&app, &ana).await;
    // (what, certificate, issued, expires, seq, status)
    let mut cases: Vec<(String, Vec<u8>, i64, i64, i64, u16)> = vec![
        (
            "signed by another user's identity".into(),
            sign(&bob.seed, ana.id, device, &public, issued, expires),
            issued,
            expires,
            1,
            422,
        ),
        (
            "signed for another user".into(),
            sign(&ana.seed, bob.id, device, &public, issued, expires),
            issued,
            expires,
            1,
            422,
        ),
        (
            "signed for another device".into(),
            sign(&ana.seed, ana.id, bob_device, &public, issued, expires),
            issued,
            expires,
            1,
            422,
        ),
        (
            "signed over another signature key".into(),
            sign(&ana.seed, ana.id, device, &other_public, issued, expires),
            issued,
            expires,
            1,
            422,
        ),
        (
            "issued_at_ms changed after signing".into(),
            good.clone(),
            issued - 1,
            expires,
            1,
            422,
        ),
        (
            "expires_at_ms changed after signing".into(),
            good.clone(),
            issued,
            expires - 1,
            1,
            422,
        ),
        (
            "expired".into(),
            sign(
                &ana.seed,
                ana.id,
                device,
                &public,
                now - 3 * DAY_MS,
                now - DAY_MS,
            ),
            now - 3 * DAY_MS,
            now - DAY_MS,
            1,
            422,
        ),
        (
            "issued an hour from now".into(),
            sign(
                &ana.seed,
                ana.id,
                device,
                &public,
                now + 3_600_000,
                now + 2 * DAY_MS,
            ),
            now + 3_600_000,
            now + 2 * DAY_MS,
            1,
            422,
        ),
        (
            "valid for 14 days and 1 ms".into(),
            sign(
                &ana.seed,
                ana.id,
                device,
                &public,
                issued,
                issued + 14 * DAY_MS,
            )
            .into_iter()
            .collect(),
            issued,
            issued + 14 * DAY_MS + 1,
            1,
            422,
        ),
        (
            "expiry before issue".into(),
            good.clone(),
            expires,
            issued,
            1,
            422,
        ),
        (
            "an identity seq that is not current".into(),
            good.clone(),
            issued,
            expires,
            2,
            409,
        ),
        (
            "an identity seq of 0".into(),
            good.clone(),
            issued,
            expires,
            0,
            409,
        ),
    ];
    for at in [0, 1, 31, 32, 33, 62, 63] {
        cases.push((
            format!("certificate byte {at} flipped"),
            tampered(&good, at),
            issued,
            expires,
            1,
            422,
        ));
    }
    for (what, cert, i, e, seq, status) in &cases {
        let r = put_certificate(&app, &ana, device, *seq, *i, *e, cert).await;
        assert_eq!(r.status, *status, "{what}: {}", r.body);
        assert_eq!(
            snapshot(&app, &ana).await,
            before,
            "{what} changed something"
        );
    }
    // Malformed certificates are refused before any check.
    for bad in [&good[..63], &[good.as_slice(), &[0]].concat()[..]] {
        let r = put_certificate(&app, &ana, device, 1, issued, expires, bad).await;
        assert_eq!(r.status, 422, "{}", r.body);
    }
    // Another user's device looks missing, as does an unknown one.
    let r = put_certificate(&app, &ana, bob_device, 1, issued, expires, &good).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = put_certificate(&app, &ana, 77, 1, issued, expires, &good).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);

    // The genuine certificate passes, and sn-mls accepts what the server then serves.
    let r = put_certificate(&app, &ana, device, 1, issued, expires, &good).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["state"], "active");
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.status, 200, "{}", dir.body);
    let listed = &dir.body["devices"][0];
    assert!(sn_mls::verify_device_certificate(
        &ana.key,
        &ana.id.to_string(),
        listed["id"].as_str().unwrap(),
        &STANDARD
            .decode(listed["signature_key"].as_str().unwrap())
            .unwrap(),
        listed["issued_at_ms"].as_i64().unwrap(),
        listed["expires_at_ms"].as_i64().unwrap(),
        &STANDARD
            .decode(listed["certificate"].as_str().unwrap())
            .unwrap(),
        now_ms(),
    ));

    // A replay: the same certificate again, or an older one after a renewal, is refused.
    let after = snapshot(&app, &ana).await;
    let r = put_certificate(&app, &ana, device, 1, issued, expires, &good).await;
    assert_eq!(r.status, 409, "replayed: {}", r.body);
    let renewed = sign(
        &ana.seed,
        ana.id,
        device,
        &public,
        issued + 500,
        expires + 500,
    );
    let r = put_certificate(&app, &ana, device, 1, issued + 500, expires + 500, &renewed).await;
    assert_eq!(r.status, 200, "renewal: {}", r.body);
    let renewed_state = snapshot(&app, &ana).await;
    assert_ne!(renewed_state, after);
    let r = put_certificate(&app, &ana, device, 1, issued, expires, &good).await;
    assert_eq!(r.status, 409, "older replayed: {}", r.body);
    assert_eq!(snapshot(&app, &ana).await, renewed_state);
}

/// A revoked signer: after a rotation, a certificate under the old key is refused whatever seq
/// it names, and a revoked device cannot be certified again.
#[tokio::test]
async fn revoked_signer_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (_, p_pub) = device_key();
    let pending: i64 = register(&app, &ana, "new", &p_pub).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]);
    let r = rotate_from(&app, &ana, a, rot.body).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let before = snapshot(&app, &ana).await;
    let now = now_ms();
    let old = sign(&ana.seed, ana.id, pending, &p_pub, now, now + DAY_MS);
    for seq in [1, 2] {
        let r = put_certificate(&app, &ana, pending, seq, now, now + DAY_MS, &old).await;
        assert_eq!(
            r.status,
            if seq == 1 { 409 } else { 422 },
            "seq {seq}: {}",
            r.body
        );
    }
    assert_eq!(snapshot(&app, &ana).await, before);
    // Under the new key it passes.
    let new = sign(&rot.new_seed, ana.id, pending, &p_pub, now, now + DAY_MS);
    let r = put_certificate(&app, &ana, pending, 2, now, now + DAY_MS, &new).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // A revoked device is never certified again, even with a valid certificate.
    assert_eq!(revoke(&app, &ana, pending).await.status, 204);
    let again = sign(
        &rot.new_seed,
        ana.id,
        pending,
        &p_pub,
        now + 1,
        now + DAY_MS,
    );
    step_up(&app, &ana).await;
    let r = put_certificate_as(&app, &ana, pending, 2, now + 1, now + DAY_MS, &again).await;
    assert_eq!(r.status, 404, "{}", r.body);
}

/// A thief holds the session of device A and the old seed. The owner
/// revokes A from device B; A's session ends at once. A fresh step up on it and a rotation that
/// names only B, the active device, are refused, and nothing is written. Even with the session
/// brought back to life behind the server's back, its bound device is revoked, so it still
/// cannot rotate.
#[tokio::test]
async fn rotation_refused_from_revoked_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "stolen laptop").await;
    let (b, b_pub) = active_device(&app, &ana, "phone").await;
    let thief = session_for(&app, &ana, a);
    let owner = session_for(&app, &ana, b);
    step_up(&app, &owner).await;
    let r = call(&app, "DELETE", &format!("/me/devices/{a}"), None, &owner).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let before = snapshot(&app, &ana).await;

    step_up(&app, &thief).await;
    let rot = rotation(&ana, &ana.seed, 2, b, &[(b, b_pub.clone())]);
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(rot.body.clone()),
        &thief,
    )
    .await;
    assert_eq!(
        r.status, 401,
        "the revoked device's session must be ended: {}",
        r.body
    );
    assert_eq!(snapshot(&app, &ana).await, before);

    exec(
        &app,
        &format!(
            "UPDATE sessions SET ended_at = NULL, stepped_up_at = now() WHERE id = {}",
            thief.session_id
        ),
    )
    .await;
    let r = call(&app, "POST", "/me/identity/rotate", Some(rot.body), &thief).await;
    assert_eq!(
        r.status, 404,
        "a session of a revoked device cannot rotate: {}",
        r.body
    );
    assert_eq!(snapshot(&app, &ana).await, before);
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM identities WHERE user_id = {} AND rotation_due",
                ana.id
            )
        )
        .await,
        1
    );
}

/// A session rotates only as its own bound device: a session of A cannot rotate by naming B
/// (the body names no device, and leaving A out of the certificates is refused), a body that
/// tries to name a device is malformed, and a session bound to no device cannot rotate.
#[tokio::test]
async fn rotation_only_from_the_bound_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (b, b_pub) = active_device(&app, &ana, "b").await;
    let session_a = session_for(&app, &ana, a);
    step_up(&app, &session_a).await;
    step_up(&app, &ana).await;
    let before = snapshot(&app, &ana).await;
    let only_b = rotation(&ana, &ana.seed, 2, b, &[(b, b_pub.clone())]);
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(only_b.body.clone()),
        &session_a,
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    let mut naming_b = rotation(
        &ana,
        &ana.seed,
        2,
        b,
        &[(a, a_pub.clone()), (b, b_pub.clone())],
    )
    .body;
    naming_b["device_id"] = json!(b.to_string());
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(naming_b),
        &session_a,
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    let both = rotation(
        &ana,
        &ana.seed,
        2,
        a,
        &[(a, a_pub.clone()), (b, b_pub.clone())],
    );
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(both.body.clone()),
        &ana,
    )
    .await;
    assert_eq!(r.status, 404, "a session bound to no device: {}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(both.body),
        &session_a,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

/// One device per session; revoking a device ends every session bound to it, whoever revokes
/// it; a reset ends the sessions of every device but keeps the resetting session, unbound.
#[tokio::test]
async fn sessions_follow_their_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let (a, _) = active_device(&app, &ana, "a").await;
    let (b, _) = active_device(&app, &ana, "b").await;
    let (c, _) = active_device(&app, &ana, "c").await;
    let (d, _) = active_device(&app, &ana, "d").await;
    let session_a = session_for(&app, &ana, a);
    let r = register_as(&app, &session_a, "second", &device_key().1).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["device_id"], json!(a.to_string()));
    // Revoked from its own session: that session ends with it.
    assert_eq!(revoke(&app, &ana, a).await.status, 204);
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &session_a)
            .await
            .status,
        401
    );
    // Revoked from another session: the device's session ends too.
    let session_b = session_for(&app, &ana, b);
    step_up(&app, &ana).await;
    assert_eq!(
        call(&app, "DELETE", &format!("/me/devices/{b}"), None, &ana)
            .await
            .status,
        204
    );
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &session_b)
            .await
            .status,
        401
    );
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &ana).await.status,
        200
    );
    // A reset from the session of device c: d's session ends, c's session stays, unbound, and
    // registers the next device.
    let session_c = session_for(&app, &ana, c);
    let session_d = session_for(&app, &ana, d);
    exec(&app, &format!("UPDATE sessions SET created_at = now() - interval '25 hours', stepped_up_at = now() WHERE id = {}", session_c.session_id)).await;
    let (_, upload) = new_identity_upload();
    let body = reset_body(&app, &ana, upload, None).await;
    let r = call(&app, "POST", "/me/identity/reset", Some(body), &session_c).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &session_d)
            .await
            .status,
        401
    );
    assert_eq!(
        register_as(&app, &session_c, "after reset", &device_key().1)
            .await
            .status,
        201
    );
}

/// A session revokes its own device without a step up; any other device of the user needs one,
/// so a thief holding only a cookie cannot revoke the user's devices and force a reset.
#[tokio::test]
async fn revoking_another_device_needs_a_step_up() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "a").await;
    let (b, _) = active_device(&app, &ana, "b").await;
    let session_a = session_for(&app, &ana, a);
    let before = snapshot(&app, &ana).await;
    for who in [&session_a, &ana] {
        let r = call(&app, "DELETE", &format!("/me/devices/{b}"), None, who).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_eq!(r.code(), "step_up_required");
    }
    assert_eq!(snapshot(&app, &ana).await, before);
    for bad in [json!({ "pass": "x" }), json!([1])] {
        let r = call(&app, "DELETE", &format!("/me/devices/{b}"), Some(bad), &ana).await;
        assert_eq!(r.status, 400, "{}", r.body);
    }
    step_up(&app, &ana).await;
    let r = call(&app, "DELETE", &format!("/me/devices/{b}"), None, &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let r = call(
        &app,
        "DELETE",
        &format!("/me/devices/{a}"),
        Some(json!({ "password": null })),
        &session_a,
    )
    .await;
    assert_eq!(r.status, 204, "its own device: {}", r.body);
}

/// Certifying a device needs the session bound to it, or a step up.
#[tokio::test]
async fn certify_needs_the_bound_session_or_a_step_up() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (_, public) = device_key();
    let id: i64 = register(&app, &ana, "new", &public).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let t = now_ms();
    let cert = sign(&ana.seed, ana.id, id, &public, t, t + DAY_MS);
    let before = snapshot(&app, &ana).await;
    let r = put_certificate_as(&app, &ana, id, 1, t, t + DAY_MS, &cert).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "step_up_required");
    assert_eq!(snapshot(&app, &ana).await, before);
    // A step up on a session that is not bound to the device is not enough for a new device: it
    // also needs the comparison of the two screens (link_sas.rs), whatever the cookie holds.
    step_up(&app, &ana).await;
    let r = put_certificate_as(&app, &ana, id, 1, t, t + DAY_MS, &cert).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "forbidden");
    assert_eq!(snapshot(&app, &ana).await, before);
    // The session bound to the device certifies it, as the device holding the seed does.
    let r = put_certificate(&app, &ana, id, 1, t, t + DAY_MS, &cert).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

/// A certificate issued a little ahead of the server's clock is accepted (5 minutes of skew) but
/// served, to the directory and to `owned_active`, only from its issue instant, as sn-mls
/// accepts it.
#[tokio::test]
async fn certificate_served_from_its_issue_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (_, public) = device_key();
    let id: i64 = register(&app, &ana, "laptop", &public).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let issued = now_ms() + 1_500;
    let cert = sign(&ana.seed, ana.id, id, &public, issued, issued + DAY_MS);
    let r = put_certificate(&app, &ana, id, 1, issued, issued + DAY_MS, &cert).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(
        dir.body["devices"],
        json!([]),
        "served before its issue instant"
    );
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(id))
            .await
            .is_err()
    );
    tokio::time::sleep(std::time::Duration::from_millis(
        u64::try_from(issued - now_ms()).unwrap_or(0) + 50,
    ))
    .await;
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(
        dir.body["devices"].as_array().unwrap().len(),
        1,
        "{}",
        dir.body
    );
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(id))
            .await
            .is_ok()
    );
}

/// The server part: a validity over 14 days answers 422; an expired certificate drops the
/// device from the directory and from `owned_active`.
#[tokio::test]
async fn certificate_expiry_enforced() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (_, public) = device_key();
    let id: i64 = register(&app, &ana, "laptop", &public).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let now = now_ms();
    // At the boundary: exactly 14 days passes, one millisecond more does not.
    let over = sign(&ana.seed, ana.id, id, &public, now, now + 14 * DAY_MS);
    let r = put_certificate(&app, &ana, id, 1, now, now + 14 * DAY_MS + 1, &over).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = put_certificate(&app, &ana, id, 1, now, now + 14 * DAY_MS, &over).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(id))
            .await
            .is_ok()
    );
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.body["devices"].as_array().unwrap().len(), 1);

    // Time passes: the stored certificate expires.
    let issued = now - 15 * DAY_MS;
    let expired = sign(&ana.seed, ana.id, id, &public, issued, now - DAY_MS);
    sqlx::query(
        "UPDATE devices SET certificate = $2, issued_at_ms = $3, expires_at_ms = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(&expired)
    .bind(issued)
    .bind(now - DAY_MS)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.status, 200);
    assert_eq!(dir.body["devices"], json!([]), "{}", dir.body);
    let err = app
        .devices
        .owned_active(ana.id(), Id::from_i64(id))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "not_found");
    // The device stays active for its owner and is renewed with a fresh certificate.
    let mine = call(&app, "GET", "/me/devices", None, &ana).await;
    assert_eq!(mine.body[0]["state"], "active");
    let t = now_ms();
    let renewed = sign(&ana.seed, ana.id, id, &public, t, t + DAY_MS);
    let r = put_certificate(&app, &ana, id, 1, t, t + DAY_MS, &renewed).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(id))
            .await
            .is_ok()
    );
}

/// The server part: a revoke sets `rotation_due` and certificate uploads answer 409 while it is
/// set; a rotation with a wrong signature, a tampered field or a wrong seq is refused and
/// changes nothing; a valid one clears it, keeps the certified devices, revokes the others, and
/// is what sn-mls accepts as a rotation.
#[tokio::test]
async fn revocation_rotates_identity() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (b, b_pub) = active_device(&app, &ana, "b").await;
    let (c, c_pub) = active_device(&app, &ana, "c").await;
    let (_, p_pub) = device_key();
    let pending: i64 = register(&app, &ana, "pending", &p_pub).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let r = revoke(&app, &ana, c).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.body["rotation_due"], true);
    let ids: Vec<&str> = dir.body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![a.to_string(), b.to_string()]);
    // While due, no certificate is accepted, a renewal included.
    let t = now_ms();
    let r = put_certificate(
        &app,
        &ana,
        pending,
        1,
        t,
        t + DAY_MS,
        &sign(&ana.seed, ana.id, pending, &p_pub, t, t + DAY_MS),
    )
    .await;
    assert_eq!(r.status, 409, "{}", r.body);
    let r = put_certificate(
        &app,
        &ana,
        a,
        1,
        t,
        t + DAY_MS,
        &sign(&ana.seed, ana.id, a, &a_pub, t, t + DAY_MS),
    )
    .await;
    assert_eq!(r.status, 409, "{}", r.body);

    let caller = session_for(&app, &ana, a);
    step_up(&app, &caller).await;
    let before = snapshot(&app, &ana).await;
    let keep = [(a, a_pub.clone())];
    let rotate = |body: Value| call(&app, "POST", "/me/identity/rotate", Some(body), &caller);

    // Signed by another user's seed, or by a fresh key, or for another user.
    let (stranger_seed, _) = identity();
    let mut wrong = rotation(&ana, &stranger_seed, 2, a, &keep).body;
    let r = rotate(wrong.clone()).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let other = rotation(&bob, &ana.seed, 2, a, &keep);
    wrong = rotation(&ana, &ana.seed, 2, a, &keep).body;
    wrong["rotation_signature"] = other.body["rotation_signature"].clone();
    assert_eq!(rotate(wrong).await.status, 422);
    // Each byte of the signature, and the new key changed after signing.
    let good = rotation(&ana, &ana.seed, 2, a, &keep);
    let sig = STANDARD
        .decode(good.body["rotation_signature"].as_str().unwrap())
        .unwrap();
    for at in [0, 31, 32, 63] {
        let mut body = good.body.clone();
        body["rotation_signature"] = json!(STANDARD.encode(tampered(&sig, at)));
        assert_eq!(rotate(body).await.status, 422, "signature byte {at}");
    }
    let mut body = good.body.clone();
    let key = STANDARD
        .decode(good.body["new_identity"]["identity_key"].as_str().unwrap())
        .unwrap();
    let (_, swapped) = identity();
    body["new_identity"]["identity_key"] = json!(STANDARD.encode(&swapped));
    assert_eq!(rotate(body).await.status, 422, "new key swapped");
    // A certificate under the old key, a tampered one, one for a revoked or pending device.
    let mut body = good.body.clone();
    let t = now_ms();
    body["certificates"][0]["certificate"] =
        json!(STANDARD.encode(sign(&ana.seed, ana.id, a, &a_pub, t, t + DAY_MS)));
    body["certificates"][0]["issued_at_ms"] = json!(t);
    body["certificates"][0]["expires_at_ms"] = json!(t + DAY_MS);
    assert_eq!(
        rotate(body).await.status,
        422,
        "certificate under the old key"
    );
    let mut body = good.body.clone();
    let cert = STANDARD
        .decode(body["certificates"][0]["certificate"].as_str().unwrap())
        .unwrap();
    body["certificates"][0]["certificate"] = json!(STANDARD.encode(tampered(&cert, 40)));
    assert_eq!(rotate(body).await.status, 422, "tampered certificate");
    let revoked_too = rotation(
        &ana,
        &ana.seed,
        2,
        a,
        &[(a, a_pub.clone()), (c, c_pub.clone())],
    );
    assert_eq!(
        rotate(revoked_too.body).await.status,
        422,
        "certificate for a revoked device"
    );
    let pending_too = rotation(
        &ana,
        &ana.seed,
        2,
        a,
        &[(a, a_pub.clone()), (pending, p_pub.clone())],
    );
    assert_eq!(
        rotate(pending_too.body).await.status,
        422,
        "certificate for a pending device"
    );
    let without_caller = rotation(&ana, &ana.seed, 2, a, &[(b, b_pub.clone())]);
    assert_eq!(
        rotate(without_caller.body).await.status,
        422,
        "no certificate for the caller"
    );
    // Wrong seq: the current one, or two ahead (each signed correctly for that seq).
    for seq in [1, 3] {
        let r = rotate(rotation(&ana, &ana.seed, seq, a, &keep).body).await;
        assert_eq!(r.status, 409, "seq {seq}: {}", r.body);
    }
    // The rotation to the key in use.
    let mut same = rotation(&ana, &ana.seed, 2, a, &keep).body;
    same["new_identity"]["identity_key"] = json!(STANDARD.encode(&ana.key));
    assert_eq!(rotate(same).await.status, 422);
    assert_eq!(
        snapshot(&app, &ana).await,
        before,
        "a refusal changed something"
    );
    assert!(key.len() == 32);

    // The genuine rotation: a stays, b had no certificate and is revoked, pending stays pending.
    app.changes.lock().unwrap().clear();
    let r = rotate(good.body.clone()).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.body["rotation_due"], false);
    assert_eq!(dir.body["identity_seq"], 2);
    assert_eq!(dir.body["identity_reset_at"], Value::Null);
    assert_eq!(
        dir.body["prev_identity_key"],
        json!(STANDARD.encode(&ana.key))
    );
    assert_eq!(
        dir.body["identity_key"],
        json!(STANDARD.encode(&good.new_key))
    );
    let ids: Vec<&str> = dir.body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![a.to_string()]);
    let mine = call(&app, "GET", "/me/devices", None, &ana).await;
    let state = |id: i64| {
        mine.body
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == json!(id.to_string()))
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state(a), "active");
    assert_eq!(state(b), "revoked");
    assert_eq!(state(c), "revoked");
    assert_eq!(state(pending), "pending");
    // A contact pinned on the old key accepts the new one as a rotation, with no warning.
    let pins =
        json!({ ana.id.to_string(): { "identity_key": STANDARD.encode(&ana.key), "seq": 1 } });
    let updated: Value = serde_json::from_str(
        &sn_mls::update_pins(&json!([dir.body]).to_string(), &pins.to_string()).unwrap(),
    )
    .unwrap();
    assert_eq!(updated["changed"][0]["kind"], "rotated", "{updated}");
    // The hook heard the rotation and the revocation of b.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let changes = format!("{:?}", app.changes.lock().unwrap());
    assert!(changes.contains("IdentityRotated"), "{changes}");
    assert!(
        changes.contains(&format!(
            "Revoked {{ user_id: Id({}), device_id: Id({b}) }}",
            ana.id
        )),
        "{changes}"
    );
    // The old seed cannot rotate again: seq 3 signed by the old key fails.
    let again = rotation(&ana, &ana.seed, 3, a, &[(a, a_pub)]);
    assert_eq!(rotate(again.body).await.status, 422);
}

/// The sn-devices part: a reset without the step up answers 403 and changes nothing; with it,
/// every device is revoked, `reset_at` is set, and contacts see a reset, never a silent change.
#[tokio::test]
async fn step_up_required() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let bob = seed(&app, "bob").await;
    let (a, _) = active_device(&app, &ana, "a").await;
    let (b, _) = active_device(&app, &ana, "b").await;
    let before = snapshot(&app, &ana).await;
    let (_, upload) = new_identity_upload();
    let reset = |body: Value| call(&app, "POST", "/me/identity/reset", Some(body), &ana);
    let r = reset(reset_body(&app, &ana, upload.clone(), None).await).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "step_up_required");
    assert_eq!(snapshot(&app, &ana).await, before);
    // A malformed identity is refused before the step up.
    step_up(&app, &ana).await;
    let mut bad = upload.clone();
    bad["escrow"] = json!(STANDARD.encode([0u8; 47]));
    let r = reset(reset_body(&app, &ana, bad, None).await).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);

    app.changes.lock().unwrap().clear();
    let r = reset(reset_body(&app, &ana, upload.clone(), None).await).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let mine = call(&app, "GET", "/me/devices", None, &ana).await;
    assert!(
        mine.body
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["state"] == "revoked"),
        "{}",
        mine.body
    );
    assert_eq!(mine.body.as_array().unwrap().len(), 2);
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.body["identity_seq"], 2);
    assert!(dir.body["identity_reset_at"].is_string(), "{}", dir.body);
    assert_eq!(dir.body["prev_identity_key"], Value::Null);
    assert_eq!(dir.body["rotation_signature"], Value::Null);
    assert_eq!(dir.body["devices"], json!([]));
    assert_eq!(dir.body["identity_key"], upload["identity_key"]);
    let pins =
        json!({ ana.id.to_string(): { "identity_key": STANDARD.encode(&ana.key), "seq": 1 } });
    let updated: Value = serde_json::from_str(
        &sn_mls::update_pins(&json!([dir.body]).to_string(), &pins.to_string()).unwrap(),
    )
    .unwrap();
    assert_eq!(updated["changed"][0]["kind"], "reset", "{updated}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let changes = format!("{:?}", app.changes.lock().unwrap());
    assert!(changes.contains("IdentityReset"), "{changes}");
    let _ = (a, b);

    // A young session needs a recovery code as well; with one, the reset passes.
    let cara = seed(&app, "cara").await;
    step_up(&app, &cara).await;
    let (_, upload) = new_identity_upload();
    let r = call(
        &app,
        "POST",
        "/me/identity/reset",
        Some(reset_body(&app, &cara, upload.clone(), None).await),
        &cara,
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    let code = "ABCD-EFGH-JKMN";
    let canonical = "ABCDEFGHJKMN";
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut hasher, b"sn-recovery-code-v1");
    sha2::Digest::update(&mut hasher, cara.id.to_be_bytes());
    sha2::Digest::update(&mut hasher, canonical.as_bytes());
    let hash = sha2::Digest::finalize(hasher).to_vec();
    sqlx::query("INSERT INTO recovery_codes (user_id, code_hash) VALUES ($1, $2)")
        .bind(cara.id)
        .bind(hash)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let r = call(
        &app,
        "POST",
        "/me/identity/reset",
        Some(reset_body(&app, &cara, upload, Some(code)).await),
        &cara,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    // The rotate route needs a step up as well.
    let dan = seed(&app, "dan").await;
    let (d, d_pub) = active_device(&app, &dan, "d").await;
    let r = call(
        &app,
        "POST",
        "/me/identity/rotate",
        Some(rotation(&dan, &dan.seed, 2, d, &[(d, d_pub)]).body),
        &session_for(&app, &dan, d),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "step_up_required");
}

/// A reset names the seq it read and the user it is for (DECISIONS Revision 46): a late copy of
/// a reset that already committed, or one aimed at an older seq, answers 409 and changes nothing,
/// as a rotation does; one for another user answers the 404 of a missing identity. Both are
/// refused before the reset rule spends a recovery code.
#[tokio::test]
async fn reset_aims_at_a_seq_and_a_user() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let bob = seed_aged(&app, "bob", 25).await;
    step_up(&app, &ana).await;
    let (_, upload) = new_identity_upload();
    let body = reset_body(&app, &ana, upload.clone(), None).await;
    let r = call(&app, "POST", "/me/identity/reset", Some(body.clone()), &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(identity_seq(&app, &ana).await, 2);
    let after = snapshot(&app, &ana).await;
    // The same request again, as a resent copy: the seq moved, so 409 and nothing changes.
    let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    assert_eq!(r.body["error"]["extra"]["identity_seq"], 2, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, after);
    // Aimed at a seq ahead of the current one.
    let (_, upload) = new_identity_upload();
    let mut ahead = reset_body(&app, &ana, upload.clone(), None).await;
    ahead["expected_seq"] = json!(3);
    let r = call(&app, "POST", "/me/identity/reset", Some(ahead), &ana).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, after);
    // For another user: the answer of a missing identity, and neither identity changes.
    let bob_before = snapshot(&app, &bob).await;
    let mut other = reset_body(&app, &ana, upload, None).await;
    other["user_id"] = json!(bob.id.to_string());
    let r = call(&app, "POST", "/me/identity/reset", Some(other), &ana).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(r.code(), "not_found");
    assert_eq!(snapshot(&app, &ana).await, after);
    assert_eq!(snapshot(&app, &bob).await, bob_before);

    // A young session with a code: a stale seq or another user spends no code.
    let cara = seed(&app, "cara").await;
    step_up(&app, &cara).await;
    let code = "ABCD-EFGH-JKMN";
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut hasher, b"sn-recovery-code-v1");
    sha2::Digest::update(&mut hasher, cara.id.to_be_bytes());
    sha2::Digest::update(&mut hasher, b"ABCDEFGHJKMN");
    sqlx::query("INSERT INTO recovery_codes (user_id, code_hash) VALUES ($1, $2)")
        .bind(cara.id)
        .bind(sha2::Digest::finalize(hasher).to_vec())
        .execute(&app.db.owner)
        .await
        .unwrap();
    let (_, upload) = new_identity_upload();
    let mut stale = reset_body(&app, &cara, upload.clone(), Some(code)).await;
    stale["expected_seq"] = json!(0);
    let r = call(&app, "POST", "/me/identity/reset", Some(stale), &cara).await;
    assert_eq!(r.status, 409, "{}", r.body);
    let mut other = reset_body(&app, &cara, upload.clone(), Some(code)).await;
    other["user_id"] = json!(ana.id.to_string());
    let r = call(&app, "POST", "/me/identity/reset", Some(other), &cara).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // The code is still unused: the right request passes with it.
    let r = call(
        &app,
        "POST",
        "/me/identity/reset",
        Some(reset_body(&app, &cara, upload, Some(code)).await),
        &cara,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

/// Unknown, not active, blocking the viewer and blocked by the viewer: every refusal of the
/// directory runs the same statements in the same order, so neither the body nor the work done
/// tells a block from a missing user (THREAT-MODEL T7, DECISIONS Revision 43).
#[tokio::test]
async fn directory_refusals_run_the_same_statements() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cara = seed(&app, "cara").await;
    let dan = seed(&app, "dan").await;
    for u in [&bob, &cara, &dan] {
        active_device(&app, u, "x").await;
    }
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            ana.id, bob.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            cara.id, ana.id
        ),
    )
    .await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", dan.id),
    )
    .await;
    // The first request of a session may touch it; warm up so every sample sees the same.
    call(&app, "GET", "/users/999999/devices", None, &ana).await;
    let mut seen = Vec::new();
    for (what, target) in [
        ("unknown", "999999".to_owned()),
        ("not active", dan.id.to_string()),
        ("blocked by the viewer", bob.id.to_string()),
        ("blocking the viewer", cara.id.to_string()),
    ] {
        let path = format!("/users/{target}/devices");
        let (r, statements) = statements_of(call(&app, "GET", &path, None, &ana)).await;
        assert_eq!(r.status, 404, "{what}");
        assert!(!statements.is_empty(), "no statement was seen for {what}");
        seen.push((what, statements));
    }
    for (what, statements) in &seen[1..] {
        assert_eq!(statements, &seen[0].1, "{what} against unknown");
    }
}

/// A user hidden from the viewer (a block either way), unknown, or not active answers exactly
/// as a missing one.
#[tokio::test]
async fn directory_hidden_looks_missing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cara = seed(&app, "cara").await;
    let dan = seed(&app, "dan").await;
    for u in [&ana, &bob, &cara, &dan] {
        active_device(&app, u, "x").await;
    }
    let missing = call(&app, "GET", "/users/999999/devices", None, &ana).await;
    assert_eq!(missing.status, 404);
    let garbage = call(&app, "GET", "/users/abc/devices", None, &ana).await;
    assert_eq!((garbage.status, &garbage.body), (404, &missing.body));
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            ana.id, bob.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            cara.id, ana.id
        ),
    )
    .await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", dan.id),
    )
    .await;
    for (viewer, target) in [
        (&ana, &bob),
        (&bob, &ana),
        (&ana, &cara),
        (&cara, &ana),
        (&ana, &dan),
    ] {
        let r = call(
            &app,
            "GET",
            &format!("/users/{}/devices", target.id),
            None,
            viewer,
        )
        .await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing.body),
            "{} -> {}",
            viewer.id,
            target.id
        );
    }
    // Others still see it, and the user sees their own.
    let eve = seed(&app, "eve").await;
    let r = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &eve,
    )
    .await;
    assert_eq!(r.status, 200);
    let r = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &ana,
    )
    .await;
    assert_eq!(r.status, 200);
    // Without a session: 401.
    let r = send(
        &app.router,
        request(
            "GET",
            &format!("/api/v1/users/{}/devices", ana.id),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(r.status, 401);
}

/// Names are the owner's only: the directory carries none, and another user's device looks
/// missing to every route.
#[tokio::test]
async fn device_names_owner_only() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (a, _) = active_device(&app, &ana, "Ana's secret laptop").await;
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    assert_eq!(dir.status, 200);
    let text = dir.body.to_string();
    assert!(!text.contains("secret"), "{text}");
    assert!(dir.body["devices"][0].get("name").is_none());
    let mine = call(&app, "GET", "/me/devices", None, &ana).await;
    assert_eq!(mine.body[0]["name"], "Ana's secret laptop");
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &bob).await.body,
        json!([])
    );
    let r = call(&app, "DELETE", &format!("/me/devices/{a}"), None, &bob).await;
    assert_eq!(r.status, 404);
    assert_eq!(
        call(&app, "GET", "/me/devices", None, &ana).await.body[0]["state"],
        "active"
    );
    // The escrow is the caller's own.
    let e = call(&app, "GET", "/me/identity/escrow", None, &bob).await;
    assert_eq!(e.body["identity_key"], json!(STANDARD.encode(&bob.key)));
    assert_eq!(e.body["seq"], 1);
    assert_eq!(e.body["escrow"].as_str().unwrap().len(), 64);
    // It names the user it is for, so a client acts on it only for that user (DECISIONS
    // Revision 46).
    assert_eq!(e.body["user_id"], json!(bob.id.to_string()));
    let e = call(&app, "GET", "/me/identity/escrow", None, &ana).await;
    assert_eq!(e.body["user_id"], json!(ana.id.to_string()));
}

/// At most 8 devices pending or active; a revoked one frees a place. Every field is checked at
/// its boundary.
#[tokio::test]
async fn eight_devices_max() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let mut ids = Vec::new();
    for i in 0..8 {
        let (_, public) = device_key();
        let r = register(&app, &ana, &format!("d{i}"), &public).await;
        assert_eq!(r.status, 201, "{i}: {}", r.body);
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let (_, public) = device_key();
    let r = register(&app, &ana, "ninth", &public).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    let r = revoke(&app, &ana, ids[0].parse().unwrap()).await;
    assert_eq!(r.status, 204);
    let r = register(&app, &ana, "ninth", &public).await;
    assert_eq!(r.status, 201, "{}", r.body);

    let bob = seed(&app, "bob").await;
    let name64 = "n".repeat(64);
    assert_eq!(
        register(&app, &bob, &name64, &device_key().1).await.status,
        201
    );
    for (name, key) in [
        ("n".repeat(65), device_key().1),
        (String::new(), device_key().1),
        ("tab\there".to_owned(), device_key().1),
        ("bidi\u{202E}".to_owned(), device_key().1),
        ("short key".to_owned(), device_key().1[..31].to_vec()),
        ("long key".to_owned(), [device_key().1, vec![0]].concat()),
    ] {
        let r = register(&app, &bob, &name, &key).await;
        assert_eq!(r.status, 422, "{name:?}: {}", r.body);
    }
    // A key that is not a curve point.
    let mut not_a_point = vec![0u8; 32];
    not_a_point[0] = 2;
    not_a_point[31] = 0x80;
    let r = register(&app, &bob, "bad", &not_a_point).await;
    assert_eq!(r.status, 422, "{}", r.body);
    // Unknown fields and a non object body.
    let r = call(
        &app,
        "POST",
        "/devices",
        Some(json!({ "name": "x", "signature_key": STANDARD.encode(device_key().1), "extra": 1 })),
        &bob,
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    let r = call(&app, "POST", "/devices", Some(json!([1])), &bob).await;
    assert_eq!(r.status, 400, "{}", r.body);
}

/// The `device` rule: 10 an hour after a burst of 10 per user, spent by registrations and
/// revocations that pass their checks; a refusal answers 429 and changes nothing, and another user
/// keeps their own budget.
#[tokio::test]
async fn device_routes_are_rate_limited() {
    let _slot = db_slot().await;
    let app = app_with_rules(sn_db::db_or_skip!(), &device_rule_only());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    // Refused input spends nothing.
    for _ in 0..12 {
        assert_eq!(register(&app, &ana, "", &device_key().1).await.status, 422);
        assert_eq!(
            call(&app, "DELETE", "/me/devices/nonsense", None, &ana)
                .await
                .status,
            404
        );
    }
    let mut ids = Vec::new();
    for i in 0..8 {
        let r = register(&app, &ana, &format!("d{i}"), &device_key().1).await;
        assert_eq!(r.status, 201, "{i}: {}", r.body);
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    for id in &ids[..2] {
        assert_eq!(revoke(&app, &ana, id.parse().unwrap()).await.status, 204);
    }
    let before = snapshot(&app, &ana).await;
    let r = register(&app, &ana, "eleventh", &device_key().1).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    let r = revoke(&app, &ana, ids[2].parse().unwrap()).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);
    assert_eq!(
        register(&app, &bob, "bob's", &device_key().1).await.status,
        201
    );
}

/// An identity upload naming `key`, with escrow bytes of the right lengths.
fn upload_with_key(key: &[u8]) -> Value {
    json!({
        "identity_key": STANDARD.encode(key),
        "escrow": STANDARD.encode([5u8; 48]),
        "escrow_salt": STANDARD.encode([6u8; 16]),
    })
}

/// Keys that must never be accepted: a device key equal to the identity key, a small order key
/// for a device or an identity, a new identity key equal to a device key of the user or to the
/// key the identity held before. Each is refused and changes nothing.
#[tokio::test]
async fn keys_that_must_not_be_reused_or_weak() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let before = snapshot(&app, &ana).await;
    // The identity point: a valid encoding of a point of order 1.
    let mut small = [0u8; 32];
    small[0] = 1;
    for (what, key) in [
        ("the identity key", ana.key.clone()),
        ("a small order key", small.to_vec()),
    ] {
        let r = register(&app, &ana, what, &key).await;
        assert_eq!(r.status, 422, "device key is {what}: {}", r.body);
    }
    step_up(&app, &ana).await;
    for (what, key) in [
        ("a small order key", small.to_vec()),
        ("a device's key", a_pub.clone()),
    ] {
        let body = reset_body(&app, &ana, upload_with_key(&key), None).await;
        let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
        assert_eq!(r.status, 422, "reset to {what}: {}", r.body);
        let mut rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]).body;
        rot["new_identity"] = upload_with_key(&key);
        let r = rotate_from(&app, &ana, a, rot).await;
        assert_eq!(r.status, 422, "rotate to {what}: {}", r.body);
    }
    assert_eq!(snapshot(&app, &ana).await, before);
    // Rotate once, then try to rotate back to the first key.
    let first = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]);
    assert_eq!(rotate_from(&app, &ana, a, first.body).await.status, 204);
    let mut back = rotation(&ana, &first.new_seed, 3, a, &[(a, a_pub.clone())]).body;
    let back_sig =
        sn_mls::sign_rotation(&first.new_seed, &ana.id.to_string(), 3, &ana.key).unwrap();
    back["rotation_signature"] = json!(STANDARD.encode(back_sig));
    back["new_identity"] = upload_with_key(&ana.key);
    let t = now_ms() + 5;
    back["certificates"] = json!([{
        "device_id": a.to_string(),
        "issued_at_ms": t,
        "expires_at_ms": t + DAY_MS,
        "certificate": STANDARD.encode(sign(&ana.seed, ana.id, a, &a_pub, t, t + DAY_MS)),
    }]);
    let after_first = snapshot(&app, &ana).await;
    let r = rotate_from(&app, &ana, a, back).await;
    assert_eq!(r.status, 422, "rotate back to the previous key: {}", r.body);
    assert_eq!(snapshot(&app, &ana).await, after_first);
}

/// A device signature key is held by one device row at most, across all users and revoked
/// devices included: a second registration of a key answers the same 422 whether the key is
/// the caller's or another user's, and a new identity key may not be any device's key. RFC 9420
/// needs distinct signature keys in a group's tree.
#[tokio::test]
async fn signature_keys_are_unique() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let bob = seed(&app, "bob").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let before_ana = snapshot(&app, &ana).await;
    let own = register(&app, &ana, "again", &a_pub).await;
    assert_eq!(own.status, 422, "{}", own.body);
    let other = register(&app, &bob, "stolen", &a_pub).await;
    assert_eq!(
        (other.status, &other.body),
        (422, &own.body),
        "one answer for own and other"
    );
    // A revoked device keeps its key until devices.gc deletes it.
    let (_, gone) = device_key();
    let id: i64 = register(&app, &bob, "gone", &gone).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(revoke(&app, &bob, id).await.status, 204);
    let before_bob = snapshot(&app, &bob).await;
    assert_eq!(
        register(&app, &ana, "reuse revoked", &gone).await.status,
        422
    );
    // A new identity key that is a device key of another user.
    step_up(&app, &ana).await;
    let body = reset_body(&app, &ana, upload_with_key(&gone), None).await;
    let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
    assert_eq!(
        r.status, 422,
        "reset to another user's device key: {}",
        r.body
    );
    let mut rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]).body;
    rot["new_identity"] = upload_with_key(&gone);
    let r = rotate_from(&app, &ana, a, rot).await;
    assert_eq!(
        r.status, 422,
        "rotate to another user's device key: {}",
        r.body
    );
    assert_eq!(snapshot(&app, &ana).await, before_ana);
    assert_eq!(snapshot(&app, &bob).await, before_bob);
    // Two registrations of one fresh key at once: exactly one wins, the other answers 422.
    for _ in 0..10 {
        let (_, key) = device_key();
        let (x, y) = tokio::join!(
            register(&app, &ana, "race", &key),
            register(&app, &bob, "race", &key)
        );
        let mut statuses = [x.status, y.status];
        statuses.sort_unstable();
        assert_eq!(statuses, [201, 422], "{} {}", x.body, y.body);
        exec(&app, "DELETE FROM devices WHERE name = 'race'").await;
    }
}

/// Encodings of y at or above p (y = p + k) that decode to a point: the same point has a
/// canonical encoding, so a key in this form is a second name for another key. Refused for a
/// device and for an identity, and nothing changes.
#[tokio::test]
async fn non_canonical_keys_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    step_up(&app, &ana).await;
    let before = snapshot(&app, &ana).await;
    for k in [3u8, 4, 5, 6, 9, 10, 14, 15, 16, 18] {
        for sign in [false, true] {
            // p = 2^255 - 19, little endian.
            let mut key = [0xffu8; 32];
            key[0] = 0xed + k;
            key[31] = if sign { 0xff } else { 0x7f };
            let r = register(&app, &ana, "odd", &key).await;
            assert_eq!(
                r.status, 422,
                "device key y = p + {k}, sign {sign}: {}",
                r.body
            );
            let body = reset_body(&app, &ana, upload_with_key(&key), None).await;
            let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
            assert_eq!(
                r.status, 422,
                "identity key y = p + {k}, sign {sign}: {}",
                r.body
            );
        }
    }
    assert_eq!(snapshot(&app, &ana).await, before);
}

/// A session bound to a pending device cannot rotate: the rotating device must be active.
#[tokio::test]
async fn rotation_refused_from_a_pending_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (_, p_pub) = device_key();
    let p: i64 = register(&app, &ana, "p", &p_pub).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let before = snapshot(&app, &ana).await;
    let body = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub)]).body;
    let r = rotate_from(&app, &ana, p, body).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);
}

/// A rotation to the signature key of one of the user's pending devices is refused.
#[tokio::test]
async fn rotation_to_a_pending_device_key_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    // A rotation valid in every other way, whose new key a pending device then registers.
    let rot = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub)]);
    assert_eq!(register(&app, &ana, "p", &rot.new_key).await.status, 201);
    let before = snapshot(&app, &ana).await;
    let r = rotate_from(&app, &ana, a, rot.body).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(snapshot(&app, &ana).await, before);
}

/// Any seq but the current one plus 1 answers 409 with the current seq, never a server error,
/// at the edges of the integer range included.
#[tokio::test]
async fn rotation_at_any_other_seq_conflicts() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let before = snapshot(&app, &ana).await;
    for seq in [3, 1, 0, -1, i64::MAX, i64::MIN] {
        let mut body = rotation(&ana, &ana.seed, 2, a, &[(a, a_pub.clone())]).body;
        body["new_seq"] = json!(seq);
        let r = rotate_from(&app, &ana, a, body).await;
        assert_eq!(r.status, 409, "seq {seq}: {}", r.body);
        assert_eq!(
            r.body["error"]["extra"]["identity_seq"],
            json!(1),
            "seq {seq}"
        );
    }
    assert_eq!(snapshot(&app, &ana).await, before);
}

/// devices.gc deletes devices still pending 24 hours after registration and devices revoked
/// more than 30 days ago that no backup or history transfer names, and nothing else.
#[tokio::test]
async fn pending_devices_gc() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let mut ids = Vec::new();
    for name in ["old pending", "young pending", "old active", "old revoked"] {
        let (_, public) = device_key();
        let id: i64 = register(&app, &ana, name, &public).await.body["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        ids.push(id);
    }
    exec(&app, &format!("UPDATE devices SET certified_at = now(), certificate = decode(repeat('00', 64), 'hex'), identity_seq = 1, issued_at_ms = 0, expires_at_ms = 1 WHERE id = {}", ids[2])).await;
    exec(
        &app,
        &format!(
            "UPDATE devices SET revoked_at = now() WHERE id = {}",
            ids[3]
        ),
    )
    .await;
    exec(&app, &format!("UPDATE devices SET created_at = now() - interval '24 hours 1 minute' WHERE id IN ({}, {}, {})", ids[0], ids[2], ids[3])).await;
    exec(
        &app,
        &format!(
            "UPDATE devices SET created_at = now() - interval '23 hours 59 minutes' WHERE id = {}",
            ids[1]
        ),
    )
    .await;
    // Revoked 31 days ago: gone, unless a backup or a history transfer names it; 29 days: kept.
    let mut revoked = Vec::new();
    for name in [
        "revoked 31 days",
        "revoked 29 days",
        "with a backup",
        "with a transfer",
    ] {
        let (_, public) = device_key();
        let id: i64 = register(&app, &ana, name, &public).await.body["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        revoked.push(id);
    }
    for (id, days) in [
        (revoked[0], 31),
        (revoked[1], 29),
        (revoked[2], 31),
        (revoked[3], 31),
    ] {
        let sql = format!(
            "UPDATE devices SET revoked_at = now() - interval '{days} days' WHERE id = {id}"
        );
        exec(&app, &sql).await;
    }
    exec(&app, &format!(
        "INSERT INTO backups (user_id, device_id, blob_key, byte_size, kdf_salt, format_version) \
         VALUES ({}, {}, decode('00', 'hex'), 1, decode(repeat('00', 16), 'hex'), 1)",
        ana.id, revoked[2]
    )).await;
    exec(&app, &format!(
        "INSERT INTO history_transfers (target_device_id, source_device_id, blob_key, byte_size, expires_at) \
         VALUES ({}, {}, decode('00', 'hex'), 1, now())",
        ids[1], revoked[3]
    )).await;
    run_gc(&app).await;
    let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM devices ORDER BY id")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(
        left,
        vec![ids[1], ids[2], ids[3], revoked[1], revoked[2], revoked[3]]
    );
}

/// Certification, revocation, rotation and reset are audited about the user as security events;
/// a registration is audited but is not one.
#[tokio::test]
async fn identity_changes_are_security_events() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (b, _) = active_device(&app, &ana, "b").await;
    let (_c, _) = active_device(&app, &ana, "c").await;
    // A renewal is not a new event.
    let t = now_ms() + 10;
    let r = put_certificate(
        &app,
        &ana,
        a,
        1,
        t,
        t + DAY_MS,
        &sign(&ana.seed, ana.id, a, &a_pub, t, t + DAY_MS),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(revoke(&app, &ana, b).await.status, 204);
    step_up(&app, &ana).await;
    let r = rotate_from(
        &app,
        &ana,
        a,
        rotation(&ana, &ana.seed, 2, a, &[(a, a_pub)]).body,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let (_, upload) = new_identity_upload();
    let r = call(
        &app,
        "POST",
        "/me/identity/reset",
        Some(reset_body(&app, &ana, upload, None).await),
        &ana,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let events: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT action, actor_id FROM audit_log WHERE object_type = 'user' AND object_id = $1 ORDER BY id",
    )
    .bind(ana.id)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    let actions: Vec<&str> = events.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(
        actions,
        vec![
            "device.registered",
            "device.certified",
            "device.registered",
            "device.certified",
            "device.registered",
            "device.certified",
            "device.revoked",
            // The rotation drops c: the identity row first, then what it revoked, all the writes
            // before them (the audit rows last, DECISIONS Revision 36).
            "identity.rotated",
            "device.revoked",
            "identity.reset",
            "device.revoked",
        ],
        "{events:?}"
    );
    assert!(events.iter().all(|e| e.1 == Some(ana.id)));
    // The security event route of sn-accounts lists all but the registrations.
    let page = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM audit_log WHERE object_type = 'user' AND object_id = $1 AND action IN \
         ('identity.rotated', 'identity.reset', 'device.certified', 'device.revoked')",
    )
    .bind(ana.id)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(page, 8);
    let chain = sn_db::audit::verify_chain(&app.db.owner).await.unwrap();
    assert!(
        matches!(chain, sn_db::audit::ChainStatus::Intact { .. }),
        "{chain:?}"
    );
}

/// A ghost device, one the identity never certified, never reaches a directory: a pending
/// device, a row written with a forged certificate, a certificate from another identity, and a
/// certificate under an older seq.
#[tokio::test]
async fn ghost_devices_never_listed() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (real, _) = active_device(&app, &ana, "real").await;
    let (_, p_pub) = device_key();
    register(&app, &ana, "pending", &p_pub).await;
    let now = now_ms();
    let insert = |id: i64, cert: Vec<u8>, seq: i64, public: Vec<u8>| {
        let pool = app.db.owner.clone();
        let user = ana.id;
        async move {
            sqlx::query(
                "INSERT INTO devices (id, user_id, name, signature_key, certificate, identity_seq, \
                 issued_at_ms, expires_at_ms, certified_at) VALUES ($1, $2, 'ghost', $3, $4, $5, $6, $7, now())",
            )
            .bind(id)
            .bind(user)
            .bind(public)
            .bind(cert)
            .bind(seq)
            .bind(now)
            .bind(now + DAY_MS)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let (_, g1) = device_key();
    insert(9_001, vec![0u8; 64], 1, g1).await;
    let (_, g2) = device_key();
    insert(
        9_002,
        sign(&bob.seed, ana.id, 9_002, &g2, now, now + DAY_MS),
        1,
        g2,
    )
    .await;
    let (_, g3) = device_key();
    insert(
        9_003,
        sign(&ana.seed, ana.id, 9_003, &g3, now, now + DAY_MS),
        0,
        g3,
    )
    .await;
    let dir = call(
        &app,
        "GET",
        &format!("/users/{}/devices", ana.id),
        None,
        &bob,
    )
    .await;
    let ids: Vec<&str> = dir.body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![real.to_string()], "{}", dir.body);
    // And none of them may connect.
    for ghost in [9_001, 9_002, 9_003] {
        assert!(
            app.devices
                .owned_active(ana.id(), Id::from_i64(ghost))
                .await
                .is_err(),
            "{ghost}"
        );
    }
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(real))
            .await
            .is_ok()
    );
}

/// `owned_active` and `device` as chat uses them.
#[tokio::test]
async fn owned_active_rules() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (a, a_pub) = active_device(&app, &ana, "a").await;
    let (_, p_pub) = device_key();
    let p: i64 = register(&app, &ana, "p", &p_pub).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let row = app
        .devices
        .owned_active(ana.id(), Id::from_i64(a))
        .await
        .unwrap();
    assert_eq!(row.signature_key.to_vec(), a_pub);
    assert!(row.certified && !row.revoked);
    assert!(
        app.devices
            .owned_active(bob.id(), Id::from_i64(a))
            .await
            .is_err()
    );
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(p))
            .await
            .is_err()
    );
    let pending = app.devices.device(Id::from_i64(p)).await.unwrap().unwrap();
    assert!(!pending.certified && !pending.revoked);
    assert!(
        app.devices
            .device(Id::from_i64(424_242))
            .await
            .unwrap()
            .is_none()
    );
    revoke(&app, &ana, a).await;
    assert!(
        app.devices
            .owned_active(ana.id(), Id::from_i64(a))
            .await
            .is_err()
    );
    assert!(
        app.devices
            .device(Id::from_i64(a))
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    // A second revocation answers 204 and changes nothing.
    let before = snapshot(&app, &ana).await;
    assert_eq!(
        call(&app, "DELETE", &format!("/me/devices/{a}"), None, &ana)
            .await
            .status,
        204
    );
    assert_eq!(snapshot(&app, &ana).await, before);
    assert_eq!(
        call(&app, "DELETE", "/me/devices/nonsense", None, &ana)
            .await
            .status,
        404
    );
}

/// purge_user removes the devices and the identity in one transaction and is idempotent;
/// export_user names devices with no key or certificate.
#[tokio::test]
async fn purge_and_export() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (a, a_pub) = active_device(&app, &ana, "laptop").await;
    let (b, _) = active_device(&app, &ana, "phone").await;
    revoke(&app, &ana, b).await;
    active_device(&app, &bob, "bob's").await;
    let export = app.devices.export_user(ana.id()).await.unwrap();
    let list = export["devices"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], json!(a.to_string()));
    assert_eq!(list[0]["name"], "laptop");
    assert_eq!(list[0]["state"], "active");
    assert_eq!(list[1]["state"], "revoked");
    assert!(list[1]["revoked_at"].is_string());
    let keys: Vec<&String> = list[0].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 6, "{keys:?}");
    let text = export.to_string();
    assert!(
        !text.contains(&STANDARD.encode(&a_pub)),
        "a signature key in the export"
    );
    assert!(!text.contains("certificate"), "{text}");

    app.devices.purge_user(ana.id()).await.unwrap();
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM devices WHERE user_id = {}", ana.id)
        )
        .await,
        0
    );
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM identities WHERE user_id = {}", ana.id)
        )
        .await,
        0
    );
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM devices WHERE user_id = {}", bob.id)
        )
        .await,
        1
    );
    app.devices.purge_user(ana.id()).await.unwrap();
    app.devices.purge_user(Id::from_i64(31_337)).await.unwrap();
    assert!(app.devices.directory(ana.id()).await.unwrap().is_none());
    assert_eq!(
        app.devices.export_user(ana.id()).await.unwrap(),
        json!({ "devices": [] })
    );
}

/// devices.gc never waits for a device row another transaction holds, the lock a registration,
/// certification, revocation or rotation takes: it deletes what is free, skips the held row,
/// and deletes that one on a later run. A gc that waited could close a lock cycle with them.
#[tokio::test]
async fn gc_skips_device_rows_held_by_a_writer() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let mut ids = Vec::new();
    for name in ["held", "free"] {
        let r = register(&app, &ana, name, &device_key().1).await;
        ids.push(r.body["id"].as_str().unwrap().parse::<i64>().unwrap());
    }
    exec(
        &app,
        &format!(
            "UPDATE devices SET created_at = now() - interval '25 hours' WHERE user_id = {}",
            ana.id
        ),
    )
    .await;
    let gc = app
        .devices
        .handlers()
        .into_iter()
        .find(|h| h.kind() == "devices.gc")
        .expect("devices.gc");
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: "devices.gc".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    let mut writer = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT id FROM devices WHERE id = $1 FOR UPDATE")
        .bind(ids[0])
        .execute(&mut *writer)
        .await
        .unwrap();
    let run = tokio::time::timeout(std::time::Duration::from_secs(5), gc.run(&job)).await;
    assert!(matches!(run, Ok(Ok(_))), "the gc waited for a held row");
    let left = |app: &App| {
        let pool = app.db.owner.clone();
        let user = ana.id;
        async move {
            sqlx::query_scalar::<_, i64>("SELECT id FROM devices WHERE user_id = $1 ORDER BY id")
                .bind(user)
                .fetch_all(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(left(&app).await, vec![ids[0]]);
    writer.commit().await.unwrap();
    gc.run(&job).await.unwrap();
    assert_eq!(left(&app).await, Vec::<i64>::new());
}

/// A storm of rotations, resets, certificates, registrations, revocations and devices.gc for one
/// user leaves no state the rules forbid, and adds no deadlock. Each round races, in a rotating
/// order: a rotation from device 0's session, a reset from the user's first session, a renewal
/// of device 3 from its own session, a certificate for device 2 from a stepped up session that
/// is not its own, the revocation of device 1 from its own session, a registration, and a gc
/// run with a stale pending device and an old revoked device to delete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_identity_writes_keep_the_rules() {
    let _slot = db_slot_alone().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let deadlocks_before = deadlocks(&app).await;
    let seeds = std::sync::Arc::new(std::sync::Mutex::new(vec![ana.seed.clone()]));
    let app = std::sync::Arc::new(app);
    let gc = app
        .devices
        .handlers()
        .into_iter()
        .find(|h| h.kind() == "devices.gc")
        .expect("devices.gc");
    let mut outcomes = std::collections::BTreeMap::<String, usize>::new();
    for round in 0..8_usize {
        let user = User {
            seed: current_seed(&app, &ana, &seeds).await,
            ..ana.clone()
        };
        let mut devices = Vec::new();
        for i in 0..4 {
            devices.push(active_device(&app, &user, &format!("r{round}d{i}")).await);
        }
        // Work for the gc: a device pending for 25 hours and one revoked 31 days ago.
        let stale: Vec<i64> = {
            let mut ids = Vec::new();
            for name in ["stale pending", "old revoked"] {
                let r = register(&app, &ana, name, &device_key().1).await;
                ids.push(r.body["id"].as_str().unwrap().parse().unwrap());
            }
            ids
        };
        exec(
            &app,
            &format!(
                "UPDATE devices SET created_at = now() - interval '25 hours' WHERE id = {}",
                stale[0]
            ),
        )
        .await;
        exec(
            &app,
            &format!(
                "UPDATE devices SET revoked_at = now() - interval '31 days' WHERE id = {}",
                stale[1]
            ),
        )
        .await;
        for s in [ana.clone(), session_for(&app, &ana, devices[0].0)] {
            step_up(&app, &s).await;
        }
        let seq = identity_seq(&app, &ana).await;
        let live_seed = user.seed.clone();
        let mut tasks = Vec::new();
        for k in 0..7 {
            let kind = (k + round) % 7;
            let (app, devices, live_seed, seeds, ana, gc) = (
                app.clone(),
                devices.clone(),
                live_seed.clone(),
                seeds.clone(),
                ana.clone(),
                gc.clone(),
            );
            tasks.push(tokio::spawn(async move {
                let (what, status, code) = match kind {
                    0 => {
                        let keep = [devices[0].clone(), devices[2].clone()];
                        // A rotation and a reset aimed at one seq: one lands, the other answers
                        // 409. On odd rounds the rotation aims past it, so the reset lands too.
                        let aim = seq + 1 + i64::try_from(round % 2).unwrap();
                        let rot = rotation(&ana, &live_seed, aim, devices[0].0, &keep);
                        seeds.lock().unwrap().push(rot.new_seed.clone());
                        let s = session_for(&app, &ana, devices[0].0);
                        let r = call(&app, "POST", "/me/identity/rotate", Some(rot.body), &s).await;
                        ("rotate", r.status, r.code().to_owned())
                    }
                    1 => {
                        let (new_seed, upload) = new_identity_upload();
                        seeds.lock().unwrap().push(new_seed);
                        let body = json!({ "new_identity": upload, "password": null, "recovery_code": null, "expected_seq": seq, "user_id": ana.id.to_string() });
                        let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
                        ("reset", r.status, r.code().to_owned())
                    }
                    2 => {
                        let (id, public) = &devices[3];
                        let t = now_ms() + 5;
                        let cert = sign(&live_seed, ana.id, *id, public, t, t + DAY_MS);
                        let r = put_certificate(&app, &ana, *id, seq, t, t + DAY_MS, &cert).await;
                        ("renew own", r.status, r.code().to_owned())
                    }
                    3 => {
                        let (id, public) = &devices[2];
                        let t = now_ms() + 5;
                        let cert = sign(&live_seed, ana.id, *id, public, t, t + DAY_MS);
                        let r = put_certificate_as(&app, &ana, *id, seq, t, t + DAY_MS, &cert).await;
                        ("renew other", r.status, r.code().to_owned())
                    }
                    4 => {
                        let r = revoke(&app, &ana, devices[1].0).await;
                        ("revoke", r.status, r.code().to_owned())
                    }
                    5 => {
                        let r = register(&app, &ana, "storm", &device_key().1).await;
                        ("register", r.status, r.code().to_owned())
                    }
                    _ => {
                        let job = sn_jobs::ClaimedJob {
                            id: Id::from_i64(1),
                            kind: "devices.gc".to_owned(),
                            payload: json!({}),
                            attempt: 1,
                            max_attempts: 5,
                            lease_token: 1,
                            owner_id: None,
                        };
                        let ok = gc.run(&job).await.is_ok();
                        ("gc", if ok { 200 } else { 500 }, String::new())
                    }
                };
                assert!(status < 500, "{what}: {status} {code}");
                format!("{what} {status} {code}").trim_end().to_owned()
            }));
        }
        for t in tasks {
            *outcomes.entry(t.await.unwrap()).or_default() += 1;
        }
        check_rules(&app, &ana).await;
        // A fresh start for the next round: no device left and rotation not due.
        exec(
            &app,
            &format!(
                "UPDATE identities SET rotation_due = false WHERE user_id = {}",
                ana.id
            ),
        )
        .await;
        exec(
            &app,
            &format!("DELETE FROM devices WHERE user_id = {}", ana.id),
        )
        .await;
    }
    println!("storm outcomes: {outcomes:?}");
    assert!(outcomes.contains_key("rotate 204"), "{outcomes:?}");
    assert!(outcomes.contains_key("reset 204"), "{outcomes:?}");
    assert_eq!(
        deadlocks(&app).await,
        deadlocks_before,
        "the storm deadlocked"
    );
}

/// The seed whose public key is the stored identity key now.
async fn current_seed(app: &App, user: &User, seeds: &std::sync::Mutex<Vec<Vec<u8>>>) -> Vec<u8> {
    let key: Vec<u8> = sqlx::query_scalar("SELECT identity_key FROM identities WHERE user_id = $1")
        .bind(user.id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    seeds
        .lock()
        .unwrap()
        .iter()
        .find(|s| public_of(s) == key)
        .cloned()
        .expect("a seed for the stored key")
}

fn public_of(seed: &[u8]) -> Vec<u8> {
    let seed: [u8; 32] = seed.try_into().unwrap();
    ed25519_dalek::SigningKey::from_bytes(&seed)
        .verifying_key()
        .to_bytes()
        .to_vec()
}

/// id, signature key, certificate, identity seq, issued, expires.
type StoredCertificate = (i64, Vec<u8>, Vec<u8>, i64, i64, i64);

/// The rules a storm must keep: every device not revoked and certified holds a certificate
/// under the current key at the current seq; a reset left no device of before it active.
async fn check_rules(app: &App, user: &User) {
    let (key, seq): (Vec<u8>, i64) =
        sqlx::query_as("SELECT identity_key, seq FROM identities WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    let rows: Vec<StoredCertificate> = sqlx::query_as(
        "SELECT id, signature_key, certificate, identity_seq, issued_at_ms, expires_at_ms \
         FROM devices WHERE user_id = $1 AND revoked_at IS NULL AND certified_at IS NOT NULL",
    )
    .bind(user.id)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    for (id, public, cert, dseq, issued, expires) in rows {
        assert_eq!(
            dseq, seq,
            "device {id} certified at seq {dseq}, identity at {seq}"
        );
        assert!(
            sn_mls::verify_device_certificate(
                &key,
                &user.id.to_string(),
                &id.to_string(),
                &public,
                issued,
                expires,
                &cert,
                now_ms()
            ),
            "device {id} active without a certificate under the current key"
        );
    }
    let dir = app.devices.directory(user.id()).await.unwrap().unwrap();
    assert_eq!(dir.identity_seq, seq);
}

/// A revoked device's sockets close at once with 4003, its socket on its own bound session
/// included (that session ends too, but the device's close code comes first), and a hello naming
/// a revoked or pending device is refused with 4003 by a handler that asks `owned_active`.
#[tokio::test]
async fn revoked_device_socket_closed() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "a").await;
    let (_, p_pub) = device_key();
    let p: i64 = register(&app, &ana, "p", &p_pub).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let server = ws::start(&app);
    let mut socket = server.connect(&ana, Some(a)).await;
    ws::expect_ready(&mut socket).await;
    let mut own = server.connect(&session_for(&app, &ana, a), Some(a)).await;
    ws::expect_ready(&mut own).await;
    assert!(app.hub.device_online(Id::from_i64(a)));
    let r = revoke(&app, &ana, a).await;
    assert_eq!(r.status, 204);
    assert_eq!(ws::close_code(&mut socket).await, 4003);
    assert_eq!(
        ws::close_code(&mut own).await,
        4003,
        "the bound session's socket"
    );
    for refused in [a, p] {
        let mut socket = server.connect(&ana, Some(refused)).await;
        assert_eq!(ws::close_code(&mut socket).await, 4003, "device {refused}");
    }
    assert!(matches!(
        app.changes.lock().unwrap().last(),
        Some(DeviceChange::Revoked { .. })
    ));
}

mod ws {
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::extract::{ConnectInfo, Request};
    use axum::middleware::{Next, from_fn};
    use axum::response::Response;
    use futures_util::{SinkExt, StreamExt};
    use sn_accounts::CurrentUser;
    use sn_core::{BoxFut, Id};
    use sn_devices::Devices;
    use sn_hub::{ClientFrame, CloseCode, InboundHandler};
    use tokio::io::DuplexStream;
    use tokio::sync::mpsc;
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::{ClientRequestBuilder, Message};

    use super::common::{App, ORIGIN, User, mount};

    /// What chat's on_connect does with a device id: the device must be the caller's own
    /// active device.
    struct Check(Devices);

    impl InboundHandler for Check {
        fn on_connect<'a>(
            &'a self,
            user: &'a CurrentUser,
            device_id: Option<Id>,
        ) -> BoxFut<'a, Result<(), CloseCode>> {
            Box::pin(async move {
                match device_id {
                    None => Ok(()),
                    Some(d) => self
                        .0
                        .owned_active(user.user_id, d)
                        .await
                        .map(|_| ())
                        .map_err(|_| CloseCode::FORBIDDEN_DEVICE),
                }
            })
        }
        fn on_frame<'a>(
            &'a self,
            _: &'a CurrentUser,
            _: Option<Id>,
            _: ClientFrame,
        ) -> BoxFut<'a, ()> {
            Box::pin(async {})
        }
        fn on_disconnect<'a>(&'a self, _: Id, _: Option<Id>) -> BoxFut<'a, ()> {
            Box::pin(async {})
        }
    }

    struct MemListener(mpsc::UnboundedReceiver<DuplexStream>);

    impl axum::serve::Listener for MemListener {
        type Io = DuplexStream;
        type Addr = SocketAddr;
        async fn accept(&mut self) -> (DuplexStream, SocketAddr) {
            match self.0.recv().await {
                Some(io) => (io, SocketAddr::from(([127, 0, 0, 1], 1))),
                None => std::future::pending().await,
            }
        }
        fn local_addr(&self) -> std::io::Result<SocketAddr> {
            Ok(SocketAddr::from(([127, 0, 0, 1], 0)))
        }
    }

    async fn peer(mut req: Request, next: Next) -> Response {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 40_000))));
        next.run(req).await
    }

    pub struct Server(mpsc::UnboundedSender<DuplexStream>);

    pub fn start(app: &App) -> Server {
        let hub_routes =
            sn_hub::router::<super::common::State>(Arc::new(Check(app.devices.clone())));
        let router = mount(&app.state, hub_routes).layer(from_fn(peer));
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(axum::serve(MemListener(rx), router.into_make_service()).into_future());
        Server(tx)
    }

    impl Server {
        pub async fn connect(
            &self,
            user: &User,
            device: Option<i64>,
        ) -> WebSocketStream<DuplexStream> {
            let (client, server) = tokio::io::duplex(64 * 1024);
            self.0.send(server).unwrap();
            let req = ClientRequestBuilder::new("ws://app.test/api/v1/ws".parse().unwrap())
                .with_sub_protocol("sn.v1")
                .with_header("Origin", ORIGIN)
                .with_header("Cookie", format!("sid={}", user.sid));
            let (mut ws, _) = tokio_tungstenite::client_async(req, client).await.unwrap();
            let hello =
                serde_json::json!({ "t": "hello", "device_id": device.map(|d| d.to_string()) });
            ws.send(Message::text(hello.to_string())).await.unwrap();
            ws
        }
    }

    pub async fn expect_ready(ws: &mut WebSocketStream<DuplexStream>) {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(msg.to_text().unwrap().contains("\"ready\""), "{msg:?}");
    }

    /// The close code of the next close frame, skipping pings.
    pub async fn close_code(ws: &mut WebSocketStream<DuplexStream>) -> u16 {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
                .await
                .unwrap();
            match msg {
                Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
                Some(Ok(_)) => continue,
                other => panic!("no close frame: {other:?}"),
            }
        }
    }
}
