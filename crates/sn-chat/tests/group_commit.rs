#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! A commit comes only from an accepted member, and a group
//! that one fake commit wedged is recovered by its admin through `POST .../reopen`, as a direct
//! conversation already is.

mod common;

use common::msg::*;
use common::*;
use serde_json::json;

const ROUNDS: usize = 200;

#[tokio::test]
async fn a_requested_member_cannot_commit() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 1).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    // Ann follows Ben and he does not follow her: he is a requested member.
    follow(&app, &a, &b).await;
    let cid = created(&app, &a, ad[0], &[&b], false).await;
    assert_eq!(member_state(&app, cid, &b).await, Some(0));
    join_device(&app, cid, bd[0], 2).await;
    let epoch = epoch_of(&app, cid).await;
    let next = next_seq_of(&app, cid).await;

    // A commit of any kind: one that declares nothing, one that declares a removal.
    for removes in [&[][..], &[ad[0]][..]] {
        let r = commit(&app, &b, cid, bd[0], &[], removes).await;
        assert_eq!((r.status, r.code()), (403, "forbidden"), "{}", r.body);
    }
    assert_eq!(epoch_of(&app, cid).await, epoch);
    assert_eq!(next_seq_of(&app, cid).await, next);

    // Once he accepts, his commit is taken.
    assert_eq!(act(&app, &b, cid, "accept").await.status, 204);
    let r = commit(&app, &b, cid, bd[0], &[], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(epoch_of(&app, cid).await, epoch + 1);
}

/// A group whose commit nobody can process: one member sends a commit with a valid header at the
/// current epoch that declares nothing. Every honest device fails to process it and rejoins.
async fn wedged(app: &App) -> (Vec<User>, Vec<Vec<i64>>, i64) {
    let (users, devices, cid) = group_of_users(app, &[1, 1, 1]).await;
    assert_eq!(
        send_app(app, &users[1], cid, devices[1][0]).await.status,
        201
    );
    let r = commit(app, &users[1], cid, devices[1][0], &[], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    for (user, ds) in users.iter().zip(&devices) {
        let r = rejoin(app, user, cid, ds[0]).await;
        assert_eq!(r.status, 202, "{}", r.body);
    }
    (users, devices, cid)
}

#[tokio::test]
async fn the_admin_reopens_a_wedged_group() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = wedged(&app).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    let old_group = group_of(&app, cid).await;
    assert!(leaves(&app, cid).await.iter().all(|l| l.1), "all stale");
    // Nobody holds a valid state at the server's epoch: a stale device may not claim, so no
    // readd can be committed.
    assert_eq!(claim_add(&app, a, cid, a0, b0).await.status, 404);
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM chat_welcomes WHERE conversation_id = {cid}")
        )
        .await,
        2,
        "the welcomes of the first commit are still stored"
    );
    let next = next_seq_of(&app, cid).await;
    let members: Vec<(i64, i16)> = sqlx::query_as(
        "SELECT user_id, state FROM conversation_members WHERE conversation_id = $1 \
         ORDER BY user_id",
    )
    .bind(cid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();

    // The admin reopens, from a device that is itself stale.
    let fresh = group_id();
    let r = reopen_with(&app, a, cid, a0, &fresh).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["group_id"], fresh);
    assert_eq!(r.body["epoch"], 0);
    assert_eq!(r.body["id"], cid.to_string());
    assert_eq!(r.body["admin_user_id"], a.id.to_string());
    assert_eq!(r.body["pending_removals"], json!([]));
    assert_eq!(group_of(&app, cid).await, b64_to(&fresh));
    assert_ne!(group_of(&app, cid).await, old_group);
    assert_eq!(epoch_of(&app, cid).await, 0);
    // The sequence continues, the members and their states are kept.
    assert_eq!(next_seq_of(&app, cid).await, next);
    let kept: Vec<(i64, i16)> = sqlx::query_as(
        "SELECT user_id, state FROM conversation_members WHERE conversation_id = $1 \
         ORDER BY user_id",
    )
    .bind(cid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(kept, members);
    // The old group is gone from the server: one leaf, the admin's calling device; pending adds
    // for every other device, claimed by it; no removal and no welcome.
    assert_eq!(leaves(&app, cid).await, vec![(a0, false, next, 0)]);
    assert_eq!(
        adds(&app, cid).await,
        vec![(b0, Some(a0), false), (c0, Some(a0), false)]
    );
    assert!(removals(&app, cid).await.is_empty());
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM chat_welcomes WHERE conversation_id = {cid}")
        )
        .await,
        0
    );
    assert_eq!(welcomes_of(&app, b, b0).await.body, json!([]));
    // Members read the new group and epoch from the view.
    let shown = call(&app, "GET", &format!("/conversations/{cid}"), None, b).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(
        (&shown.body["group_id"], &shown.body["epoch"]),
        (&json!(fresh), &json!(0))
    );
    // The claimed adds are the admin's device's to commit; messages flow at the new group.
    let r = commit(&app, a, cid, a0, &[b0, c0], &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["seq"], next);
    assert_eq!(epoch_of(&app, cid).await, 1);
    let w = welcomes_of(&app, b, b0).await;
    assert_eq!(w.body.as_array().unwrap().len(), 1, "{}", w.body);
    assert_eq!(w.body[0]["group_id"], b64(&group_of(&app, cid).await));
    assert_eq!(w.body[0]["epoch"], 1);
    assert_eq!(
        w.body[0]["roster"],
        json!([a0.to_string(), b0.to_string(), c0.to_string()])
    );
    for (who, device) in [(a, a0), (b, b0), (c, c0)] {
        let r = send_app(&app, who, cid, device).await;
        assert_eq!(r.status, 201, "{}", r.body);
    }
    assert_eq!(
        seqs_for(&app, b, cid, b0, 0).await,
        vec![next + 1, next + 2, next + 3]
    );
}

