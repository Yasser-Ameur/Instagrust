//! The ports one crate offers another through sn-api: the media port of sn-social over
//! sn-media, the hub's session check over sn-accounts, the hub's handler while chat is off, the
//! port of message reports over sn-chat, and the feed's store with its tray read from sn-social
//! (DESIGN 4.1, 4.2.8, 4.2.10, 4.2.11).

use std::collections::HashSet;
use std::sync::Arc;

use sn_accounts::{Accounts, CurrentUser, SessionEnd};
use sn_chat::Chat;
use sn_core::{ApiError, BoxFut, FeedMode, Id, ImageRef, MediaView};
use sn_feed::{FeedStore, PgFeedStore};
use sn_hub::{ClientFrame, CloseCode, EndReason, InboundHandler, SessionCheck};
use sn_media::{Media, MediaState, MediaSummary};
use sn_safety::{ChatEvidence, Envelope, MessageEvidence};
use sn_social::{AttachedMedia, ImageBytes, MediaForPosts, PhotoPlace, Social};

/// The hub's handler while `chat.enabled` is false: a socket that names a device is closed with
/// 4003, since no chat device is served; one that names none is let in, and its frames reach
/// nothing. With chat enabled the handler is `sn_chat::Chat` itself.
pub struct ChatOff;

impl InboundHandler for ChatOff {
    fn on_connect<'a>(
        &'a self,
        _user: &'a CurrentUser,
        device_id: Option<Id>,
    ) -> BoxFut<'a, Result<(), CloseCode>> {
        Box::pin(async move {
            match device_id {
                Some(_) => Err(CloseCode::FORBIDDEN_DEVICE),
                None => Ok(()),
            }
        })
    }

    fn on_frame<'a>(
        &'a self,
        _user: &'a CurrentUser,
        _device_id: Option<Id>,
        _frame: ClientFrame,
    ) -> BoxFut<'a, ()> {
        Box::pin(async {})
    }

    fn on_disconnect<'a>(&'a self, _user_id: Id, _device_id: Option<Id>) -> BoxFut<'a, ()> {
        Box::pin(async {})
    }
}

/// sn-safety reaches chat through this port (DECISIONS Revision 40): membership as chat knows it,
/// and a message as the reporter could have read it. A seq is readable when it was sent (at least
/// 1 and below the conversation's `next_seq`) and a device of the reporter is a leaf with
/// `added_at_seq` at or below it; anything else is `Unreadable`, which the report answers as a
/// missing conversation. A readable seq whose envelope chat no longer holds is `Gone`.
pub struct ChatEvidenceAdapter {
    pub chat: Chat,
    pub pool: sqlx::PgPool,
}

impl ChatEvidence for ChatEvidenceAdapter {
    fn is_member<'a>(
        &'a self,
        user_id: Id,
        conversation_id: Id,
    ) -> BoxFut<'a, Result<bool, sqlx::Error>> {
        Box::pin(self.chat.is_member(user_id, conversation_id))
    }

    fn envelope<'a>(
        &'a self,
        reporter_id: Id,
        conversation_id: Id,
        seq: i64,
    ) -> BoxFut<'a, Result<MessageEvidence, sqlx::Error>> {
        Box::pin(async move {
            let readable: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM conversations c \
                 JOIN conversation_devices cd ON cd.conversation_id = c.id \
                 JOIN devices d ON d.id = cd.device_id \
                 WHERE c.id = $1 AND $3 >= 1 AND $3 < c.next_seq \
                   AND d.user_id = $2 AND cd.added_at_seq <= $3)",
            )
            .bind(conversation_id.as_i64())
            .bind(reporter_id.as_i64())
            .bind(seq)
            .fetch_one(&self.pool)
            .await?;
            if !readable {
                return Ok(MessageEvidence::Unreadable);
            }
            let Some((sender_device, epoch, body)) =
                self.chat.envelope(conversation_id, seq).await?
            else {
                return Ok(MessageEvidence::Gone);
            };
            let sender_user_id: Option<i64> =
                sqlx::query_scalar("SELECT user_id FROM devices WHERE id = $1")
                    .bind(sender_device.as_i64())
                    .fetch_optional(&self.pool)
                    .await?;
            Ok(MessageEvidence::Retained(Envelope {
                sender_device_id: sender_device,
                sender_user_id: sender_user_id.map(Id::from_i64),
                epoch,
                body,
            }))
        })
    }
}

/// The hub's session check: `Accounts::ended_sessions`, the predicate the session layer itself
/// applies, in one query for the whole list, each end mapped onto the hub's reason.
pub(crate) fn session_check(accounts: Accounts) -> SessionCheck {
    Arc::new(move |ids: Vec<Id>| {
        let accounts = accounts.clone();
        Box::pin(async move {
            let ended = accounts
                .ended_sessions(&ids)
                .await
                .map_err(|e| format!("checking sessions: {e}"))?;
            Ok(ended
                .into_iter()
                .map(|(id, end)| (id, end_reason(end)))
                .collect())
        })
    })
}

