#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Duty 1 of the lock order (DECISIONS Revision 53): every write takes the `users`
//! rows, then the conversation rows, then what hangs off them. Each case below runs 200 rounds
//! of two or three requests at once and requires that PostgreSQL's deadlock counter does not
//! move and that no request answers with a server error.

mod common;

use common::msg::*;
use common::*;

const ROUNDS: usize = 200;

fn not_a_server_error(r: &Resp) {
    assert!(r.status < 500, "{} {}", r.status, r.body);
}

#[tokio::test]
async fn race_two_sends_at_the_same_epoch() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let group = group_of(&app, cid).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        let epoch = u64::try_from(epoch_of(&app, cid).await).unwrap();
        let mine = private_message(&group, epoch, 3, 80);
        let theirs = private_message(&group, epoch, 3, 90);
        let (x, y) = tokio::join!(
            send_bytes(&app, &a, cid, a0, &mine, None, None),
            send_bytes(&app, &b, cid, b0, &theirs, None, None)
        );
        let won = [x.status, y.status].iter().filter(|s| **s == 201).count();
        let lost = [&x, &y]
            .iter()
            .filter(|r| r.status == 409 && r.code() == "epoch_conflict")
            .count();
        assert_eq!(
            (won, lost),
            (1, 1),
            "round {round}: {} / {}",
            x.body,
            y.body
        );
        assert_eq!(epoch_of(&app, cid).await, i64::try_from(epoch).unwrap() + 1);
    }
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn race_a_send_against_a_member_removal() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 1).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    let (c, cd) = user_with(&app, "cat", 1).await;
    mutual(&app, &a, &b).await;
    mutual(&app, &a, &c).await;
    mutual(&app, &b, &c).await;
    let before = deadlocks(&app).await;
    let (mut sent, mut refused) = (0, 0);
    for round in 0..ROUNDS {
        let cid = created(&app, &a, ad[0], &[&b, &c], false).await;
        let r = commit(&app, &a, cid, ad[0], &[bd[0], cd[0]], &[]).await;
        assert_eq!(r.status, 201, "round {round}: {}", r.body);
        let (removed, message) =
            tokio::join!(remove(&app, &a, cid, &c), send_app(&app, &b, cid, bd[0]));
        assert_eq!(removed.status, 204, "round {round}: {}", removed.body);
        match (message.status, message.code()) {
            (201, _) => sent += 1,
            (409, "removal_pending") => refused += 1,
            other => panic!("round {round}: {other:?} {}", message.body),
        }
        // Whatever the order, the removal is recorded and the next message is refused.
        assert_eq!(removals(&app, cid).await, vec![(cd[0], 3)]);
        let r = send_app(&app, &b, cid, bd[0]).await;
        assert_eq!(
            (r.status, r.code()),
            (409, "removal_pending"),
            "round {round}"
        );
    }
    assert_eq!(sent + refused, ROUNDS);
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn race_a_claim_from_two_devices() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, ad) = user_with(&app, "ann", 2).await;
    let (b, bd) = user_with(&app, "ben", 1).await;
    mutual(&app, &a, &b).await;
    stock_packages(&app, &b, bd[0], u32::try_from(ROUNDS).unwrap()).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        let cid = created(&app, &a, ad[0], &[&b], false).await;
        // The second device of the claimer is a leaf, and the add is open to a claim.
        join_device(&app, cid, ad[1], 1).await;
        exec(&app, &format!("UPDATE pending_device_adds SET claimed_by = NULL, claimed_until = NULL WHERE conversation_id = {cid}")).await;
        let (x, y) = tokio::join!(
            claim_add(&app, &a, cid, ad[0], bd[0]),
            claim_add(&app, &a, cid, ad[1], bd[0])
        );
        let won = [&x, &y].iter().filter(|r| r.status == 200).count();
        let lost = [&x, &y].iter().filter(|r| r.status == 409).count();
        assert_eq!(
            (won, lost),
            (1, 1),
            "round {round}: {} / {}",
            x.body,
            y.body
        );
        assert_eq!(
            scalar(&app, &format!("SELECT count(*) FROM pending_device_adds WHERE conversation_id = {cid} AND claimed_by IS NOT NULL")).await,
            1
        );
    }
    // One package for each round, no more: the loser burned none.
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM key_packages WHERE device_id = {}",
                bd[0]
            )
        )
        .await,
        0
    );
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn race_a_rejoin_against_a_send() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        exec(
            &app,
            &format!(
                "UPDATE conversation_devices SET stale = false WHERE conversation_id = {cid}; \
             DELETE FROM pending_device_adds WHERE conversation_id = {cid}"
            ),
        )
        .await;
        let (joined, from_a, from_b) = tokio::join!(
            rejoin(&app, &b, cid, b0),
            send_app(&app, &a, cid, a0),
            send_app(&app, &b, cid, b0)
        );
        assert_eq!(joined.status, 202, "round {round}: {}", joined.body);
        assert_eq!(from_a.status, 201, "round {round}: {}", from_a.body);
        // The device's own send either came first or finds it stale: never an error of ours.
        assert!(
            from_b.status == 201 || from_b.status == 404,
            "round {round}: {}",
            from_b.body
        );
        not_a_server_error(&from_b);
        let leaf = leaves(&app, cid)
            .await
            .into_iter()
            .find(|l| l.0 == b0)
            .unwrap();
        assert!(leaf.1, "round {round}: the row stays and is stale");
        assert_eq!(adds(&app, cid).await, vec![(b0, None, true)]);
    }
    assert_eq!(deadlocks(&app).await, before);
}

#[tokio::test]
async fn race_an_ack_against_chat_gc() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let before = deadlocks(&app).await;
    for round in 0..ROUNDS {
        let seq = send_app(&app, &a, cid, a0).await.body["seq"]
            .as_i64()
            .unwrap();
        let (x, y, ()) = tokio::join!(
            ack_to(&app, &a, cid, a0, seq),
            ack_to(&app, &b, cid, b0, seq),
            app.run_job("chat.gc")
        );
        assert_eq!(
            (x.status, y.status),
            (204, 204),
            "round {round}: {} / {}",
            x.body,
            y.body
        );
    }
    app.run_job("chat.gc").await;
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM chat_messages WHERE conversation_id = {cid}")
        )
        .await,
        0
    );
    assert_eq!(deadlocks(&app).await, before);
}
