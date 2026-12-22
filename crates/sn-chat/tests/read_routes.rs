#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Every route (every route answers a blocked direct conversation as one
//! that does not exist) and the fetch half of R7 (one snapshot).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::msg::*;
use common::*;
use serde_json::json;
use sn_core::Id;

/// The ids of the users who would hear that `device` is typing in `cid`.
async fn audience(app: &App, who: &User, cid: i64, device: i64) -> Vec<Id> {
    app.chat
        .typing_audience(who.id(), Id::from_i64(cid), Id::from_i64(device))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_blocked_direct_conversation_answers_404_on_every_route() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    app.deliver().await;
    exec(
        &app,
        &format!("DELETE FROM pending_device_adds WHERE conversation_id = {cid}"),
    )
    .await;
    // A second device of Ben's, certified and not yet a leaf, with packages in stock: an open
    // pending add stands for the claim and the listings.
    let b2 = active_device(&app, &b, "second").await;
    app.deliver().await;
    stock_packages(&app, &b, b2, 6).await;
    assert_eq!(adds(&app, cid).await, vec![(b2, None, false)]);
    let before_welcomes = welcomes_of(&app, &b, b0).await;
    assert_eq!(before_welcomes.body.as_array().unwrap().len(), 1);
    let missing = {
        let r = fetch_after(&app, &a, cid + 424_242, a0, 0).await;
        assert_eq!(r.status, 404);
        r.body
    };

    // Before the block every route answers.
    assert_eq!(send_app(&app, &a, cid, a0).await.status, 201);
    assert_eq!(fetch_after(&app, &a, cid, a0, 0).await.status, 200);
    assert_eq!(ack_to(&app, &a, cid, a0, 1).await.status, 204);
    assert_eq!(
        pending_adds_of(&app, &a, a0)
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(claim_add(&app, &a, cid, a0, b2).await.status, 200);
    assert_eq!(audience(&app, &a, cid, a0).await, vec![b.id()]);

    block(&app, &b, &a).await;

    // After it, each route is the 404 of a conversation that does not exist, for either side.
    for (who, device, label) in [(&a, a0, "the blocked user"), (&b, b0, "the blocker")] {
        let rows = [
            ("send", send_app(&app, who, cid, device).await),
            ("fetch", fetch_after(&app, who, cid, device, 0).await),
            ("ack", ack_to(&app, who, cid, device, 1).await),
            ("claim", claim_add(&app, who, cid, device, b2).await),
        ];
        for (route, r) in rows {
            assert_eq!(r.status, 404, "{label} {route}: {}", r.body);
            assert_eq!(r.body, missing, "{label} {route}");
        }
        assert!(
            audience(&app, who, cid, device).await.is_empty(),
            "{label} typing"
        );
    }
    // The listings answer, and leave out what belongs to the blocked conversation.
    let w = welcomes_of(&app, &b, b0).await;
    assert_eq!((w.status, w.body), (200, json!([])));
    let p = pending_adds_of(&app, &a, a0).await;
    assert_eq!((p.status, p.body), (200, json!([])));
    // Rejoin last: it must not mark the device stale either.
    for (who, device) in [(&a, a0), (&b, b0)] {
        let r = rejoin(&app, who, cid, device).await;
        assert_eq!(r.status, 404, "{}", r.body);
        assert_eq!(r.body, missing);
    }
    assert!(
        leaves(&app, cid).await.iter().all(|l| !l.1),
        "no leaf went stale"
    );

    // The block lifted, the conversation answers again.
    exec(&app, "DELETE FROM blocks").await;
    assert_eq!(fetch_after(&app, &a, cid, a0, 0).await.status, 200);
    assert_eq!(welcomes_of(&app, &b, b0).await.body, before_welcomes.body);
}

/// A fetch reads the leaf, the last seq and the rows in one snapshot: a message committed while
/// it waits for a lock is in neither the rows nor `last_seq`, or in both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fetch_reads_one_snapshot() {
    let _slot = db_slot().await;
    let app = Arc::new(app(sn_db::db_or_skip!()));
    let (a, a0, _b, _b0, cid) = direct_pair(&app).await;
    assert_eq!(send_app(&app, &a, cid, a0).await.status, 201);
    let next = next_seq_of(&app, cid).await;

    // Hold the messages table so the fetch's last statement waits, then commit one more message
    // behind its back.
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE chat_messages IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let fetching = {
        let (app, a) = (app.clone(), a.clone());
        tokio::spawn(async move { fetch_after(&app, &a, cid, a0, 0).await })
    };
    let mut waited = false;
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted AND database = \
             (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting > 0 {
            waited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(waited, "the fetch never waited for the lock");
    sqlx::query(
        "INSERT INTO chat_messages (conversation_id, seq, sender_device_id, client_msg_id, \
            content_type, epoch, body) \
         VALUES ($1, $2, $3, decode(repeat('ab', 16), 'hex'), 1, 1, '\\x00')",
    )
    .bind(cid)
    .bind(next)
    .bind(a0)
    .execute(&mut *hold)
    .await
    .unwrap();
    sqlx::query("UPDATE conversations SET next_seq = next_seq + 1 WHERE id = $1")
        .bind(cid)
        .execute(&mut *hold)
        .await
        .unwrap();
    hold.commit().await.unwrap();

    let r = fetching.await.unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    let last = r.body["last_seq"].as_i64().unwrap();
    for item in r.body["items"].as_array().unwrap() {
        let seq = item["seq"].as_i64().unwrap();
        assert!(
            seq <= last,
            "item {seq} is past last_seq {last}: {}",
            r.body
        );
    }
}
