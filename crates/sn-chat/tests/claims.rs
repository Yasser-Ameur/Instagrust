#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The claim of a pending add, the commit that declares it, and the rejoin of a
//! device that cannot process the group (DESIGN 4.10.4 step 6, 4.10.5, 4.10.6, ADR-55).

mod common;

use common::msg::*;
use common::*;
use serde_json::json;

async fn packages(app: &App, device: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT count(*) FROM key_packages WHERE device_id = {device}"),
    )
    .await
}

/// A group of two users, the first with two devices, and a new certified device of the second
/// whose pending add is open: (users, devices, conversation, the new device).
async fn with_open_add(app: &App) -> (Vec<User>, Vec<Vec<i64>>, i64, i64) {
    let (users, devices, cid) = group_of_users(app, &[2, 1]).await;
    // The certification events of the devices made so far are told now and then forgotten: only
    // the new device's add is open.
    app.deliver().await;
    exec(app, "DELETE FROM pending_device_adds").await;
    let b1 = active_device(app, &users[1], "newest").await;
    app.deliver().await;
    assert_eq!(adds(app, cid).await, vec![(b1, None, false)]);
    stock_packages(app, &users[1], b1, 6).await;
    (users, devices, cid, b1)
}

#[tokio::test]
async fn pending_add_single_claim() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid, b1) = with_open_add(&app).await;
    let (a, b) = (&users[0], &users[1]);
    let (a0, a1) = (devices[0][0], devices[0][1]);
    let stock = packages(&app, b1).await;

    // Both devices list the add.
    for d in [a0, a1] {
        let r = pending_adds_of(&app, a, d).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(
            r.body,
            json!([{"conversation_id": cid.to_string(), "device_id": b1.to_string(),
                    "user_id": b.id.to_string(), "readd": false, "claimed_by": null}])
        );
    }
    // Two devices claim at once: one wins.
    let (x, y) = tokio::join!(
        claim_add(&app, a, cid, a0, b1),
        claim_add(&app, a, cid, a1, b1)
    );
    let (won, lost, winner, loser) = if x.status == 200 {
        (&x, &y, a0, a1)
    } else {
        (&y, &x, a1, a0)
    };
    assert_eq!(won.status, 200, "{} / {}", x.body, y.body);
    assert_eq!(
        (lost.status, lost.code()),
        (409, "conflict"),
        "{}",
        lost.body
    );
    assert_eq!(won.body["readd"], false);
    assert_eq!(won.body["directory"]["user_id"], b.id.to_string());
    assert!(
        won.body["directory"]["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"].as_str() == Some(b1.to_string().as_str()))
    );
    assert!(
        won.body["key_package"]
            .as_str()
            .is_some_and(|k| !k.is_empty())
    );
    assert_eq!(
        packages(&app, b1).await,
        stock - 1,
        "one add burns one key package"
    );
    let (holder, secs): (i64, f64) = sqlx::query_as(
        "SELECT claimed_by, extract(epoch FROM claimed_until - now())::float8 \
         FROM pending_device_adds WHERE conversation_id = $1 AND device_id = $2",
    )
    .bind(cid)
    .bind(b1)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(holder, winner);
    assert!(
        (50.0..=61.0).contains(&secs),
        "the claim holds for 60 s, not {secs}"
    );

    // The holder cannot take a second package while its claim runs, and the other waits.
    let again = claim_add(&app, a, cid, winner, b1).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(packages(&app, b1).await, stock - 1);
    // The listing shows the other device nothing, the holder its own claim.
    assert_eq!(pending_adds_of(&app, a, loser).await.body, json!([]));
    assert_eq!(
        pending_adds_of(&app, a, winner).await.body[0]["claimed_by"],
        winner.to_string()
    );

    // The claim runs out: the other device may claim, and takes another package.
    exec(&app, &format!("UPDATE pending_device_adds SET claimed_until = now() - interval '1 second' WHERE conversation_id = {cid}")).await;
    let r = claim_add(&app, a, cid, loser, b1).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(packages(&app, b1).await, stock - 2);
    let holder: i64 = scalar(
        &app,
        &format!("SELECT claimed_by FROM pending_device_adds WHERE conversation_id = {cid}"),
    )
    .await;
    assert_eq!(holder, loser);

    // A pre-claimed add (a member added by a device) is held for ten minutes against the others.
    let (c, cd) = user_with(&app, "cat", 1).await;
    mutual(&app, &c, a).await;
    mutual(&app, &c, b).await;
    assert_eq!(add_members(&app, a, cid, a0, &[&c]).await.status, 204);
    stock_packages(&app, &c, cd[0], 2).await;
    let r = claim_add(&app, a, cid, a1, cd[0]).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    exec(&app, &format!("UPDATE pending_device_adds SET claimed_until = now() - interval '1 second' WHERE conversation_id = {cid} AND device_id = {}", cd[0])).await;
    assert_eq!(claim_add(&app, a, cid, a1, cd[0]).await.status, 200);

    // Refusals look alike: a user outside the conversation, a device that is not theirs, a
    // device with no add, a conversation that does not exist.
    let (outsider, od) = user_with(&app, "out", 1).await;
    let nothing = claim_add(&app, &outsider, cid + 99_999, od[0], b1).await;
    assert_eq!(nothing.status, 404);
    for r in [
        claim_add(&app, &outsider, cid, od[0], b1).await,
        claim_add(&app, a, cid, od[0], b1).await,
        claim_add(&app, a, cid, a0, a1).await,
        claim_add(&app, a, cid, a0, 987_654_321).await,
        claim_add(&app, b, cid, a0, b1).await,
    ] {
        assert_eq!((r.status, &r.body), (404, &nothing.body), "{}", r.body);
    }
    // A device with no key package cannot be claimed: nothing is held for it.
    let d = active_device(&app, b, "empty").await;
    app.deliver().await;
    let r = claim_add(&app, a, cid, a0, d).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(scalar(&app, &format!("SELECT count(*) FROM pending_device_adds WHERE device_id = {d} AND claimed_by IS NOT NULL")).await, 0);
}

