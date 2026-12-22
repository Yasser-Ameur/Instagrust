#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The relay of the short code comparison of a link (DESIGN 4.10.9, Revision 77): A's hello, B's
//! reveal. The server carries two random values and compares nothing; the routes decide who may
//! write and who may read.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use serde_json::json;

const NONCE_A: [u8; 16] = [0xA1; 16];
const NONCE_B: [u8; 16] = [0xB2; 16];
/// The commitment of the code B shows, which a hello carries.
const COMMIT: [u8; 16] = [0xC0; 16];

/// A pending device of `user`: (id, signature key).
async fn pending(app: &App, user: &User, name: &str) -> (i64, Vec<u8>) {
    let (_, public) = device_key();
    let r = register(app, user, name, &public).await;
    assert_eq!(r.status, 201, "{}", r.body);
    (r.body["id"].as_str().unwrap().parse().unwrap(), public)
}

async fn hello_as(app: &App, session: &User, target: i64, source: i64, nonce: &[u8]) -> Resp {
    call(
        app,
        "PUT",
        &format!("/devices/{target}/link-hello"),
        Some(json!({
            "source_device_id": source.to_string(),
            "nonce_a": STANDARD.encode(nonce),
            "c": STANDARD.encode(COMMIT),
        })),
        session,
    )
    .await
}

/// B's reveal, naming the hello it answers (`nonce_a`), as the client does.
async fn reveal_for(app: &App, session: &User, target: i64, nonce: &[u8], answers: &[u8]) -> Resp {
    call(
        app,
        "PUT",
        &format!("/devices/{target}/link-reveal"),
        Some(json!({
            "nonce_b": STANDARD.encode(nonce),
            "nonce_a": STANDARD.encode(answers),
        })),
        session,
    )
    .await
}

/// The reveal for the hello of `NONCE_A`, which most tests send.
async fn reveal_as(app: &App, session: &User, target: i64, nonce: &[u8]) -> Resp {
    reveal_for(app, session, target, nonce, &NONCE_A).await
}

async fn get_hello(app: &App, session: &User, target: i64) -> Resp {
    call(
        app,
        "GET",
        &format!("/devices/{target}/link-hello"),
        None,
        session,
    )
    .await
}

async fn get_reveal(app: &App, session: &User, target: i64) -> Resp {
    call(
        app,
        "GET",
        &format!("/devices/{target}/link-reveal"),
        None,
        session,
    )
    .await
}

#[tokio::test]
async fn the_hello_goes_from_the_source_session_to_the_target_session_only() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, a_key) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    let thief = second_session(&app, &ana).await;

    // Nothing yet.
    assert_eq!(get_hello(&app, &b_session, b).await.status, 404);

    // Not from the target's own session, a third session or the unbound one.
    for who in [&b_session, &thief, &ana] {
        let r = hello_as(&app, who, b, a, &NONCE_A).await;
        assert_eq!(r.status, 403, "{}", r.body);
    }
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);

    let r = hello_as(&app, &a_session, b, a, &NONCE_A).await;
    assert_eq!(r.status, 204, "{}", r.body);

    // Read only by the session bound to the target.
    let r = get_hello(&app, &b_session, b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["source_device_id"], a.to_string());
    assert_eq!(r.body["source_signature_key"], STANDARD.encode(&a_key));
    assert_eq!(r.body["nonce_a"], STANDARD.encode(NONCE_A));
    for who in [&a_session, &thief, &ana] {
        assert_eq!(get_hello(&app, who, b).await.status, 404);
    }
}

