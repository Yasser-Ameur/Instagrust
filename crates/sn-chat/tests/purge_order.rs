#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Purge order, stale leaves, the admin invariant, checks under the
//! locks, declines that stick, the existing direct conversation answer and the smaller rulings.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::json;

async fn leaf_ids(app: &App, conversation: i64) -> Vec<i64> {
    ids(
        app,
        &format!(
            "SELECT device_id FROM conversation_devices WHERE conversation_id = {conversation} \
             ORDER BY device_id"
        ),
    )
    .await
}

// H1: the purge order.

/// The real order of DESIGN 6.2: chat first, then the devices. Every leaf of the purged user
/// is a pending removal in the conversations of the others, and the removals are still there
/// after the devices are deleted.
#[tokio::test]
async fn purge_in_the_real_order_keeps_every_removal() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    mutual(&app, &bob, &cara).await;
    let direct = created(&app, &ana, a[0], &[&bob], true).await;
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    for conversation in [direct, group] {
        join_device(&app, conversation, a[1], 2).await;
        join_device(&app, conversation, b[0], 2).await;
    }
    join_device(&app, group, c[0], 2).await;

    app.chat.purge_user(ana.id()).await.unwrap();
    app.devices.purge_user(ana.id()).await.unwrap();
    for conversation in [direct, group] {
        assert_eq!(
            removals(&app, conversation).await,
            vec![(a[0], 2), (a[1], 2)],
            "every leaf of the purged user, after her devices were deleted"
        );
        assert_eq!(leaf_ids(&app, conversation).await, {
            let mut left = vec![b[0]];
            if conversation == group {
                left.push(c[0]);
            }
            left
        });
    }
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM devices WHERE user_id = {}", ana.id)
        )
        .await,
        0
    );
}

/// The wrong order cannot be seen from chat: the devices delete has cascaded the leaves away, and
/// a user with memberships and no devices looks like a user who never registered one. So the
/// order is a duty of the purge, and this test pins what the wrong order costs.
#[tokio::test]
async fn the_wrong_purge_order_loses_the_leaves() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, b[0], 2).await;
    app.devices.purge_user(ana.id()).await.unwrap();
    app.chat.purge_user(ana.id()).await.unwrap();
    assert_eq!(
        removals(&app, group).await,
        vec![],
        "nothing names her leaf"
    );
}

/// A pending removal has no foreign key to `devices`, so deleting the revoked device (what
/// `devices.gc` and a purge do) keeps it.
#[tokio::test]
async fn a_deleted_revoked_device_keeps_its_pending_removal() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[1], 2).await;
    assert_eq!(revoke(&app, &ana, a[1]).await.status, 204);
    app.deliver().await;
    assert_eq!(removals(&app, group).await, vec![(a[1], 1)]);
    exec(&app, &format!("DELETE FROM devices WHERE id = {}", a[1])).await;
    assert_eq!(removals(&app, group).await, vec![(a[1], 1)]);
    assert_eq!(leaf_ids(&app, group).await, vec![a[0]]);
}

// H2: stale leaves.

/// A leaf marked stale (rejoin) is still in the tree, so a revocation, a leave and
/// a purge write its pending removal like any other.
#[tokio::test]
async fn stale_leaves_get_pending_removals_on_every_path() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 3).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    // Dan stays in the group, so that it outlives the purge of ana.
    let (dan, _) = user_with(&app, "dan", 1).await;
    for u in [&bob, &cara, &dan] {
        mutual(&app, &ana, u).await;
    }
    for u in [&cara, &dan] {
        mutual(&app, &bob, u).await;
    }
    mutual(&app, &cara, &dan).await;
    let group = created(&app, &ana, a[0], &[&bob, &cara, &dan], false).await;
    for d in [a[1], a[2], b[0], c[0]] {
        join_device(&app, group, d, 2).await;
    }
    exec(
        &app,
        &format!(
            "UPDATE conversation_devices SET stale = true WHERE conversation_id = {group} \
             AND device_id IN ({}, {}, {})",
            a[1], b[0], c[0]
        ),
    )
    .await;
    // Revocation of a stale leaf.
    assert_eq!(revoke(&app, &ana, a[1]).await.status, 204);
    app.deliver().await;
    assert_eq!(removals(&app, group).await, vec![(a[1], 1)]);
    // Leave.
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
    // Remove.
    assert_eq!(remove(&app, &ana, group, &cara).await.status, 204);
    // Purge.
    exec(
        &app,
        &format!(
            "UPDATE conversation_devices SET stale = true WHERE conversation_id = {group} \
             AND device_id = {}",
            a[2]
        ),
    )
    .await;
    app.chat.purge_user(ana.id()).await.unwrap();
    let want: Vec<(i64, i16)> = {
        let mut w = vec![(a[0], 2), (a[1], 1), (a[2], 2), (b[0], 2), (c[0], 3)];
        w.sort_unstable();
        w
    };
    assert_eq!(removals(&app, group).await, want);
}