#[tokio::test]
async fn declared_add_needs_held_pending_add() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid, b1) = with_open_add(&app).await;
    let a = &users[0];
    let (a0, a1) = (devices[0][0], devices[0][1]);
    let epoch = epoch_of(&app, cid).await;
    let next = next_seq_of(&app, cid).await;
    let unchanged = |what: &'static str| {
        let app = &app;
        async move {
            assert_eq!(epoch_of(app, cid).await, epoch, "{what}");
            assert_eq!(next_seq_of(app, cid).await, next, "{what}");
            assert!(leaves(app, cid).await.iter().all(|l| l.0 != b1), "{what}");
            assert_eq!(
                scalar(
                    app,
                    &format!("SELECT count(*) FROM chat_welcomes WHERE device_id = {b1}")
                )
                .await,
                0,
                "{what}"
            );
        }
    };

    // No claim at all.
    let r = commit(&app, a, cid, a0, &[b1], &[]).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    unchanged("no claim").await;
    // Held by another device.
    assert_eq!(claim_add(&app, a, cid, a1, b1).await.status, 200);
    let r = commit(&app, a, cid, a0, &[b1], &[]).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    unchanged("held by another device").await;
    // Held by the sender, the claim run out.
    exec(&app, &format!("UPDATE pending_device_adds SET claimed_until = now() - interval '1 second' WHERE conversation_id = {cid}")).await;
    let r = commit(&app, a, cid, a1, &[b1], &[]).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    unchanged("an expired claim").await;
    // Structure: adds without a welcome, a welcome without adds, a device already a leaf, more
    // than 64 adds, a device that has no pending add at all.
    assert_eq!(claim_add(&app, a, cid, a1, b1).await.status, 200);
    let group = group_of(&app, cid).await;
    let m = private_message(&group, u64::try_from(epoch).unwrap(), 3, 100);
    let r = send_bytes(&app, a, cid, a1, &m, Some((&[b1], &[])), None).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = send_bytes(
        &app,
        a,
        cid,
        a1,
        &m,
        Some((&[], &[])),
        Some(&welcome_bytes(50)),
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = send_bytes(
        &app,
        a,
        cid,
        a1,
        &m,
        Some((&[b1], &[])),
        Some(&[1, 2, 3, 4, 5, 6]),
    )
    .await;
    assert_eq!(r.status, 422, "a welcome that is not a Welcome: {}", r.body);
    let r = commit(&app, a, cid, a1, &[a0], &[]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let many: Vec<i64> = (1..=65).map(|n| 5_000_000 + n).collect();
    let r = commit(&app, a, cid, a1, &many, &[]).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = commit(&app, a, cid, a1, &[987_654_321], &[]).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    unchanged("structure").await;

    // Held by the sender and unexpired: accepted, and the add and its welcome are recorded.
    let r = commit(&app, a, cid, a1, &[b1], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(adds(&app, cid).await.is_empty(), "the pending add is spent");
    assert_eq!(
        leaves(&app, cid).await.iter().find(|l| l.0 == b1).copied(),
        Some((b1, false, next + 1, 0))
    );
    assert_eq!(epoch_of(&app, cid).await, epoch + 1);
    let w = welcomes_of(&app, &users[1], b1).await;
    assert_eq!(w.body.as_array().unwrap().len(), 1);
    assert_eq!(w.body[0]["added"], json!([b1.to_string()]));
    // The envelope carries what was declared.
    let e = fetch_after(&app, a, cid, a1, next - 1).await;
    assert_eq!(
        e.body["items"][0]["declared"],
        json!({"adds": [b1.to_string()], "removes": []})
    );
    assert_eq!(e.body["items"][0]["content_type"], "commit");
}

#[tokio::test]
async fn a_device_that_left_its_user_is_not_added() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid, b1) = with_open_add(&app).await;
    let a = &users[0];
    let a0 = devices[0][0];
    assert_eq!(claim_add(&app, a, cid, a0, b1).await.status, 200);
    // The device is revoked between its claim and the commit: the add is refused.
    assert_eq!(revoke(&app, &users[1], b1).await.status, 204);
    let r = commit(&app, a, cid, a0, &[b1], &[]).await;
    assert!(r.status == 409 || r.status == 404, "{}", r.body);
    assert!(leaves(&app, cid).await.iter().all(|l| l.0 != b1));
}

