#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! A purge or `devices.gc` deletes the leaf row of a device
//! that the MLS tree still holds. The pending removal that names it is the server's record of that
//! leaf, so the removal commit is accepted, sends resume, and a Welcome counts the leaf.

mod common;

use common::msg::*;
use common::*;
use serde_json::json;

/// The real order of DESIGN 6.2 for a user: pending deletion, chat, the devices, the `users` row.
async fn purge(app: &App, user: &User) {
    exec(
        app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", user.id),
    )
    .await;
    app.chat.purge_user(user.id()).await.unwrap();
    app.devices.purge_user(user.id()).await.unwrap();
    exec(app, &format!("DELETE FROM users WHERE id = {}", user.id)).await;
}

#[tokio::test]
async fn a_removal_after_a_purge_is_accepted_and_unblocks_sends() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    assert_eq!(send_app(&app, b, cid, b0).await.status, 201);

    purge(&app, a).await;
    // The leaf row went with the device and the pending removal stayed: the MLS tree still holds
    // the leaf, and every send is held back until a member removes it.
    assert_eq!(removals(&app, cid).await, vec![(a0, 2)]);
    assert!(leaves(&app, cid).await.iter().all(|l| l.0 != a0));
    for (who, device) in [(b, b0), (c, c0)] {
        let r = send_app(&app, who, cid, device).await;
        assert_eq!((r.status, r.code()), (409, "removal_pending"), "{}", r.body);
        assert_eq!(
            r.body["error"]["extra"]["pending_removals"],
            json!([a0.to_string()])
        );
    }

    // A member commits the removal of a leaf that has only the pending removal.
    let epoch = epoch_of(&app, cid).await;
    let r = commit(&app, b, cid, b0, &[], &[a0]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(epoch_of(&app, cid).await, epoch + 1);
    assert!(removals(&app, cid).await.is_empty());
    assert_eq!(send_app(&app, b, cid, b0).await.status, 201);
    assert_eq!(send_app(&app, c, cid, c0).await.status, 201);
}

#[tokio::test]
async fn a_removal_after_a_devices_gc_delete_is_accepted_and_unblocks_sends() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 2, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b1, c0) = (devices[0][0], devices[1][1], devices[2][0]);
    assert_eq!(revoke(&app, b, b1).await.status, 204);
    app.device_sessions.lock().unwrap().remove(&b1);
    app.deliver().await;
    assert_eq!(removals(&app, cid).await, vec![(b1, 1)]);
    // What `devices.gc` does to a device revoked more than 30 days ago.
    exec(&app, &format!("DELETE FROM devices WHERE id = {b1}")).await;
    assert!(leaves(&app, cid).await.iter().all(|l| l.0 != b1));
    assert_eq!(removals(&app, cid).await, vec![(b1, 1)]);
    let r = send_app(&app, c, cid, c0).await;
    assert_eq!((r.status, r.code()), (409, "removal_pending"), "{}", r.body);

    let r = commit(&app, a, cid, a0, &[], &[b1]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(removals(&app, cid).await.is_empty());
    assert_eq!(send_app(&app, a, cid, a0).await.status, 201);
    assert_eq!(send_app(&app, c, cid, c0).await.status, 201);
}

#[tokio::test]
async fn a_removal_nobody_recorded_and_no_leaf_holds_is_still_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1]).await;
    let (a, a0) = (&users[0], devices[0][0]);
    let before = epoch_of(&app, cid).await;
    let r = commit(&app, a, cid, a0, &[], &[987_654_321]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(epoch_of(&app, cid).await, before);
}

#[tokio::test]
async fn the_roster_counts_leaves_that_only_a_pending_removal_records() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    let (d, dd) = user_with(&app, "dora", 1).await;
    for other in [a, b, c] {
        mutual(&app, &d, other).await;
    }
    purge(&app, a).await;
    assert!(leaves(&app, cid).await.iter().all(|l| l.0 != a0));

    // Dora joins while the removal of the purged leaf waits: the tree still holds it, so the
    // joiner's roster must hold it too or every joiner refuses the Welcome.
    let r = add_members(&app, b, cid, b0, &[&d]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let r = commit(&app, b, cid, b0, &[dd[0]], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let w = welcomes_of(&app, &d, dd[0]).await;
    assert_eq!(w.status, 200, "{}", w.body);
    let mut want = [a0, b0, c0, dd[0]];
    want.sort_unstable();
    assert_eq!(
        w.body[0]["roster"],
        json!(want.iter().map(i64::to_string).collect::<Vec<_>>())
    );
    assert_eq!(w.body[0]["added"], json!([dd[0].to_string()]));

    // One commit that removes the purged leaf and adds another device leaves it out of the
    // roster, since the commit took it out of the tree.
    let (e, ed) = user_with(&app, "emil", 1).await;
    for other in [b, c, &d] {
        mutual(&app, &e, other).await;
    }
    let r = add_members(&app, b, cid, b0, &[&e]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let r = commit(&app, b, cid, b0, &[ed[0]], &[a0]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let w = welcomes_of(&app, &e, ed[0]).await;
    let mut want = [b0, c0, dd[0], ed[0]];
    want.sort_unstable();
    assert_eq!(
        w.body[0]["roster"],
        json!(want.iter().map(i64::to_string).collect::<Vec<_>>())
    );
}