#[tokio::test]
async fn the_hello_names_a_pending_target_of_the_same_user_and_an_active_source() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bea = seed(&app, "bea").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (other_active, _) = active_device(&app, &ana, "second").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let (bea_pending, _) = pending(&app, &bea, "bea new").await;
    let (bea_active, _) = active_device(&app, &bea, "bea old").await;
    let a_session = session_for(&app, &ana, a);

    // An active target is not waiting to be linked.
    let r = hello_as(&app, &a_session, other_active, a, &NONCE_A).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // Another user's pending device answers as an id that does not exist.
    let foreign = hello_as(&app, &a_session, bea_pending, a, &NONCE_A).await;
    let unknown = hello_as(&app, &a_session, 9_999_999_999, a, &NONCE_A).await;
    assert_eq!(foreign.status, 404);
    assert_eq!(format!("{}", foreign.body), format!("{}", unknown.body));
    // A source that is another user's device, or the pending device itself, is refused.
    let r = hello_as(&app, &a_session, b, bea_active, &NONCE_A).await;
    assert_eq!(r.status, 403, "{}", r.body);
    let b_session = session_for(&app, &ana, b);
    let r = hello_as(&app, &b_session, b, b, &NONCE_A).await;
    assert_eq!(r.status, 403, "{}", r.body);
    // A nonce of another length is refused.
    let r = hello_as(&app, &a_session, b, a, &[1u8; 15]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);
}

#[tokio::test]
async fn the_reveal_is_written_once_by_the_target_and_read_by_the_source() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    let thief = second_session(&app, &ana).await;

    // No reveal before a hello.
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 404);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    // The source asks while the reveal has not come: the hello stands and nothing is revealed.
    let r = get_reveal(&app, &a_session, b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body["nonce_b"].is_null(), "{}", r.body);
    assert_eq!(r.body["nonce_a"], STANDARD.encode(NONCE_A));

    // Only the target's session writes it.
    for who in [&a_session, &thief, &ana] {
        assert_eq!(reveal_as(&app, who, b, &NONCE_B).await.status, 404);
    }
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    // The same value again is a retry; another value is refused and does not replace it.
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    let r = reveal_as(&app, &b_session, b, &[0xC3; 16]).await;
    assert_eq!(r.status, 409, "{}", r.body);

    // Read by the session bound to the source of the hello only.
    let r = get_reveal(&app, &a_session, b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["nonce_b"], STANDARD.encode(NONCE_B));
    assert_eq!(r.body["nonce_a"], STANDARD.encode(NONCE_A));
    for who in [&b_session, &thief, &ana] {
        assert_eq!(get_reveal(&app, who, b).await.status, 404);
    }
}

#[tokio::test]
async fn a_reveal_answers_the_hello_it_names_and_no_other() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    // Another window of the source says hello again while B computes its digits for the first.
    assert_eq!(
        hello_as(&app, &a_session, b, a, &[0xD4; 16]).await.status,
        204
    );
    let r = reveal_for(&app, &b_session, b, &NONCE_B, &NONCE_A).await;
    assert_eq!(r.status, 409, "{}", r.body);
    let r = get_reveal(&app, &a_session, b).await;
    assert!(
        r.body["nonce_b"].is_null(),
        "nothing was stored: {}",
        r.body
    );
    assert_eq!(
        reveal_for(&app, &b_session, b, &NONCE_B, &[0xD4; 16])
            .await
            .status,
        204
    );
}

#[tokio::test]
async fn a_new_hello_replaces_the_old_one_before_a_reveal_and_expiry_ends_both() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);

    // A later hello replaces the earlier one while no reveal is stored.
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(
        hello_as(&app, &a_session, b, a, &[0xD4; 16]).await.status,
        204
    );
    let r = get_hello(&app, &b_session, b).await;
    assert_eq!(r.body["nonce_a"], STANDARD.encode([0xD4u8; 16]));
    assert_eq!(
        reveal_for(&app, &b_session, b, &NONCE_B, &[0xD4; 16])
            .await
            .status,
        204
    );

    exec(
        &app,
        "UPDATE link_sas SET expires_at = now() - interval '1 second'",
    )
    .await;
    assert_eq!(get_hello(&app, &b_session, b).await.status, 404);
    assert_eq!(
        reveal_for(&app, &b_session, b, &NONCE_B, &[0xD4; 16])
            .await
            .status,
        404
    );
    assert_eq!(get_reveal(&app, &a_session, b).await.status, 404);
}

#[tokio::test]
async fn removing_the_pending_device_removes_its_row() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 1);
    exec(&app, &format!("DELETE FROM devices WHERE id = {b}")).await;
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);
}

/// The certificate PUT of the old flow, with no comparison behind it (the review's MEDIUM 2).
async fn certify_with(app: &App, session: &User, user: &User, target: i64, key: &[u8]) -> Resp {
    let t = now_ms();
    let cert = sign(&user.seed, user.id, target, key, t, t + DAY_MS);
    put_certificate_as(app, session, target, 1, t, t + DAY_MS, &cert).await
}

