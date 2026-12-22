//! The hooks moderation calls (DESIGN 4.2.8, 4.4.3 "Restriction"): the moderators' view of
//! posts, removal and restriction inside the caller's transaction, and the owner and media of a
//! target. The caller, sn-safety, sends any social event after its own commit.

use sn_core::{ApiError, Id, PostKind};
use sqlx::PgConnection;

use crate::comments::DELETE_COMMENT_NOTIFICATION_SQL;
use crate::counters::Delta;
use crate::reads::HydrateRow;
use crate::write::{DELETE_NOTIFICATIONS_OF_SQL, counted};
use crate::{PostView, RemovedContent, Social, TargetType};

/// Posts $1 in any state but deleted, whoever their author and whatever the visibility, for
/// moderators; nothing is marked liked.
const MODERATION_HYDRATE_SQL: &str = "SELECT p.id, p.author_id, p.kind, p.state, p.caption, \
       p.created_at, p.published_at, p.expires_at, u.username, u.display_name, u.avatar::text, \
       u.is_private, false \
     FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = ANY($1) AND p.state <> 3";

const POST_AUTHOR_SQL: &str = "SELECT author_id FROM posts WHERE id = $1";
const COMMENT_AUTHOR_SQL: &str = "SELECT author_id FROM comments WHERE id = $1";
/// The owner's `users` row, taken before any content row (Revision 28's order) and strong
/// enough for the caller to update that row afterwards in the same transaction.
const LOCK_OWNER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
/// A post of author $2 that is waiting, published or failed, locked for its removal.
const LOCK_REMOVABLE_POST_SQL: &str = "SELECT state, kind FROM posts \
     WHERE id = $1 AND author_id = $2 AND state IN (0, 1, 4) FOR UPDATE";
const MEDIA_IN_ORDER_SQL: &str =
    "SELECT media_id FROM post_media WHERE post_id = $1 ORDER BY position";
const REMOVE_POST_SQL: &str = "UPDATE posts SET state = 2 WHERE id = $1";
/// A visible comment of author $2 with its post's author, locked for its removal.
const LOCK_REMOVABLE_COMMENT_SQL: &str = "SELECT c.post_id, p.author_id \
     FROM comments c JOIN posts p ON p.id = c.post_id \
     WHERE c.id = $1 AND c.author_id = $2 AND c.state = 1 FOR UPDATE OF c";
const REMOVE_COMMENT_SQL: &str = "UPDATE comments SET state = 2 WHERE id = $1";
const RESTRICT_SQL: &str = "UPDATE posts SET restricted = true \
     WHERE id = $1 AND author_id = $2 AND state <> 3 RETURNING author_id";
const POST_MEDIA_SQL: &str = "SELECT pm.media_id FROM post_media pm JOIN posts p ON p.id = pm.post_id \
     WHERE pm.post_id = $1 AND p.state <> 3 ORDER BY pm.position";
const USER_MEDIA_SQL: &str = "SELECT pm.media_id FROM post_media pm JOIN posts p ON p.id = pm.post_id \
     WHERE p.author_id = $1 AND p.state <> 3 ORDER BY p.id, pm.position";
const POST_OWNER_SQL: &str = "SELECT author_id FROM posts WHERE id = $1 AND state <> 3";
const COMMENT_OWNER_SQL: &str = "SELECT author_id FROM comments WHERE id = $1 AND state <> 3";
/// An instant of author $2 that is not removed already, locked for its removal.
const LOCK_REMOVABLE_INSTANT_SQL: &str = "SELECT media_id, state FROM instants WHERE id = $1 AND author_id = $2 AND state <> 3 FOR UPDATE";
const REMOVE_INSTANT_SQL: &str = "UPDATE instants SET state = 3 WHERE id = $1";
const INSTANT_MEDIA_SQL: &str = "SELECT media_id FROM instants WHERE id = $1";
const INSTANT_OWNER_SQL: &str = "SELECT author_id FROM instants WHERE id = $1";
const USER_OWNER_SQL: &str = "SELECT id FROM users WHERE id = $1";

/// Locks the `users` row of the author `author_sql` names for `target`, and answers that
/// author; None when the target or its author is gone. The author is read without a lock: it
/// never changes, and each hook matches it again under the content's lock.
async fn lock_owner(
    conn: &mut PgConnection,
    author_sql: &'static str,
    target: Id,
) -> Result<Option<i64>, sqlx::Error> {
    let author: Option<i64> = sqlx::query_scalar(author_sql)
        .bind(target.as_i64())
        .fetch_optional(&mut *conn)
        .await?;
    let Some(author) = author else {
        return Ok(None);
    };
    let locked: Option<i32> = sqlx::query_scalar(LOCK_OWNER_SQL)
        .bind(author)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(locked.map(|_| author))
}

