#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use sn_core::{Bus, Id, SocialEvent};
use tokio::sync::broadcast::error::RecvError;

fn hidden(user: i64) -> SocialEvent {
    SocialEvent::HiddenChanged {
        user_id: Id::from_i64(user),
    }
}

fn user_of(event: SocialEvent) -> i64 {
    match event {
        SocialEvent::HiddenChanged { user_id } => user_id.as_i64(),
        other => panic!("unexpected event {other:?}"),
    }
}

#[tokio::test]
async fn bus_publish_without_receivers() {
    let bus = Bus::new(4);
    let event = hidden(7);
    // No receiver exists: publishing neither blocks nor panics, and the event is dropped.
    for _ in 0..10 {
        bus.publish(event.clone());
    }

    let mut receiver = bus.subscribe();
    bus.clone().publish(SocialEvent::PostGone {
        post_id: Id::from_i64(1),
        author_id: Id::from_i64(2),
    });
    match receiver.recv().await.unwrap() {
        SocialEvent::PostGone { post_id, author_id } => {
            assert_eq!(post_id, Id::from_i64(1));
            assert_eq!(author_id, Id::from_i64(2));
        }
        other => panic!("unexpected event {other:?}"),
    }

    // Once the only receiver is gone, publishing is again a no-op.
    drop(receiver);
    bus.publish(event);

    // A capacity of zero is raised to one instead of panicking.
    let tiny = Bus::new(0);
    let mut receiver = tiny.subscribe();
    tiny.publish(hidden(3));
    assert_eq!(user_of(receiver.recv().await.unwrap()), 3);
}

#[tokio::test]
async fn bus_lagging_receiver() {
    let bus = Bus::new(2);
    let mut slow = bus.subscribe();
    // The publisher never waits for the slow receiver: all five sends return at once.
    for user in 1..=5 {
        bus.publish(hidden(user));
    }
    // The receiver lost the three oldest events, is told so, and then reads the newest two.
    assert!(matches!(slow.recv().await, Err(RecvError::Lagged(3))));
    assert_eq!(user_of(slow.recv().await.unwrap()), 4);
    assert_eq!(user_of(slow.recv().await.unwrap()), 5);
}
