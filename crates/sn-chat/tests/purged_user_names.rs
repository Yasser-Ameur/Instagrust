#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Nothing names a purged user, and the three guards a review found
//! unprotected: the lock order of the users rows, the active check and the block recheck, both
//! made after the locks.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;

// H1: a purged user is named nowhere.

/// The real order of DESIGN 6.2: chat, the devices, then the `users` row. Afterwards no chat
/// column that holds a user id or one of the user's device ids names them, except the two the
/// spec keeps on purpose: the pending removals of the leaves the others still hold.
#[tokio::test]
async fn a_purged_user_is_named_nowhere() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 2).await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    let (dan, _) = user_with(&app, "dan", 1).await;
    for other in [&ana, &cara, &dan] {
        mutual(&app, &bob, other).await;
    }
    mutual(&app, &ana, &cara).await;

    // Bob creates a group (admin, creator, adder of Ana and Cara, holder of the claims).
    let mine = created(&app, &bob, b[0], &[&ana, &cara], false).await;
    // Ana creates one, Bob accepts and adds Dan: Bob is the adder of a row in a group he does
    // not administer.
    let theirs = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    assert_eq!(act(&app, &bob, theirs, "accept").await.status, 204);
    join_device(&app, theirs, b[0], 1).await;
    let added = add_members(&app, &bob, theirs, b[0], &[&dan]).await;
    assert_eq!(added.status, 204, "{}", added.body);
    // A direct one, and a leaf of each of Bob's devices.
    let direct = created(&app, &ana, a[0], &[&bob], true).await;
    for conversation in [mine, theirs, direct] {
        join_device(&app, conversation, b[0], 2).await;
        join_device(&app, conversation, b[1], 2).await;
    }
    assert!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM conversation_members WHERE added_by = {}",
                bob.id
            )
        )
        .await
            >= 3,
        "the scene has rows that Bob added"
    );
    assert!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM pending_device_adds WHERE claimed_by = {}",
                b[0]
            )
        )
        .await
            > 0,
        "the scene has claims held by Bob's device"
    );

    // The real order: pending deletion first, as the purge job finds the user.
    exec(
        &app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", bob.id),
    )
    .await;
    app.chat.purge_user(bob.id()).await.unwrap();
    app.devices.purge_user(bob.id()).await.unwrap();
    exec(&app, &format!("DELETE FROM users WHERE id = {}", bob.id)).await;

    let user = bob.id;
    let devices = format!("{},{}", b[0], b[1]);
    let named = [
        (
            "conversations.admin_user_id",
            format!("SELECT count(*) FROM conversations WHERE admin_user_id = {user}"),
        ),
        (
            "conversations.created_by",
            format!("SELECT count(*) FROM conversations WHERE created_by = {user}"),
        ),
        (
            "conversation_members.user_id",
            format!("SELECT count(*) FROM conversation_members WHERE user_id = {user}"),
        ),
        (
            "conversation_members.added_by",
            format!("SELECT count(*) FROM conversation_members WHERE added_by = {user}"),
        ),
        (
            "conversation_devices.device_id",
            format!("SELECT count(*) FROM conversation_devices WHERE device_id IN ({devices})"),
        ),
        (
            "pending_device_adds.device_id",
            format!("SELECT count(*) FROM pending_device_adds WHERE device_id IN ({devices})"),
        ),
        (
            "pending_device_adds.claimed_by",
            format!("SELECT count(*) FROM pending_device_adds WHERE claimed_by IN ({devices})"),
        ),
        (
            "chat_messages.sender_device_id",
            format!("SELECT count(*) FROM chat_messages WHERE sender_device_id IN ({devices})"),
        ),
        (
            "chat_welcomes.device_id",
            format!("SELECT count(*) FROM chat_welcomes WHERE device_id IN ({devices})"),
        ),
        (
            "attachment_blobs.uploader_id",
            format!("SELECT count(*) FROM attachment_blobs WHERE uploader_id = {user}"),
        ),
    ];
    let mut left = Vec::new();
    for (column, sql) in named {
        let n = scalar(&app, &sql).await;
        if n > 0 {
            left.push((column, n));
        }
    }
    assert!(
        left.is_empty(),
        "rows still naming the purged user: {left:?}"
    );

    // The kept ones: a removal per leaf, in each conversation that survives, so that the other
    // members' devices drop the leaves (DESIGN 6.2: they have no foreign key to devices).
    for conversation in [mine, theirs, direct] {
        assert_eq!(
            removals(&app, conversation).await,
            vec![(b[0], 2), (b[1], 2)],
            "the removals of the leaves stay"
        );
    }
    // Nothing else changed for the others: their rows are there, with no adder where Bob was.
    assert_eq!(member_state(&app, mine, &ana).await, Some(1));
    assert_eq!(member_state(&app, theirs, &dan).await, Some(1));
    let unnamed = scalar(
        &app,
        &format!(
            "SELECT count(*) FROM conversation_members WHERE conversation_id = {mine} \
             AND added_by IS NULL AND user_id IN ({}, {})",
            ana.id, cara.id
        ),
    )
    .await;
    assert_eq!(
        unnamed, 2,
        "the adder of Ana and Cara is gone, the rows stay"
    );
    let _ = c;
}