#[tokio::test]
async fn rejoin_restores_delivery() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    assert_eq!(send_app(&app, &a, cid, a0).await.body["seq"], 2);
    stock_packages(&app, &b, b0, 3).await;
    // A removal recorded for the device is replaced by the readd.
    exec(&app, &format!("INSERT INTO pending_removals (conversation_id, device_id, reason) VALUES ({cid}, {b0}, 1)")).await;

    let r = rejoin(&app, &b, cid, b0).await;
    assert_eq!(r.status, 202, "{}", r.body);
    // The row stays and says the device is stale; the add is a readd; the removal is gone.
    assert!(
        leaves(&app, cid)
            .await
            .iter()
            .find(|l| l.0 == b0)
            .unwrap()
            .1
    );
    assert_eq!(adds(&app, cid).await, vec![(b0, None, true)]);
    assert!(removals(&app, cid).await.is_empty());
    assert_eq!(
        rejoin(&app, &b, cid, b0).await.status,
        202,
        "a repeat is the same"
    );
    assert_eq!(adds(&app, cid).await.len(), 1);
    // A stale device is not delivered to, may not send and may not claim.
    assert_eq!(fetch_after(&app, &b, cid, b0, 0).await.status, 404);
    assert_eq!(send_app(&app, &b, cid, b0).await.status, 404);
    assert_eq!(ack_to(&app, &b, cid, b0, 1).await.status, 404);
    // Messages sent meanwhile are not for it.
    let missed = send_app(&app, &a, cid, a0).await.body["seq"]
        .as_i64()
        .unwrap();
    // The other member device sees the readd, claims it and commits both lists.
    let listed = pending_adds_of(&app, &a, a0).await;
    assert_eq!(listed.body[0]["readd"], true);
    let c = claim_add(&app, &a, cid, a0, b0).await;
    assert_eq!(c.status, 200, "{}", c.body);
    assert_eq!(c.body["readd"], true);
    let commit_seq = next_seq_of(&app, cid).await;
    let r = commit(&app, &a, cid, a0, &[b0], &[b0]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["seq"], commit_seq);
    // Not stale any more, from the commit on, with everything before it counted as acknowledged.
    assert_eq!(
        leaves(&app, cid).await.iter().find(|l| l.0 == b0).copied(),
        Some((b0, false, commit_seq + 1, commit_seq))
    );
    assert!(adds(&app, cid).await.is_empty());
    let w = welcomes_of(&app, &b, b0).await;
    // The first welcome of the device is still waiting; the newest is for the re-add.
    let newest = w.body.as_array().unwrap().last().unwrap().clone();
    assert_eq!(newest["epoch"], epoch_of(&app, cid).await);
    assert_eq!(newest["added"], json!([b0.to_string()]));
    assert_eq!(newest["roster"], json!([a0.to_string(), b0.to_string()]));
    // Delivery is back, from the commit on.
    let after = send_app(&app, &a, cid, a0).await.body["seq"]
        .as_i64()
        .unwrap();
    assert_eq!(seqs_for(&app, &b, cid, b0, 0).await, vec![after]);
    assert!(after > missed);
    assert_eq!(send_app(&app, &b, cid, b0).await.status, 201);

    // Refusals: not a member, a device that is not a leaf, a device of someone else.
    let (o, od) = user_with(&app, "out", 1).await;
    let nothing = rejoin(&app, &o, cid + 77_777, od[0]).await;
    assert_eq!(nothing.status, 404);
    for r in [
        rejoin(&app, &o, cid, od[0]).await,
        rejoin(&app, &a, cid, b0).await,
        {
            let fresh = active_device(&app, &b, "unlisted").await;
            rejoin(&app, &b, cid, fresh).await
        },
    ] {
        assert_eq!((r.status, &r.body), (404, &nothing.body), "{}", r.body);
    }
}