fn b64_to(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

#[tokio::test]
async fn only_the_admin_reopens_a_group() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (users, devices, cid) = group_of_users(&app, &[1, 1, 1]).await;
    let (a, b, c) = (&users[0], &users[1], &users[2]);
    let (a0, b0, c0) = (devices[0][0], devices[1][0], devices[2][0]);
    let (outsider, od) = user_with(&app, "out", 1).await;
    // c leaves: a member no more.
    assert_eq!(act(&app, c, cid, "leave").await.status, 204);
    let missing = reopen_with(&app, b, cid + 424_242, b0, &group_id()).await;
    assert_eq!(missing.status, 404);
    let before = group_of(&app, cid).await;
    for (who, device, label) in [
        (b, b0, "a member who is not the admin"),
        (c, c0, "a member who left"),
        (&outsider, od[0], "somebody outside"),
    ] {
        let r = reopen_with(&app, who, cid, device, &group_id()).await;
        assert_eq!(r.status, 404, "{label}: {}", r.body);
        assert_eq!(r.body, missing.body, "{label}");
    }
    assert_eq!(group_of(&app, cid).await, before);
    assert_eq!(leaves(&app, cid).await.len(), 3);

    // The admin cannot reuse the group id, nor reopen from a device that is not theirs.
    let current = b64(&before);
    let r = reopen_with(&app, a, cid, a0, &current).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = reopen_with(&app, a, cid, b0, &group_id()).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(group_of(&app, cid).await, before);

    // The admin can: only the members still in the group get pending adds.
    let r = reopen_with(&app, a, cid, a0, &group_id()).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        adds(&app, cid)
            .await
            .iter()
            .map(|x| x.0)
            .collect::<Vec<_>>(),
        vec![b0]
    );
    assert_eq!(member_state(&app, cid, c).await, Some(2), "left stays left");
}

#[tokio::test]
async fn a_direct_conversation_is_not_reopened_by_the_group_rule() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    // Both sides are still in it: the direct rule still answers 409.
    let r = reopen_with(&app, &a, cid, a0, &group_id()).await;
    assert_eq!(r.status, 409, "{}", r.body);
    let r = reopen_with(&app, &b, cid, b0, &group_id()).await;
    assert_eq!(r.status, 409, "{}", r.body);
}

#[tokio::test]
async fn race_a_reopen_against_a_send() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 1).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    mutual(&app, &a, &b).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        let cid = created(&app, &a, ad[0], &[&b], false).await;
        let r = commit(&app, &a, cid, ad[0], &[bd[0]], &[]).await;
        assert_eq!(r.status, 201, "round {round}: {}", r.body);
        let fresh = group_id();
        let (reopened, from_b, from_a) = tokio::join!(
            reopen_with(&app, &a, cid, ad[0], &fresh),
            send_app(&app, &b, cid, bd[0]),
            send_app(&app, &a, cid, ad[0])
        );
        assert_eq!(reopened.status, 200, "round {round}: {}", reopened.body);
        for r in [&from_b, &from_a] {
            assert!(r.status < 500, "round {round}: {} {}", r.status, r.body);
        }
        assert_eq!(epoch_of(&app, cid).await, 0, "round {round}");
        let ids: Vec<i64> = leaves(&app, cid).await.iter().map(|l| l.0).collect();
        assert_eq!(ids, vec![ad[0]], "round {round}");
        assert_eq!(adds(&app, cid).await, vec![(bd[0], Some(ad[0]), false)]);
        assert!(removals(&app, cid).await.is_empty());
    }
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn race_a_reopen_against_a_rejoin() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 1).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    mutual(&app, &a, &b).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        let cid = created(&app, &a, ad[0], &[&b], false).await;
        let r = commit(&app, &a, cid, ad[0], &[bd[0]], &[]).await;
        assert_eq!(r.status, 201, "round {round}: {}", r.body);
        let fresh = group_id();
        let (reopened, joined, own) = tokio::join!(
            reopen_with(&app, &a, cid, ad[0], &fresh),
            rejoin(&app, &b, cid, bd[0]),
            rejoin(&app, &a, cid, ad[0])
        );
        assert_eq!(reopened.status, 200, "round {round}: {}", reopened.body);
        for r in [&joined, &own] {
            assert!(
                r.status == 202 || r.status == 404,
                "round {round}: {} {}",
                r.status,
                r.body
            );
        }
        // Whatever the order, the reopen's pending add for the other device stands, and no
        // re-add of the old group is left behind.
        let open: Vec<i64> = adds(&app, cid).await.iter().map(|x| x.0).collect();
        assert!(
            open == vec![bd[0]] || open == vec![ad[0], bd[0]],
            "round {round}: {open:?}"
        );
    }
    assert_eq!(deadlocks(&app).await, before);
}