/// The export and the views show the rows of a group whose adder was purged.
#[tokio::test]
async fn views_and_exports_handle_a_missing_adder() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &bob, &ana).await;
    mutual(&app, &bob, &cara).await;
    let group = created(&app, &bob, b[0], &[&ana, &cara], false).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", bob.id),
    )
    .await;
    app.chat.purge_user(bob.id()).await.unwrap();
    app.devices.purge_user(bob.id()).await.unwrap();
    exec(&app, &format!("DELETE FROM users WHERE id = {}", bob.id)).await;
    let shown = call(&app, "GET", &format!("/conversations/{group}"), None, &ana).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    let listed = call(&app, "GET", "/conversations", None, &cara).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let export = app.chat.export_user(ana.id()).await.unwrap();
    assert_eq!(export["conversations"].as_array().unwrap().len(), 1);
    let _ = a;
}

// The three guards.

/// Emulates sn-graph's block: both `users` rows `FOR UPDATE` in ascending id order, then the
/// block row (DECISIONS Revision 28).
async fn emulate_block(app: &App, blocker: i64, blocked: i64) -> Result<(), String> {
    let mut tx = app.db.owner.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SELECT id FROM users WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(vec![blocker, blocked])
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(blocker)
    .bind(blocked)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

/// Chat takes the users rows in ascending id order, as a block does. With the order reversed
/// an add and a create from opposite sides meet two blocks in a circle: the counter of
/// PostgreSQL's deadlocks moves.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn users_rows_are_locked_in_ascending_order() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (carl, _) = user_with(&app, "carl", 1).await;
    assert!(
        ana.id < bob.id,
        "the order of the ids is what the test needs"
    );
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &carl).await;
    let before = deadlocks(&app).await;
    let mut bad = Vec::new();
    for round in 0..200 {
        let group = created(&app, &ana, a[0], &[&carl], false).await;
        join_device(&app, group, a[0], 1).await;
        let start = Arc::new(tokio::sync::Barrier::new(4));
        let (x1, x2, x3, x4) = (app.clone(), app.clone(), app.clone(), app.clone());
        let (s1, s2, s3, s4) = (start.clone(), start.clone(), start.clone(), start);
        let (an1, an2, bo1, bo2) = (ana.clone(), ana.clone(), bob.clone(), bob.clone());
        let (a0, b0, aid, bid) = (a[0], b[0], ana.id, bob.id);
        let j1 = tokio::spawn(async move {
            s1.wait().await;
            emulate_block(&x1, aid, bid).await
        });
        let j2 = tokio::spawn(async move {
            s2.wait().await;
            add_members(&x2, &an1, group, a0, &[&bo1]).await.status
        });
        let j3 = tokio::spawn(async move {
            s3.wait().await;
            create(&x3, &bo2, b0, &[&an2], true).await.status
        });
        let j4 = tokio::spawn(async move {
            s4.wait().await;
            emulate_block(&x4, bid, aid).await
        });
        let (r1, r2, r3, r4) = (
            j1.await.unwrap(),
            j2.await.unwrap(),
            j3.await.unwrap(),
            j4.await.unwrap(),
        );
        if r1.is_err() || r4.is_err() || r2 >= 500 || r3 >= 500 {
            bad.push(format!(
                "round {round}: block {r1:?} add {r2} create {r3} block {r4:?}"
            ));
        }
        exec(&app, "DELETE FROM blocks; DELETE FROM conversations").await;
    }
    assert_eq!(
        deadlocks(&app).await,
        before,
        "PostgreSQL's deadlock counter moved"
    );
    assert!(bad.is_empty(), "{:#?}", &bad[..bad.len().min(5)]);
}

/// The same circle made certain: a block holds the lower users row and then wants the higher
/// one, while an add of the higher user from the lower one is running. Chat takes the lower row
/// first, so the add waits at the first lock holding nothing and the block gets both. With the
/// order reversed the add holds the higher row, waits for the lower, and the block's second lock
/// closes the circle.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_add_never_holds_the_higher_users_row_while_it_waits_for_the_lower() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (carl, _) = user_with(&app, "carl", 1).await;
    assert!(ana.id < bob.id);
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &carl).await;
    let group = created(&app, &ana, a[0], &[&carl], false).await;
    join_device(&app, group, a[0], 1).await;
    let before = deadlocks(&app).await;

    let mut block = hold_user(&app, ana.id).await;
    let waiting = {
        let (app, ana, bob, a0) = (app.clone(), ana.clone(), bob.clone(), a[0]);
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&bob]).await })
    };
    tokio::time::sleep(WAIT).await;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(bob.id)
        .execute(&mut *block)
        .await
        .expect("the block gets the second row");
    block.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert!(r.status < 500, "{}", r.body);
    assert_eq!(deadlocks(&app).await, before, "a deadlock was detected");
}