/// An add that is dropped because its device stopped verifying and made again when it verifies
/// again is a re-add whenever the device still has a row in `conversation_devices`, stale or not.
#[tokio::test]
async fn a_dropped_and_recreated_add_of_a_stale_device_is_a_readd() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[1], 2).await;
    join_device(&app, group, b[0], 2).await;
    exec(
        &app,
        &format!(
            "UPDATE conversation_devices SET stale = true WHERE device_id = {}",
            a[1]
        ),
    )
    .await;
    exec(&app, "DELETE FROM pending_device_adds").await;
    app.chat
        .on_device_change(sn_devices::DeviceChange::Certified {
            user_id: ana.id(),
            device_id: sn_core::Id::from_i64(a[1]),
        })
        .await
        .unwrap();
    assert_eq!(adds(&app, group).await, vec![(a[1], None, true)]);

    let cert: Vec<u8> = sqlx::query_scalar("SELECT certificate FROM devices WHERE id = $1")
        .bind(a[1])
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    exec(
        &app,
        &format!(
            "UPDATE devices SET certificate = decode(repeat('00', 64), 'hex') WHERE id = {}",
            a[1]
        ),
    )
    .await;
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app, group).await, vec![], "dropped while it fails");
    sqlx::query("UPDATE devices SET certificate = $2 WHERE id = $1")
        .bind(a[1])
        .bind(&cert)
        .execute(&app.db.owner)
        .await
        .unwrap();
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app, group).await, vec![(a[1], None, true)]);
}

// M1: the admin invariant.

/// The creator leaves while everyone is still requested; whoever accepts first is the admin.
#[tokio::test]
async fn the_first_member_to_accept_becomes_admin() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let bob = seed(&app, "bob").await;
    let cara = seed(&app, "cara").await;
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    assert_eq!(member_state(&app, group, &bob).await, Some(0));
    assert_eq!(act(&app, &ana, group, "leave").await.status, 204);
    let admin: Option<i64> =
        sqlx::query_scalar("SELECT admin_user_id FROM conversations WHERE id = $1")
            .bind(group)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(admin, None);
    assert_eq!(admin_violations(&app).await, 0, "nobody is accepted yet");
    assert_eq!(act(&app, &cara, group, "accept").await.status, 204);
    let admin: Option<i64> =
        sqlx::query_scalar("SELECT admin_user_id FROM conversations WHERE id = $1")
            .bind(group)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(admin, Some(cara.id));
    assert_eq!(act(&app, &bob, group, "accept").await.status, 204);
    let admin: Option<i64> =
        sqlx::query_scalar("SELECT admin_user_id FROM conversations WHERE id = $1")
            .bind(group)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(admin, Some(cara.id), "the admin stays");
    assert_eq!(admin_violations(&app).await, 0);
}

// M2: the checks run again under the locks.

/// The request waits for the conversation lock; the follow goes away meanwhile; the add is
/// refused by the checks made after the locks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follow_removed_while_the_add_waits_for_its_lock_refuses_it() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let bob = seed(&app, "bob").await;
    let kid = seed_minor(&app, "kid").await;
    let dan = seed(&app, "dan").await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &kid).await;
    mutual(&app, &ana, &dan).await;
    follow(&app, &kid, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[0], 1).await;

    // The minor rule: the kid follows bob and ana, so they may be added, until the follow of
    // bob is removed while the add waits.
    let a0 = a[0];
    let held = hold(&app, group).await;
    let waiting = {
        let (app, ana, kid) = (app.clone(), ana.clone(), kid.clone());
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&kid]).await })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            kid.id, bob.id
        ),
    )
    .await;
    held.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(member_state(&app, group, &kid).await, None);

    // The relationship rule: a block that lands while the add waits.
    let held = hold(&app, group).await;
    let waiting = {
        let (app, ana, dan) = (app.clone(), ana.clone(), dan.clone());
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&dan]).await })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    block(&app, &dan, &ana).await;
    held.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(member_state(&app, group, &dan).await, None);
}

async fn hold(app: &App, conversation: i64) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1 FOR UPDATE")
        .bind(conversation)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

// M4: declines and removals stick.

#[tokio::test]
async fn a_removed_member_is_added_back_only_by_the_admin() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    for u in [&bob, &cara] {
        mutual(&app, &ana, u).await;
    }
    mutual(&app, &bob, &cara).await;
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    join_device(&app, group, c[0], 2).await;
    assert_eq!(act(&app, &cara, group, "accept").await.status, 204);
    assert_eq!(remove(&app, &ana, group, &bob).await.status, 204);
    assert_eq!(member_state(&app, group, &bob).await, Some(4));
    let r = add_members(&app, &cara, group, c[0], &[&bob]).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, Some(4));
    let r = add_members(&app, &ana, group, a[0], &[&bob]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, Some(1));
}