impl Social {
    /// Moderators only: any state but deleted, any visibility, in the order asked. A deleted
    /// post has no state in the API's list and is left out, like a missing id.
    pub async fn hydrate_for_moderation(&self, ids: &[Id]) -> Result<Vec<PostView>, ApiError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let rows: Vec<HydrateRow> = sqlx::query_as(MODERATION_HYDRATE_SQL)
            .bind(&raw)
            .fetch_all(self.pool())
            .await
            .map_err(|e| sn_db::map_err("loading posts for moderation", e))?;
        self.views_of(raw, rows).await
    }

    /// Removes a post or a comment in the caller's transaction and answers its owner and the
    /// post's media; None when there is nothing live to remove (already removed, deleted,
    /// missing) or the target is not this crate's (a user, a message, unknown).
    ///
    /// Every hook takes the owner's `users` row first (`FOR NO KEY UPDATE`), then the content.
    /// A post: its row, then its media released through the port (ascending id), its state set
    /// to removed, every notification about it deleted (ascending id), then the author's counter
    /// row when it counted; the order of a delete. The author still sees it, marked removed;
    /// nobody else does, and it never publishes. A comment: its row, its notification, then one
    /// less comment on its post's count. The caller's contract is DECISIONS Revision 35: one
    /// hook per transaction, and after it writes to no `users` row but the owner's.
    pub async fn remove_by_moderation(
        &self,
        conn: &mut PgConnection,
        target_type: TargetType,
        target_id: Id,
    ) -> Result<Option<RemovedContent>, sqlx::Error> {
        match target_type {
            TargetType::Post => self.remove_post(conn, target_id).await,
            TargetType::Comment => self.remove_comment(conn, target_id).await,
            TargetType::Note => {
                Ok(self
                    .remove_note(conn, target_id)
                    .await?
                    .map(|owner_id| RemovedContent {
                        owner_id,
                        media_ids: Vec::new(),
                        deleted_by_author: false,
                    }))
            }
            TargetType::Instant => self.remove_instant(conn, target_id).await,
            TargetType::User | TargetType::Message | TargetType::Unknown => Ok(None),
        }
    }

    async fn remove_post(
        &self,
        conn: &mut PgConnection,
        post: Id,
    ) -> Result<Option<RemovedContent>, sqlx::Error> {
        let Some(author) = lock_owner(conn, POST_AUTHOR_SQL, post).await? else {
            return Ok(None);
        };
        let row: Option<(i16, i16)> = sqlx::query_as(LOCK_REMOVABLE_POST_SQL)
            .bind(post.as_i64())
            .bind(author)
            .fetch_optional(&mut *conn)
            .await?;
        let Some((state, kind)) = row else {
            return Ok(None);
        };
        let media: Vec<i64> = sqlx::query_scalar(MEDIA_IN_ORDER_SQL)
            .bind(post.as_i64())
            .fetch_all(&mut *conn)
            .await?;
        let mut ascending = media.clone();
        ascending.sort_unstable();
        for m in ascending {
            self.inner.media.release(conn, Id::from_i64(m)).await?;
        }
        sqlx::query(REMOVE_POST_SQL)
            .bind(post.as_i64())
            .execute(&mut *conn)
            .await?;
        sqlx::query(DELETE_NOTIFICATIONS_OF_SQL)
            .bind(vec![post.as_i64()])
            .execute(&mut *conn)
            .await?;
        let author = Id::from_i64(author);
        if state == 1 && PostKind::from_i16(kind).is_some_and(counted) {
            self.inner.graph.adjust_post_count(conn, author, -1).await?;
        }
        Ok(Some(RemovedContent {
            owner_id: author,
            media_ids: media.into_iter().map(Id::from_i64).collect(),
            deleted_by_author: false,
        }))
    }

    async fn remove_comment(
        &self,
        conn: &mut PgConnection,
        comment: Id,
    ) -> Result<Option<RemovedContent>, sqlx::Error> {
        let Some(comment_author) = lock_owner(conn, COMMENT_AUTHOR_SQL, comment).await? else {
            return Ok(None);
        };
        let row: Option<(i64, i64)> = sqlx::query_as(LOCK_REMOVABLE_COMMENT_SQL)
            .bind(comment.as_i64())
            .bind(comment_author)
            .fetch_optional(&mut *conn)
            .await?;
        let Some((post, post_author)) = row else {
            return Ok(None);
        };
        sqlx::query(REMOVE_COMMENT_SQL)
            .bind(comment.as_i64())
            .execute(&mut *conn)
            .await?;
        sqlx::query(DELETE_COMMENT_NOTIFICATION_SQL)
            .bind(post_author)
            .bind(comment_author)
            .bind(post)
            .bind(comment.as_i64())
            .execute(&mut *conn)
            .await?;
        // The caller commits after this returns, so the count's delta cannot wait for the commit
        // as the comment routes' does: it goes into memory now. A caller that rolls back leaves
        // the count one low until the next reconcile.
        self.add_delta(
            Id::from_i64(post),
            Delta {
                comments: -1,
                ..Delta::default()
            },
        );
        Ok(Some(RemovedContent {
            owner_id: Id::from_i64(comment_author),
            media_ids: Vec::new(),
            deleted_by_author: false,
        }))
    }

    /// Removes an instant: it is marked removed, so no recipient can open it and it is absent to
    /// its author too, and its photo is released at once like a deleted one, which takes it from
    /// the author's assets and storage. An evidence hold, if one names the instant, alone keeps the
    /// bytes and the row for moderators; the hourly job ends the row when none does. The owner's
    /// `users` row is taken first, as for a post, when it still exists: the tombstone of an erased
    /// author can be removed too.
    async fn remove_instant(
        &self,
        conn: &mut PgConnection,
        instant: Id,
    ) -> Result<Option<RemovedContent>, sqlx::Error> {
        let author: Option<i64> = sqlx::query_scalar(INSTANT_OWNER_SQL)
            .bind(instant.as_i64())
            .fetch_optional(&mut *conn)
            .await?;
        let Some(author) = author else {
            return Ok(None);
        };
        // An author who is gone has no row to lock, and the removal goes on without it.
        sqlx::query_scalar::<_, i32>(LOCK_OWNER_SQL)
            .bind(author)
            .fetch_optional(&mut *conn)
            .await?;
        let row: Option<(i64, i16)> = sqlx::query_as(LOCK_REMOVABLE_INSTANT_SQL)
            .bind(instant.as_i64())
            .bind(author)
            .fetch_optional(&mut *conn)
            .await?;
        let Some((media, state)) = row else {
            return Ok(None);
        };
        sqlx::query(REMOVE_INSTANT_SQL)
            .bind(instant.as_i64())
            .execute(&mut *conn)
            .await?;
        self.inner.media.release(conn, Id::from_i64(media)).await?;
        Ok(Some(RemovedContent {
            owner_id: Id::from_i64(author),
            media_ids: vec![Id::from_i64(media)],
            // State 5: deleted by its author, or archived out.
            deleted_by_author: state == 5,
        }))
    }

    /// Restricts a post in the caller's transaction (CONTEXT: restriction) and answers its
    /// owner; None for a deleted or missing post. Restricting twice changes nothing. The owner's
    /// `users` row is taken first, as in `remove_by_moderation`, under the same contract.
    pub async fn restrict_post(
        &self,
        conn: &mut PgConnection,
        post_id: Id,
    ) -> Result<Option<Id>, sqlx::Error> {
        let Some(author) = lock_owner(conn, POST_AUTHOR_SQL, post_id).await? else {
            return Ok(None);
        };
        let owner: Option<i64> = sqlx::query_scalar(RESTRICT_SQL)
            .bind(post_id.as_i64())
            .bind(author)
            .fetch_optional(&mut *conn)
            .await?;
        Ok(owner.map(Id::from_i64))
    }

    /// The media of a post in position order, or of every post of a user, any state but deleted;
    /// none for any other target.
    pub async fn media_of(
        &self,
        target_type: TargetType,
        target_id: Id,
    ) -> Result<Vec<Id>, sqlx::Error> {
        let sql = match target_type {
            TargetType::Post => POST_MEDIA_SQL,
            TargetType::User => USER_MEDIA_SQL,
            TargetType::Instant => INSTANT_MEDIA_SQL,
            TargetType::Comment | TargetType::Note | TargetType::Message | TargetType::Unknown => {
                return Ok(Vec::new());
            }
        };
        let ids: Vec<i64> = sqlx::query_scalar(sql)
            .bind(target_id.as_i64())
            .fetch_all(self.pool())
            .await?;
        Ok(ids.into_iter().map(Id::from_i64).collect())
    }

    /// The user who owns a post or a comment in any state but deleted, or a user themselves;
    /// None otherwise, and for a message or an unknown target.
    pub async fn owner_of(
        &self,
        target_type: TargetType,
        target_id: Id,
    ) -> Result<Option<Id>, sqlx::Error> {
        let sql = match target_type {
            TargetType::Post => POST_OWNER_SQL,
            TargetType::Comment => COMMENT_OWNER_SQL,
            TargetType::User => USER_OWNER_SQL,
            TargetType::Note => return self.note_owner(target_id).await,
            TargetType::Instant => INSTANT_OWNER_SQL,
            TargetType::Message | TargetType::Unknown => return Ok(None),
        };
        let owner: Option<i64> = sqlx::query_scalar(sql)
            .bind(target_id.as_i64())
            .fetch_optional(self.pool())
            .await?;
        Ok(owner.map(Id::from_i64))
    }
}
