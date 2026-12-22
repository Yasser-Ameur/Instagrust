//! The in-process bus of social events. It is lossy by design: a slow receiver misses events
//! and recovers from the database.

use tokio::sync::broadcast;

use crate::{EngagementKind, Id, PostKind};

#[derive(Clone, Debug)]
pub enum SocialEvent {
    PostPublished {
        post_id: Id,
        feed_id: Id,
        author_id: Id,
        author_dense: u32,
        kind: PostKind,
        restricted: bool,
    },
    PostGone {
        post_id: Id,
        author_id: Id,
    },
    Followed {
        follower_id: Id,
        follower_dense: u32,
        followee_id: Id,
        followee_dense: u32,
    },
    Unfollowed {
        follower_id: Id,
        follower_dense: u32,
        followee_id: Id,
        followee_dense: u32,
    },
    /// A block, unblock, mute, unmute or not interested by this user.
    HiddenChanged {
        user_id: Id,
    },
    /// An unmute by this user: posts the user's timeline was built without may show again.
    /// The only change of what a user hides that can bring posts back to a timeline (an unblock
    /// restores no follow), so the only one the feed rebuilds a timeline for.
    HiddenLifted {
        user_id: Id,
        user_dense: u32,
    },
    Engaged {
        viewer_id: Id,
        post_id: Option<Id>,
        author_id: Id,
        kind: EngagementKind,
        request_id: Option<[u8; 16]>,
    },
}

#[derive(Clone)]
pub struct Bus {
    sender: broadcast::Sender<SocialEvent>,
}

impl Bus {
    /// A bus holding up to `capacity` events for its slowest receiver. A capacity of 0 is
    /// raised to 1, because the channel needs room for at least one event.
    pub fn new(capacity: usize) -> Bus {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Bus { sender }
    }

    /// Sends to every current receiver. Never blocks; with no receiver the event is dropped.
    pub fn publish(&self, ev: SocialEvent) {
        // The only error is "no receiver", which is fine.
        let _ = self.sender.send(ev);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SocialEvent> {
        self.sender.subscribe()
    }
}
