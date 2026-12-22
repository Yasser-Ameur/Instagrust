#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The claim of one pending add: one pending add takes at most two
//! key packages in its life, and a caller who is not an accepted member of the conversation
//! learns nothing about the device they name.

mod common;

use common::msg::*;
use common::*;

async fn packages(app: &App, device: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT count(*) FROM key_packages WHERE device_id = {device}"),
    )
    .await
}

async fn expire_claims(app: &App, cid: i64) {
    exec(
        app,
        &format!(
            "UPDATE pending_device_adds SET claimed_until = now() - interval '1 second' \
             WHERE conversation_id = {cid}"
        ),
    )
    .await;
}

async fn claim_count(app: &App, cid: i64, device: i64) -> i64 {
    scalar(
        app,
        &format!(
            "SELECT claims::bigint FROM pending_device_adds WHERE conversation_id = {cid} \
             AND device_id = {device}"
        ),
    )
    .await
}

/// A direct pair and a second, certified device of the second user with an open pending add and
/// packages in stock: (a, a0, b, b0, b1, conversation).
async fn open_add(app: &App) -> (User, i64, User, i64, i64, i64) {
    let (a, a0, b, b0, cid) = direct_pair(app).await;
    // The certifications of the pair's own devices are told to chat now, and their adds, which
    // the commit already spent, are dropped: only the new device's add is the scene.
    app.deliver().await;
    exec(
        app,
        &format!("DELETE FROM pending_device_adds WHERE conversation_id = {cid}"),
    )
    .await;
    let b1 = active_device(app, &b, "second").await;
    app.deliver().await;
    stock_packages(app, &b, b1, 10).await;
    assert_eq!(adds(app, cid).await, vec![(b1, None, false)]);
    (a, a0, b, b0, b1, cid)
}

#[tokio::test]
async fn a_pending_add_takes_at_most_two_key_packages() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, _b, _b0, b1, cid) = open_add(&app).await;
    assert_eq!(packages(&app, b1).await, 10);

    // The claim runs out twice without a commit: each took one package.
    for n in 1..=2 {
        let r = claim_add(&app, &a, cid, a0, b1).await;
        assert_eq!(r.status, 200, "claim {n}: {}", r.body);
        assert_eq!(packages(&app, b1).await, 10 - n);
        expire_claims(&app, cid).await;
    }
    // The third claim of the same row answers 409 and takes nothing.
    let r = claim_add(&app, &a, cid, a0, b1).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    assert_eq!(packages(&app, b1).await, 8);
    assert_eq!(claim_count(&app, cid, b1).await, 2);
    // Again, and from the other direction: still nothing.
    let r = claim_add(&app, &a, cid, a0, b1).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(packages(&app, b1).await, 8);

    // Only a recreated row starts again: reconcile recreates a missing row, it never resets one
    // that is there.
    app.run_job("chat.reconcile").await;
    assert_eq!(claim_count(&app, cid, b1).await, 2);
    let r = claim_add(&app, &a, cid, a0, b1).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(packages(&app, b1).await, 8);
    exec(
        &app,
        &format!("DELETE FROM pending_device_adds WHERE conversation_id = {cid}"),
    )
    .await;
    app.run_job("chat.reconcile").await;
    assert_eq!(claim_count(&app, cid, b1).await, 0);
    let r = claim_add(&app, &a, cid, a0, b1).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(packages(&app, b1).await, 7);
}

#[tokio::test]
async fn a_claim_that_commits_spends_the_row_and_one_package() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, _b, _b0, b1, cid) = open_add(&app).await;
    let r = claim_add(&app, &a, cid, a0, b1).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = commit(&app, &a, cid, a0, &[b1], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(adds(&app, cid).await.is_empty());
    assert_eq!(packages(&app, b1).await, 9);
}

#[tokio::test]
async fn a_claim_by_a_non_member_is_the_one_404() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (_a, _a0, b, _b0, b1, cid) = open_add(&app).await;
    // An uncertified device of the same user: it exists, and the directory does not list it.
    let (_, public) = device_key();
    let pending = register(&app, &b, "pending", &public).await;
    let pending: i64 = pending.body["id"].as_str().unwrap().parse().unwrap();
    let (outsider, od) = user_with(&app, "out", 1).await;
    let nothing = claim_add(&app, &outsider, cid + 424_242, od[0], 987_654_321).await;
    assert_eq!(nothing.status, 404);
    // Whatever the target is, the non member hears the same.
    for (target, label) in [
        (b1, "a device with an open add"),
        (pending, "a device the directory does not list"),
        (od[0], "their own device"),
        (987_654_321, "a device that does not exist"),
    ] {
        let r = claim_add(&app, &outsider, cid, od[0], target).await;
        assert_eq!(r.status, 404, "{label}: {}", r.body);
        assert_eq!(r.body, nothing.body, "{label}");
    }
    assert_eq!(packages(&app, b1).await, 10);
    assert_eq!(claim_count(&app, cid, b1).await, 0);
}
