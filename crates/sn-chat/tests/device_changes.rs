#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! What chat does when sn-devices certifies, revokes or resets: pending adds and removals, kept
//! in step by the hook and by the `chat.reconcile` job when the hook was lost.

mod common;

use common::*;
use serde_json::json;

async fn user_with(app: &App, name: &str, n: usize) -> (User, Vec<i64>) {
    let user = seed(app, name).await;
    let mut devices = Vec::new();
    for i in 0..n {
        devices.push(active_device(app, &user, &format!("{name}-{i}")).await);
    }
    (user, devices)
}

/// (conversation, device, claimed_by, readd) of every pending add, by conversation and device.
async fn adds(app: &App) -> Vec<(i64, i64, Option<i64>, bool)> {
    sqlx::query_as(
        "SELECT conversation_id, device_id, claimed_by, readd FROM pending_device_adds \
         ORDER BY conversation_id, device_id",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

/// (conversation, device, reason) of every pending removal.
async fn removals(app: &App) -> Vec<(i64, i64, i16)> {
    sqlx::query_as(
        "SELECT conversation_id, device_id, reason FROM pending_removals \
         ORDER BY conversation_id, device_id",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

async fn act(app: &App, who: &User, conversation: i64, action: &str) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/{action}"),
        json!({}),
    )
    .await
}

/// Clears the pending adds the creates made, so a test sees only what a device change adds.
async fn forget_adds(app: &App) {
    exec(app, "DELETE FROM pending_device_adds").await;
}

#[tokio::test]
async fn device_certified_creates_pending_adds() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    // c1 accepted direct, c2 a request ana has not answered, c3 a group, c4 left, c5 declined.
    let c1 = created(&app, &ana, a[0], &[&bob], true).await;
    let (dan, d) = user_with(&app, "dan", 1).await;
    let c2 = created(&app, &dan, d[0], &[&ana], true).await;
    let c3 = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    let c4 = created(&app, &bob, b[0], &[&ana, &cara], false).await;
    assert_eq!(act(&app, &ana, c4, "leave").await.status, 204);
    let c5 = created(&app, &dan, d[0], &[&ana], false).await;
    assert_eq!(act(&app, &ana, c5, "decline").await.status, 204);
    forget_adds(&app).await;
    app.changes.lock().unwrap().clear();

    let fresh = active_device(&app, &ana, "ana-new").await;
    app.deliver().await;
    let want: Vec<(i64, i64, Option<i64>, bool)> = [c1, c2, c3]
        .iter()
        .map(|c| (*c, fresh, None, false))
        .collect();
    assert_eq!(adds(&app).await, want);
    assert_eq!(
        scalar(
            &app,
            "SELECT count(*) FROM pending_device_adds WHERE claimed_until IS NOT NULL"
        )
        .await,
        0,
        "unclaimed until a member device claims it"
    );

    // Telling chat again changes nothing.
    app.chat
        .on_device_change(sn_devices::DeviceChange::Certified {
            user_id: ana.id(),
            device_id: sn_core::Id::from_i64(fresh),
        })
        .await
        .unwrap();
    assert_eq!(adds(&app).await, want);
}

/// A device whose certificate fails verification is never added, and a pending add whose device
/// stops verifying is dropped.
#[tokio::test]
async fn device_failing_verification_not_added() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let c1 = created(&app, &ana, a[0], &[&bob], true).await;
    join_device(&app, c1, b[0], 2).await;
    forget_adds(&app).await;
    app.changes.lock().unwrap().clear();

    // A row behind the server's back: certified, but the signature is not the identity's.
    let ghost = active_device(&app, &ana, "ghost").await;
    exec(
        &app,
        &format!(
            "UPDATE devices SET certificate = decode(repeat('00', 64), 'hex') WHERE id = {ghost}"
        ),
    )
    .await;
    app.deliver().await;
    assert_eq!(adds(&app).await, vec![], "the ghost is not added");
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app).await, vec![], "nor does the reconcile add it");

    // A good device gets its add, then stops verifying: the next reconcile drops the add.
    let good = active_device(&app, &ana, "good").await;
    app.deliver().await;
    assert_eq!(adds(&app).await, vec![(c1, good, None, false)]);
    exec(
        &app,
        &format!(
            "UPDATE devices SET certificate = decode(repeat('00', 64), 'hex') WHERE id = {good}"
        ),
    )
    .await;
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app).await, vec![]);
}