/// A transaction that holds `FOR UPDATE` on a user's row, as a block or a suspension does.
async fn hold_user(app: &App, user: i64) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

const WAIT: Duration = Duration::from_millis(600);

/// The add of a user waits for the users row; the user becomes pending deletion meanwhile; the
/// check made after the lock answers 404 and nothing is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_add_of_a_user_who_became_pending_deletion_while_it_waited_answers_404() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (carl, _) = user_with(&app, "carl", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &carl).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[0], 1).await;

    let mut tx = hold_user(&app, carl.id).await;
    let waiting = {
        let (app, ana, carl, a0) = (app.clone(), ana.clone(), carl.clone(), a[0]);
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&carl]).await })
    };
    tokio::time::sleep(WAIT).await;
    assert!(!waiting.is_finished(), "the add waits for the users row");
    sqlx::query("UPDATE users SET state = 2 WHERE id = $1")
        .bind(carl.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(member_state(&app, group, &carl).await, None);
}

/// The caller becomes pending deletion while the add waits, and the add names only a user who
/// is in the group already, so no relationship rule runs for anyone: the active check made after
/// the lock is the only thing that refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_add_by_a_caller_who_became_pending_deletion_while_it_waited_answers_404() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[0], 1).await;

    let mut tx = hold_user(&app, ana.id).await;
    let waiting = {
        let (app, ana, bob, a0) = (app.clone(), ana.clone(), bob.clone(), a[0]);
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&bob]).await })
    };
    tokio::time::sleep(WAIT).await;
    assert!(!waiting.is_finished(), "the add waits for the users row");
    sqlx::query("UPDATE users SET state = 2 WHERE id = $1")
        .bind(ana.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
}

/// A block committed while an add, a create and a reopen wait for the users row: each is
/// refused by the check made after the lock, and leaves nothing behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_committed_while_add_create_and_reopen_wait_answers_404() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (dan, _) = user_with(&app, "dan", 1).await;
    let (eve, _) = user_with(&app, "eve", 1).await;
    let (fay, _) = user_with(&app, "fay", 1).await;
    for other in [&bob, &dan, &eve, &fay] {
        mutual(&app, &ana, other).await;
    }
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, a[0], 1).await;
    let a0 = a[0];

    // Add.
    let mut tx = hold_user(&app, dan.id).await;
    let waiting = {
        let (app, ana, dan) = (app.clone(), ana.clone(), dan.clone());
        tokio::spawn(async move { add_members(&app, &ana, group, a0, &[&dan]).await })
    };
    tokio::time::sleep(WAIT).await;
    assert!(!waiting.is_finished(), "the add waits for the users row");
    sqlx::query("INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)")
        .bind(dan.id)
        .bind(ana.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "add: {}", r.body);
    assert_eq!(member_state(&app, group, &dan).await, None);

    // Create.
    let mut tx = hold_user(&app, eve.id).await;
    let waiting = {
        let (app, ana, eve) = (app.clone(), ana.clone(), eve.clone());
        tokio::spawn(async move { create(&app, &ana, a0, &[&eve], true).await })
    };
    tokio::time::sleep(WAIT).await;
    assert!(!waiting.is_finished(), "the create waits for the users row");
    sqlx::query("INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)")
        .bind(eve.id)
        .bind(ana.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "create: {}", r.body);
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM conversation_members WHERE user_id = {}",
                eve.id
            )
        )
        .await,
        0
    );

    // Reopen.
    let direct = created(&app, &ana, a0, &[&fay], true).await;
    assert_eq!(act(&app, &fay, direct, "leave").await.status, 204);
    let mut tx = hold_user(&app, fay.id).await;
    let waiting = {
        let (app, ana) = (app.clone(), ana.clone());
        tokio::spawn(async move { reopen_with(&app, &ana, direct, a0, &group_id()).await })
    };
    tokio::time::sleep(WAIT).await;
    assert!(!waiting.is_finished(), "the reopen waits for the users row");
    sqlx::query("INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2)")
        .bind(fay.id)
        .bind(ana.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let r = waiting.await.unwrap();
    assert_eq!(r.status, 404, "reopen: {}", r.body);
    assert_eq!(member_state(&app, direct, &fay).await, Some(2));
}