#[tokio::test]
async fn a_pending_device_is_certified_by_another_only_after_the_comparison() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, b_key) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    let thief = second_session(&app, &ana).await;
    step_up(&app, &a_session).await;
    step_up(&app, &thief).await;

    // No hello, no comparison: neither the source's own session nor a stepped up cookie may.
    for who in [&a_session, &thief] {
        let r = certify_with(&app, who, &ana, b, &b_key).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_eq!(r.code(), "forbidden", "{}", r.body);
    }
    // A hello with no reveal is not a comparison either.
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    let r = certify_with(&app, &a_session, &ana, b, &b_key).await;
    assert_eq!(r.status, 403, "{}", r.body);
    // A reveal alone does not let a session that did not say hello certify.
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    let r = certify_with(&app, &thief, &ana, b, &b_key).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "forbidden", "{}", r.body);
    // An expired comparison is none.
    exec(
        &app,
        "UPDATE link_sas SET expires_at = now() - interval '1 second'",
    )
    .await;
    let r = certify_with(&app, &a_session, &ana, b, &b_key).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(
        scalar(
            &app,
            "SELECT count(*) FROM devices WHERE certified_at IS NOT NULL"
        )
        .await,
        1
    );
    // A fresh comparison from the source's own session lets that session certify.
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    let r = certify_with(&app, &thief, &ana, b, &b_key).await;
    assert_eq!(r.status, 403, "{}", r.body);
    let r = certify_with(&app, &a_session, &ana, b, &b_key).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn the_certificate_needs_no_comparison_where_the_holder_of_the_seed_is_the_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    // The first device of an account certifies itself from its own session (active_device does).
    let (a, a_key) = active_device(&app, &ana, "first").await;
    // A device certified already is renewed from another session with a step up, as the devices
    // page does after seven days.
    let other = second_session(&app, &ana).await;
    step_up(&app, &other).await;
    let r = certify_with(&app, &other, &ana, a, &a_key).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // A second device that holds the seed certifies itself from its own session.
    let (b, b_key) = pending(&app, &ana, "second").await;
    let r = certify_with(&app, &session_for(&app, &ana, b), &ana, b, &b_key).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

async fn delete_hello(app: &App, session: &User, target: i64) -> Resp {
    call(
        app,
        "DELETE",
        &format!("/devices/{target}/link-hello"),
        None,
        session,
    )
    .await
}

#[tokio::test]
async fn a_pending_device_takes_five_hellos_in_its_life() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    for round in 0..5u8 {
        let r = hello_as(&app, &a_session, b, a, &[round; 16]).await;
        assert_eq!(r.status, 204, "hello {round}: {}", r.body);
    }
    let r = hello_as(&app, &a_session, b, a, &[9; 16]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["reason"], "link_hellos");
    // Waiting never lifts the device's limit, so the answer names no wait.
    assert!(
        r.headers.get("retry-after").is_none(),
        "Retry-After {:?}",
        r.headers.get("retry-after")
    );
    // The refusal is not counted and the stored hello is the fifth.
    let r = get_hello(&app, &session_for(&app, &ana, b), b).await;
    assert_eq!(r.body["nonce_a"], STANDARD.encode([4u8; 16]));
}