fn end_reason(end: SessionEnd) -> EndReason {
    match end {
        SessionEnd::Ended => EndReason::Ended,
        SessionEnd::AccountPending => EndReason::AccountPending,
    }
}

/// The feed's store: the stored mode defaults and the serve time check from `PgFeedStore`, and
/// the story tray from `Social::story_authors`, which also leaves out authors who are not
/// active (DECISIONS Revision 35).
pub(crate) struct FeedReads {
    pub(crate) pg: PgFeedStore,
    pub(crate) social: Social,
}

type Db<'a, T> = BoxFut<'a, Result<T, sqlx::Error>>;

impl FeedStore for FeedReads {
    fn mode_defaults(&self, user_id: Id) -> Db<'_, Option<(FeedMode, FeedMode)>> {
        self.pg.mode_defaults(user_id)
    }

    fn story_authors<'a>(&'a self, followees: &'a [Id]) -> Db<'a, Vec<(Id, Id, i64)>> {
        Box::pin(self.social.story_authors(followees))
    }

    fn servable<'a>(&'a self, ids: &'a [Id], followed_by: Option<Id>) -> Db<'a, HashSet<Id>> {
        self.pg.servable(ids, followed_by)
    }
}

/// sn-social reaches media only through `MediaForPosts`; this is that port over the real crate.
pub struct MediaAdapter(pub Media);

impl MediaForPosts for MediaAdapter {
    fn attach<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        owner: Id,
        ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<AttachedMedia>, ApiError>> {
        Box::pin(async move {
            let summaries = self.0.attach(conn, owner, ids).await?;
            Ok(summaries.iter().map(attached).collect())
        })
    }

    fn views<'a>(&'a self, ids: &'a [Id]) -> BoxFut<'a, Result<Vec<MediaView>, ApiError>> {
        Box::pin(self.0.views(ids))
    }

    fn image_ref<'a>(&'a self, media_id: Id) -> BoxFut<'a, Result<Option<ImageRef>, sqlx::Error>> {
        Box::pin(self.0.image_ref(media_id))
    }

    fn release<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(self.0.release(conn, media_id))
    }

    fn image_source<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> BoxFut<'a, Result<Option<PhotoPlace>, sqlx::Error>> {
        Box::pin(async move {
            Ok(self
                .0
                .image_source(conn, media_id)
                .await?
                .map(|s| PhotoPlace {
                    key: s.key,
                    ext: s.ext,
                    width: s.width,
                    height: s.height,
                    bytes: s.bytes,
                }))
        })
    }

    fn read_image<'a>(&'a self, media_id: Id) -> BoxFut<'a, Result<Option<ImageBytes>, ApiError>> {
        Box::pin(async move {
            Ok(self
                .0
                .read_image(media_id)
                .await?
                .map(|(bytes, width, height)| ImageBytes {
                    bytes,
                    width,
                    height,
                }))
        })
    }
}

/// A summary as sn-social reads it: the purpose in its snake case form, ready and failed as
/// flags.
fn attached(s: &MediaSummary) -> AttachedMedia {
    AttachedMedia {
        media_id: s.media_id,
        // UploadPurpose serialises as its snake case name; an unexpected shape reads as no
        // purpose, which every caller refuses.
        purpose: serde_json::to_value(s.purpose)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        ready: s.state == MediaState::Ready,
        failed: s.state == MediaState::Failed,
        duration_ms: s.duration_ms,
        width: s.width,
        height: s.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sn_media::UploadPurpose;

    #[test]
    fn summaries_map_to_the_port() {
        let summary = |purpose, state| MediaSummary {
            media_id: Id::from_i64(7),
            owner_id: Id::from_i64(1),
            purpose,
            state,
            duration_ms: Some(3),
            width: Some(4),
            height: Some(5),
        };
        let a = attached(&summary(UploadPurpose::PostImage, MediaState::Ready));
        assert_eq!(
            (a.media_id, a.purpose.as_str(), a.ready, a.failed),
            (Id::from_i64(7), "post_image", true, false)
        );
        assert_eq!(
            (a.duration_ms, a.width, a.height),
            (Some(3), Some(4), Some(5))
        );
        let a = attached(&summary(UploadPurpose::ReelVideo, MediaState::Failed));
        assert_eq!(
            (a.purpose.as_str(), a.ready, a.failed),
            ("reel_video", false, true)
        );
        let a = attached(&summary(UploadPurpose::Avatar, MediaState::Processing));
        assert_eq!(
            (a.purpose.as_str(), a.ready, a.failed),
            ("avatar", false, false)
        );
    }
}