#[tokio::test]
async fn a_declined_member_is_not_added_back_by_anyone() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let bob = seed(&app, "bob").await;
    let eve = seed(&app, "eve").await;
    mutual(&app, &ana, &eve).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(member_state(&app, group, &bob).await, Some(0));
    assert_eq!(act(&app, &bob, group, "decline").await.status, 204);
    assert_eq!(member_state(&app, group, &bob).await, Some(3));
    let r = add_members(&app, &ana, group, a[0], &[&eve, &bob]).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, Some(3));
    assert_eq!(
        member_state(&app, group, &eve).await,
        None,
        "the whole call fails"
    );
}

#[tokio::test]
async fn a_left_member_can_still_be_added_back() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
    assert_eq!(
        add_members(&app, &ana, group, a[0], &[&bob]).await.status,
        204
    );
    assert_eq!(member_state(&app, group, &bob).await, Some(1));
}

/// Reopening is refused to the side that did not decline; the side that declined may reopen.
#[tokio::test]
async fn reopen_is_refused_when_the_other_side_declined() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let direct = created(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(member_state(&app, direct, &bob).await, Some(0));
    assert_eq!(act(&app, &bob, direct, "decline").await.status, 204);
    let r = reopen_with(&app, &ana, direct, a[0], &group_id()).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = reopen_with(&app, &bob, direct, b[0], &group_id()).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

/// Adding members spends the `conversation_create` rule.
#[tokio::test]
async fn adding_members_spends_the_conversation_create_rule() {
    let _slot = db_slot().await;
    let app = app_with_rules(
        sn_db::db_or_skip!(),
        &configured_rule_only(sn_core::RateAction::ConversationCreate),
    );
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    let mut last = 0;
    for _ in 0..12 {
        last = add_members(&app, &ana, group, a[0], &[&bob]).await.status;
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429);
}

// M5: the 409 of an existing direct conversation.

#[tokio::test]
async fn the_existing_conversation_is_shown_only_to_its_active_members() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let direct = created(&app, &ana, a[0], &[&bob], true).await;
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 409);
    assert_eq!(
        r.body["error"]["extra"]["conversation"]["id"],
        json!(direct.to_string())
    );
    assert_eq!(act(&app, &ana, direct, "leave").await.status, 204);
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 409);
    let extra = &r.body["error"]["extra"];
    assert_eq!(extra["conversation_id"], json!(direct.to_string()));
    assert_eq!(extra["my_state"], "left");
    assert!(extra.get("conversation").is_none(), "{extra}");
    assert_eq!(extra.as_object().unwrap().len(), 2, "{extra}");
}

// L2, L3, L4, L6.

#[tokio::test]
async fn a_readd_takes_the_pending_removal_of_the_device_with_it() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, b[0], 2).await;
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
    assert_eq!(removals(&app, group).await, vec![(b[0], 2)]);
    assert_eq!(
        add_members(&app, &ana, group, a[0], &[&bob]).await.status,
        204
    );
    assert_eq!(adds(&app, group).await, vec![(b[0], Some(a[0]), true)]);
    assert_eq!(
        removals(&app, group).await,
        vec![],
        "the readd commit does both"
    );
}

#[tokio::test]
async fn reopen_refuses_the_current_group_id() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let fixed = group_id();
    let r = call(
        &app,
        "POST",
        "/conversations",
        Some(json!({
            "device_id": a[0].to_string(),
            "member_user_ids": [bob.id.to_string()],
            "group_id": fixed,
            "is_direct": true,
        })),
        &ana,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let direct: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(act(&app, &ana, direct, "leave").await.status, 204);
    let r = reopen_with(&app, &ana, direct, a[0], &fixed).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = reopen_with(&app, &ana, direct, a[0], &group_id()).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn decline_from_accepted_is_a_conflict() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(member_state(&app, group, &bob).await, Some(1));
    let r = act(&app, &bob, group, "decline").await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, Some(1));
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
}

#[tokio::test]
async fn the_device_columns_of_the_pending_adds_are_indexed() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    for column in ["device_id", "claimed_by"] {
        let n = scalar(
            &app,
            &format!(
                "SELECT count(*) FROM pg_indexes WHERE tablename = 'pending_device_adds' \
                 AND indexdef LIKE '%({column})%'"
            ),
        )
        .await;
        assert_eq!(n, 1, "an index on pending_device_adds({column})");
    }
}
