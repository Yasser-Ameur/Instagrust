//! The chat side of the WebSocket (DESIGN 4.5.1): sn-hub owns the socket and calls this handler
//! for each connection, frame and disconnect. A device id named by a connection or a frame must
//! be the session user's own, live device; nothing else is acted on.

use sn_accounts::CurrentUser;
use sn_core::{BoxFut, ErrorCode, Id};
use sn_hub::{ClientFrame, CloseCode, InboundHandler, ServerFrame};

use crate::Chat;
use crate::messaging::direct_blocked;

impl InboundHandler for Chat {
    /// A connection that names a device must name one of the user's own that is certified, not
    /// revoked and unexpired: anything else closes with 4003, the same for a device that does
    /// not exist and one that is somebody else's. A database fault asks the client to come back.
    fn on_connect<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
    ) -> BoxFut<'a, Result<(), CloseCode>> {
        Box::pin(async move {
            if let Some(device) = device_id {
                match self.inner.devices.owned_active(user.user_id, device).await {
                    Ok(_) => {}
                    Err(e) if e.code == ErrorCode::NotFound => {
                        return Err(CloseCode::FORBIDDEN_DEVICE);
                    }
                    Err(_) => return Err(CloseCode::TRY_AGAIN_LATER),
                }
            }
            self.announce(user.user_id, true).await;
            Ok(())
        })
    }

    fn on_frame<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
        frame: ClientFrame,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            match frame {
                ClientFrame::Ack {
                    conversation_id,
                    device_id: named,
                    seq,
                } => {
                    if device_id != Some(named) {
                        return;
                    }
                    // A refusal is the same as for the REST route and needs no frame.
                    let _ = crate::messaging::ack(self, user.user_id, conversation_id, named, seq)
                        .await;
                }
                ClientFrame::Typing {
                    conversation_id,
                    device_id: named,
                } => {
                    if device_id == Some(named) {
                        self.typing(user.user_id, conversation_id, named).await;
                    }
                }
                ClientFrame::Hello { .. } | ClientFrame::Pong => {}
            }
        })
    }

    fn on_disconnect<'a>(&'a self, user_id: Id, _device_id: Option<Id>) -> BoxFut<'a, ()> {
        Box::pin(async move {
            // The hub removed the socket before this call: the user is offline when none is left.
            if !self.inner.hub.online(user_id) {
                self.announce(user_id, false).await;
            }
        })
    }
}

impl Chat {
    /// The users who hear that `device` of `user` is typing in `conversation`: the other requested
    /// or accepted members, and nobody unless the device is a live leaf that is not stale.
    pub async fn typing_audience(
        &self,
        user: Id,
        conversation: Id,
        device: Id,
    ) -> Result<Vec<Id>, sqlx::Error> {
        let members: Vec<i64> = sqlx::query_scalar(concat!(
            "SELECT m2.user_id FROM conversation_devices cd \
             JOIN conversation_members m ON m.conversation_id = cd.conversation_id \
                AND m.user_id = $2 AND m.state IN (0, 1) \
             JOIN devices d ON d.id = cd.device_id AND d.user_id = $2 AND d.revoked_at IS NULL \
             JOIN conversation_members m2 ON m2.conversation_id = cd.conversation_id \
                AND m2.user_id <> $2 AND m2.state IN (0, 1) \
             WHERE cd.conversation_id = $1 AND cd.device_id = $3 AND NOT cd.stale AND NOT ",
            direct_blocked!("$1", "$2"),
            " ORDER BY m2.user_id"
        ))
        .bind(conversation.as_i64())
        .bind(user.as_i64())
        .bind(device.as_i64())
        .fetch_all(&self.inner.pool)
        .await?;
        Ok(members.into_iter().map(Id::from_i64).collect())
    }

    /// Tells the other online members of the conversation that the user is typing.
    async fn typing(&self, user: Id, conversation: Id, device: Id) {
        let Ok(audience) = self.typing_audience(user, conversation, device).await else {
            return;
        };
        let frame = ServerFrame::Typing {
            conversation_id: conversation,
            user_id: user,
        };
        for other in audience {
            self.inner.hub.send_to_user(other, frame.clone());
        }
    }

    /// Presence: the users who share an accepted conversation with `user` hear that they came
    /// online or went offline, unless the user hides their activity.
    async fn announce(&self, user: Id, online: bool) {
        let peers: Result<Vec<i64>, sqlx::Error> = sqlx::query_scalar(
            "SELECT DISTINCT m2.user_id FROM users u \
             JOIN conversation_members m ON m.user_id = u.id AND m.state = 1 \
             JOIN conversation_members m2 ON m2.conversation_id = m.conversation_id \
                AND m2.user_id <> u.id AND m2.state = 1 \
             WHERE u.id = $1 AND u.show_activity AND u.state = 0 LIMIT 500",
        )
        .bind(user.as_i64())
        .fetch_all(&self.inner.pool)
        .await;
        let Ok(peers) = peers else {
            return;
        };
        let frame = ServerFrame::Presence {
            user_id: user,
            online,
        };
        for peer in peers {
            self.inner
                .hub
                .send_to_user(Id::from_i64(peer), frame.clone());
        }
    }
}