#[tokio::test]
async fn device_revoked_creates_pending_removals() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 3).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    for u in [&bob, &cara] {
        mutual(&app, &ana, u).await;
    }
    let c1 = created(&app, &ana, a[0], &[&bob], true).await;
    let c2 = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    // a[1] is a leaf of both; a[2] is only a pending add; a[0] and b[0] stay.
    for conversation in [c1, c2] {
        join_device(&app, conversation, a[1], 2).await;
        join_device(&app, conversation, b[0], 2).await;
    }
    // A conversation a[1] created holds claims in its name.
    let c3 = created(&app, &ana, a[1], &[&cara], false).await;
    app.changes.lock().unwrap().clear();

    let r = revoke(&app, &ana, a[1]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    app.deliver().await;
    assert_eq!(
        removals(&app).await,
        vec![(c1, a[1], 1), (c2, a[1], 1), (c3, a[1], 1)]
    );
    // The claims it held are released, and the pending adds that named it as the device to add
    // are gone; the others are untouched.
    let claimed_by_it: i64 = scalar(
        &app,
        &format!(
            "SELECT count(*) FROM pending_device_adds WHERE claimed_by = {}",
            a[1]
        ),
    )
    .await;
    assert_eq!(claimed_by_it, 0);
    let after = adds(&app).await;
    assert!(
        after
            .iter()
            .any(|(c, d, by, _)| *c == c3 && *d != a[1] && by.is_none())
    );
    assert!(after.iter().all(|(_, d, _, _)| *d != a[1]));

    // A device that is only a pending add has nothing to remove: its add is dropped.
    let r = revoke(&app, &ana, a[2]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    app.deliver().await;
    assert_eq!(removals(&app).await.len(), 3);
    assert!(adds(&app).await.iter().all(|(_, d, _, _)| *d != a[2]));
    // Idempotent.
    app.chat
        .on_device_change(sn_devices::DeviceChange::Revoked {
            user_id: ana.id(),
            device_id: sn_core::Id::from_i64(a[1]),
        })
        .await
        .unwrap();
    assert_eq!(removals(&app).await.len(), 3);
}

/// A reset revokes every device; the conversations get pending removals with reason 5.
#[tokio::test]
async fn identity_reset_creates_pending_removals() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed_aged(&app, "ana", 25).await;
    let a0 = active_device(&app, &ana, "a0").await;
    let a1 = active_device(&app, &ana, "a1").await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let c1 = created(&app, &ana, a0, &[&bob], true).await;
    join_device(&app, c1, a1, 2).await;
    join_device(&app, c1, b[0], 2).await;
    app.changes.lock().unwrap().clear();

    step_up(&app, &ana).await;
    let (_, upload) = new_identity_upload();
    let body = reset_body(&app, &ana, upload, None).await;
    let r = call(&app, "POST", "/me/identity/reset", Some(body), &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    app.deliver().await;
    assert_eq!(removals(&app).await, vec![(c1, a0, 5), (c1, a1, 5)]);
    // Bob's device is untouched.
    assert!(removals(&app).await.iter().all(|(_, d, _)| *d != b[0]));
    assert_eq!(adds(&app).await, vec![]);
}

/// The hook is in memory: a crash between a commit and the hook loses it, and the job finds the
/// same rows from the device table.
#[tokio::test]
async fn chat_reconcile_recovers_lost_hook() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let bob = seed_aged(&app, "bob", 25).await;
    let b0 = active_device(&app, &bob, "b0").await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    let c1 = created(&app, &ana, a[0], &[&bob], true).await;
    let c2 = created(&app, &ana, a[0], &[&cara], false).await;
    join_device(&app, c1, a[1], 2).await;
    join_device(&app, c1, b0, 2).await;
    join_device(&app, c2, a[1], 2).await;
    join_device(&app, c2, c[0], 2).await;
    forget_adds(&app).await;

    // Three commits whose hook never ran: a revocation, a certification and a reset.
    let fresh = active_device(&app, &ana, "fresh").await;
    assert_eq!(revoke(&app, &ana, a[1]).await.status, 204);
    step_up(&app, &bob).await;
    let (_, upload) = new_identity_upload();
    let body = reset_body(&app, &bob, upload, None).await;
    assert_eq!(
        call(&app, "POST", "/me/identity/reset", Some(body), &bob)
            .await
            .status,
        204
    );
    app.changes.lock().unwrap().clear();
    assert_eq!(removals(&app).await, vec![]);

    app.run_job("chat.reconcile").await;
    assert_eq!(
        removals(&app).await,
        vec![(c1, a[1], 1), (c1, b0, 5), (c2, a[1], 1)]
    );
    // The new device is a pending add in the conversations of its user, unclaimed; no add for
    // the device that is a leaf already or the revoked ones.
    assert_eq!(
        adds(&app).await,
        vec![(c1, fresh, None, false), (c2, fresh, None, false)]
    );
    // A second run finds nothing to do.
    let (removed, added) = (removals(&app).await, adds(&app).await);
    app.run_job("chat.reconcile").await;
    assert_eq!(removals(&app).await, removed);
    assert_eq!(adds(&app).await, added);
}
