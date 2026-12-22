#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The chat side of the WebSocket (`impl InboundHandler for Chat`, DESIGN 4.5.1).
//! The hub calls these methods from each socket's task; here they are called as it would.

mod common;

use common::msg::*;
use common::*;
use sn_accounts::CurrentUser;
use sn_core::Id;
use sn_hub::{ClientFrame, CloseCode, InboundHandler};

fn current(user: &User) -> CurrentUser {
    CurrentUser {
        user_id: user.id(),
        dense_id: 0,
        session_id: Id::from_i64(user.session_id),
        session_created_at: time::OffsetDateTime::now_utc(),
        role: sn_core::Role::User,
        is_minor: false,
        state: sn_accounts::UserState::Active,
    }
}

fn id(n: i64) -> Option<Id> {
    Some(Id::from_i64(n))
}

#[tokio::test]
async fn ws_device_ownership() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (a, a0, b, b0, cid) = direct_pair(&app).await;
    let chat = &app.chat;

    // A session with no device may connect; a device must be the user's own, active one.
    assert_eq!(chat.on_connect(&current(&a), None).await, Ok(()));
    assert_eq!(chat.on_connect(&current(&a), id(a0)).await, Ok(()));
    assert_eq!(chat.on_connect(&current(&b), id(b0)).await, Ok(()));
    // Someone else's device, a device that does not exist, a device of nobody.
    assert_eq!(
        chat.on_connect(&current(&a), id(b0)).await,
        Err(CloseCode::FORBIDDEN_DEVICE)
    );
    assert_eq!(
        chat.on_connect(&current(&b), id(a0)).await,
        Err(CloseCode::FORBIDDEN_DEVICE)
    );
    assert_eq!(
        chat.on_connect(&current(&a), id(987_654_321)).await,
        Err(CloseCode::FORBIDDEN_DEVICE)
    );
    // A device that is registered and not certified, and one that was revoked.
    let (_, public) = device_key();
    let pending = register(&app, &a, "pending", &public).await;
    let pending: i64 = pending.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        chat.on_connect(&current(&a), id(pending)).await,
        Err(CloseCode::FORBIDDEN_DEVICE)
    );
    let a1 = active_device(&app, &a, "second").await;
    assert_eq!(chat.on_connect(&current(&a), id(a1)).await, Ok(()));
    assert_eq!(revoke(&app, &a, a1).await.status, 204);
    assert_eq!(
        chat.on_connect(&current(&a), id(a1)).await,
        Err(CloseCode::FORBIDDEN_DEVICE)
    );

    // An ack frame counts only for the connection's own device.
    assert_eq!(send_app(&app, &a, cid, a0).await.status, 201);
    let acked = |device: i64| {
        let app = &app;
        async move {
            leaves(app, cid)
                .await
                .iter()
                .find(|l| l.0 == device)
                .unwrap()
                .3
        }
    };
    let frame = |device: i64, seq: i64| ClientFrame::Ack {
        conversation_id: Id::from_i64(cid),
        device_id: Id::from_i64(device),
        seq,
    };
    // The frame names the other user's device: dropped.
    chat.on_frame(&current(&a), id(a0), frame(b0, 2)).await;
    assert_eq!(acked(b0).await, 0);
    // The frame names another device than the connection's: dropped.
    chat.on_frame(&current(&b), id(b0), frame(a0, 2)).await;
    assert_eq!(acked(a0).await, 0);
    // A connection with no device acks nothing.
    chat.on_frame(&current(&a), None, frame(a0, 2)).await;
    assert_eq!(acked(a0).await, 0);
    // The user's own connection and device: counted, and never past the last seq.
    chat.on_frame(&current(&a), id(a0), frame(a0, 2)).await;
    assert_eq!(acked(a0).await, 2);
    chat.on_frame(&current(&a), id(a0), frame(a0, 99)).await;
    assert_eq!(acked(a0).await, 2);
    // Frames the hub handles itself, and typing from a device that is not in the conversation,
    // change nothing and do not fail.
    chat.on_frame(&current(&a), id(a0), ClientFrame::Pong).await;
    chat.on_frame(
        &current(&a),
        id(a0),
        ClientFrame::Typing {
            conversation_id: Id::from_i64(cid),
            device_id: Id::from_i64(a0),
        },
    )
    .await;
    chat.on_frame(
        &current(&b),
        id(b0),
        ClientFrame::Typing {
            conversation_id: Id::from_i64(cid + 5),
            device_id: Id::from_i64(b0),
        },
    )
    .await;
    chat.on_disconnect(a.id(), id(a0)).await;
    chat.on_disconnect(a.id(), None).await;
}