#[tokio::test]
async fn an_account_takes_ten_hellos_an_hour() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let a_session = session_for(&app, &ana, a);
    let (b1, _) = pending(&app, &ana, "one").await;
    let (b2, _) = pending(&app, &ana, "two").await;
    let (b3, _) = pending(&app, &ana, "three").await;
    for target in [b1, b2] {
        for round in 0..5u8 {
            let r = hello_as(&app, &a_session, target, a, &[round; 16]).await;
            assert_eq!(r.status, 204, "{}", r.body);
        }
    }
    let r = hello_as(&app, &a_session, b3, a, &NONCE_A).await;
    assert_eq!(r.status, 429, "{}", r.body);
    // The account's limit has a reason of its own: removing the new device does not help, only
    // waiting does, and the answer says for how long (seconds until the oldest counted hello
    // leaves the hour).
    assert_eq!(r.body["error"]["extra"]["reason"], "link_hellos_account");
    let wait: i64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((3590..=3600).contains(&wait), "Retry-After {wait}");
    exec(
        &app,
        "UPDATE link_hello_log SET at = now() - interval '59 minutes' \
         WHERE ctid = (SELECT ctid FROM link_hello_log ORDER BY at LIMIT 1)",
    )
    .await;
    let r = hello_as(&app, &a_session, b3, a, &NONCE_A).await;
    assert_eq!(r.status, 429, "{}", r.body);
    let wait: i64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "Retry-After {wait}");
    // A device that is at its own limit too gets the account's answer: waiting is the only way
    // out while the account is limited, and removing the device would only cost a key change.
    let r = hello_as(&app, &a_session, b1, a, &NONCE_A).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["reason"], "link_hellos_account");
    // An hour later the account may say hello again.
    exec(
        &app,
        "UPDATE link_hello_log SET at = now() - interval '61 minutes'",
    )
    .await;
    assert_eq!(
        hello_as(&app, &a_session, b3, a, &NONCE_A).await.status,
        204
    );
}

#[tokio::test]
async fn a_stored_reveal_refuses_a_hello_of_another_device_and_the_source_may_replace_it() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (other, _) = active_device(&app, &ana, "other").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let other_session = session_for(&app, &ana, other);
    let b_session = session_for(&app, &ana, b);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    // Another certified device could otherwise wipe the value B revealed and stall the comparison.
    let r = hello_as(&app, &other_session, b, other, &[0xEE; 16]).await;
    assert_eq!(r.status, 409, "{}", r.body);
    let r = get_reveal(&app, &a_session, b).await;
    assert_eq!(r.body["nonce_b"], STANDARD.encode(NONCE_B));
    // The source itself starts again (a closed tab, a second window): its new hello replaces the
    // row and the reveal goes with it, so B must show a new code. It counts as a hello.
    assert_eq!(
        hello_as(&app, &a_session, b, a, &[0xEE; 16]).await.status,
        204
    );
    let r = get_reveal(&app, &a_session, b).await;
    assert!(r.body["nonce_b"].is_null(), "{}", r.body);
    assert_eq!(r.body["nonce_a"], STANDARD.encode([0xEEu8; 16]));
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT link_hellos::bigint FROM devices WHERE id = {b}")
        )
        .await,
        2
    );
    // The session of B clears the row, which is what a new code does, and a third session or the
    // unbound one cannot.
    for who in [&other_session, &ana] {
        assert_eq!(delete_hello(&app, who, b).await.status, 404);
    }
    assert_eq!(delete_hello(&app, &b_session, b).await.status, 204);
    assert_eq!(delete_hello(&app, &b_session, b).await.status, 204);
    assert_eq!(get_hello(&app, &b_session, b).await.status, 404);
    assert_eq!(get_reveal(&app, &a_session, b).await.status, 404);
    // B's clearing gives nothing back: a device that withholds its reveal cannot reset its count.
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT link_hellos::bigint FROM devices WHERE id = {b}")
        )
        .await,
        2
    );
    assert_eq!(
        hello_as(&app, &other_session, b, other, &NONCE_A)
            .await
            .status,
        204
    );
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    // An expired row does not hold the next hello either.
    exec(
        &app,
        "UPDATE link_sas SET expires_at = now() - interval '1 second'",
    )
    .await;
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
}

/// Hellos the pending device `target` has taken, and the lines of the account's hour.
async fn hellos_of(app: &App, target: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT link_hellos::bigint FROM devices WHERE id = {target}"),
    )
    .await
}

async fn log_lines(app: &App) -> i64 {
    scalar(app, "SELECT count(*) FROM link_hello_log").await
}

#[tokio::test]
async fn the_source_that_chooses_another_code_clears_its_row_and_gets_its_hello_back() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (other, _) = active_device(&app, &ana, "other").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let other_session = session_for(&app, &ana, other);
    // Nothing stored: the source has nothing to clear and is told as an unknown device is.
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 404);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(hellos_of(&app, b).await, 1);
    // A device that is not the source of the stored hello clears nothing.
    assert_eq!(delete_hello(&app, &other_session, b).await.status, 404);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 1);
    // The source's own session clears it while B revealed nothing, and the hello is given back, in
    // the device's count and in the account's hour.
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);
    assert_eq!(hellos_of(&app, b).await, 0);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_hello_log").await, 0);
}

#[tokio::test]
async fn a_refund_needs_a_live_row_without_a_reveal_and_stops_after_three() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    // After B revealed, the source clears the row and nothing is given back.
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(reveal_as(&app, &b_session, b, &NONCE_B).await.status, 204);
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);
    assert_eq!((hellos_of(&app, b).await, log_lines(&app).await), (1, 1));
    // An expired row is cleared and gives nothing back either.
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    exec(
        &app,
        "UPDATE link_sas SET expires_at = now() - interval '1 second'",
    )
    .await;
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    assert_eq!((hellos_of(&app, b).await, log_lines(&app).await), (2, 2));
    // Three refunds for the life of the device, then none: the count of hellos goes up for good.
    for round in 0..3u8 {
        assert_eq!(
            hello_as(&app, &a_session, b, a, &[round; 16]).await.status,
            204
        );
        assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
        assert_eq!(hellos_of(&app, b).await, 2, "refund {round}");
    }
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    assert_eq!(hellos_of(&app, b).await, 3);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    assert_eq!(hellos_of(&app, b).await, 4);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    assert_eq!(hellos_of(&app, b).await, 5);
    assert_eq!(delete_hello(&app, &a_session, b).await.status, 204);
    let r = hello_as(&app, &a_session, b, a, &NONCE_A).await;
    assert_eq!(r.status, 429, "{}", r.body);
}

#[tokio::test]
async fn a_hello_lives_five_minutes_and_the_gc_removes_the_expired_rows() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b1, _) = pending(&app, &ana, "one").await;
    let (b2, _) = pending(&app, &ana, "two").await;
    let a_session = session_for(&app, &ana, a);
    assert_eq!(
        hello_as(&app, &a_session, b1, a, &NONCE_A).await.status,
        204
    );
    assert_eq!(
        hello_as(&app, &a_session, b2, a, &NONCE_A).await.status,
        204
    );
    let minutes = scalar(
        &app,
        "SELECT round(extract(epoch FROM (min(expires_at) - now())) / 60)::bigint FROM link_sas",
    )
    .await;
    assert_eq!(minutes, 5);
    exec(
        &app,
        &format!("UPDATE link_sas SET expires_at = now() - interval '1 second' WHERE target_device_id = {b1}"),
    )
    .await;
    run_gc(&app).await;
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 1);
    assert_eq!(
        scalar(&app, "SELECT target_device_id FROM link_sas").await,
        b2
    );
}

#[tokio::test]
async fn the_hello_carries_the_commitment_of_the_code_and_b_reads_it_back() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (a, _) = active_device(&app, &ana, "old").await;
    let (b, _) = pending(&app, &ana, "new").await;
    let a_session = session_for(&app, &ana, a);
    let b_session = session_for(&app, &ana, b);
    let target = format!("/devices/{b}/link-hello");
    // A hello without the commitment, or with one of another length, is refused.
    let good = json!({
        "source_device_id": a.to_string(),
        "nonce_a": STANDARD.encode(NONCE_A),
        "c": STANDARD.encode(COMMIT),
    });
    for (bad, status) in [
        (None, 400),
        (Some(json!(STANDARD.encode([1u8; 15]))), 422),
        (Some(json!(7)), 400),
    ] {
        let mut body = good.clone();
        match bad {
            Some(c) => body["c"] = c,
            None => {
                body.as_object_mut().unwrap().remove("c");
            }
        }
        let r = call(&app, "PUT", &target, Some(body), &a_session).await;
        assert_eq!(r.status, status, "{}", r.body);
    }
    assert_eq!(scalar(&app, "SELECT count(*) FROM link_sas").await, 0);
    assert_eq!(hello_as(&app, &a_session, b, a, &NONCE_A).await.status, 204);
    let r = get_hello(&app, &b_session, b).await;
    assert_eq!(r.body["c"], STANDARD.encode(COMMIT));
}
