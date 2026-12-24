//! A user's purge and export in this crate (DESIGN 6.2, step 3 of `user.purge`).
//!
//! `purge_user` runs one user in one transaction, in this lock order:
//!
//! 1. the purged user's `users` row `FOR UPDATE`, and no other `users` row;
//! 2. the user's posts, every state, `FOR UPDATE` in ascending id order;
//! 3. the media of those posts still holding them, released through the port in ascending id;
//! 4. the comments the user wrote and the comments on the user's posts, locked in ascending id
//!    order and deleted;
//! 5. the likes and not interested marks the user made or that are on the user's posts;
//!    The user's note and the likes the user gave to notes go here too, after the likes of posts.
//! 6. the notifications about the user's posts and the like and comment notifications the user
//!    caused on posts whose likes or comments step 4 or 5 deleted, locked in ascending id order
//!    and deleted;
//! 7. the counter rows of those posts, locked in ascending post id and deleted;
//! 8. the posts themselves, whose media rows go with them.
//!
//! An engagement write touching the user locks the user's row before anything else, so it either
//! holds it and the purge waits at step 1, or waits on it and finds the user's content gone. A
//! comment delete takes the comment row and then its notification, and a post delete or a story
//! expiry takes the post row, then its media, then its notifications in ascending id order: both
//! take a comment or a post before a notification, as the purge does, and every delete of
//! several notifications locks them in ascending id order, so none of them waits on the purge
//! in a circle. The counter flush locks `post_counters` rows in ascending post id too, and takes
//! no other row. Follows are not deleted here: `Graph::purge_user` deletes them in step 4 of
//! `user.purge`, where it keeps the follower bitmaps and counters right.

use std::collections::HashMap;

use serde_json::{Value, json};
use sn_core::{Id, SocialEvent, Timestamp};

use crate::Social;
use crate::counters::Delta;
use crate::reads::{kind_name, rfc3339, state_name};

const LOCK_USER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE";
const LOCK_POSTS_SQL: &str =
    "SELECT id, state FROM posts WHERE author_id = $1 ORDER BY id FOR UPDATE";
const MEDIA_OF_POSTS_SQL: &str =
    "SELECT media_id FROM post_media WHERE post_id = ANY($1) ORDER BY media_id";
/// The comments user $1 wrote and those on posts $2, locked in ascending id order and deleted,
/// each with its post, its post's author and whether it was visible.
const DELETE_COMMENTS_SQL: &str = "WITH doomed AS ( \
       SELECT c.id FROM comments c WHERE c.id IN ( \
         SELECT id FROM comments WHERE author_id = $1 \
         UNION ALL SELECT id FROM comments WHERE post_id = ANY($2)) \
       ORDER BY c.id FOR UPDATE OF c) \
     DELETE FROM comments c USING doomed, posts p \
     WHERE c.id = doomed.id AND p.id = c.post_id \
     RETURNING c.post_id, p.author_id, c.author_id, c.state = 1";
/// The likes user $1 made and those on posts $2, each with its post, its post's author and its
/// liker.
const DELETE_LIKES_SQL: &str = "DELETE FROM likes l USING posts p \
     WHERE (l.post_id, l.user_id) IN (SELECT post_id, user_id FROM likes \
       WHERE user_id = $1 OR post_id = ANY($2) ORDER BY post_id, user_id FOR UPDATE) \
       AND p.id = l.post_id \
     RETURNING l.post_id, p.author_id, l.user_id";
/// Locked in ascending (post, user), the order of `Accounts::purge_user`'s cascade locks.
const DELETE_NOT_INTERESTED_SQL: &str = "DELETE FROM not_interested \
     WHERE (post_id, user_id) IN (SELECT post_id, user_id FROM not_interested \
       WHERE user_id = $1 OR post_id = ANY($2) ORDER BY post_id, user_id FOR UPDATE)";
/// The notifications about posts $1, and those of kind like or comment that actor $2 caused to
/// the authors $3 about their posts $4, through `notifications_post` and `notifications_dedup`.
const NOTIFICATIONS_SQL: &str = "SELECT id FROM notifications WHERE post_id = ANY($1) \
     UNION SELECT n.id FROM unnest($3::bigint[], $4::bigint[]) AS t(user_id, post_id) \
       JOIN notifications n ON n.user_id = t.user_id AND n.actor_id = $2 AND n.kind IN (1, 2) \
         AND coalesce(n.post_id, 0) = t.post_id";
const DELETE_NOTIFICATIONS_SQL: &str = "DELETE FROM notifications WHERE id IN ( \
     SELECT id FROM notifications WHERE id = ANY($1) ORDER BY id FOR UPDATE)";
/// The counter rows of posts $1, locked in ascending post id, the flush's order, and deleted
/// before the posts so their cascade finds none to lock in an order of its own.
const DELETE_COUNTERS_SQL: &str = "DELETE FROM post_counters WHERE post_id IN ( \
     SELECT post_id FROM post_counters WHERE post_id = ANY($1) ORDER BY post_id FOR UPDATE)";
const DELETE_POSTS_SQL: &str = "DELETE FROM posts WHERE id = ANY($1)";

const EXPORT_POSTS_SQL: &str = "SELECT p.id, p.kind, p.state, p.caption, p.created_at, \
       p.published_at, p.expires_at, \
       coalesce((SELECT array_agg(pm.media_id ORDER BY pm.position) FROM post_media pm \
         WHERE pm.post_id = p.id), '{}') \
     FROM posts p WHERE p.author_id = $1 AND p.state <> 3 \
       AND (p.kind <> 4 OR p.state <> 1 OR p.expires_at > now()) ORDER BY p.id";
const EXPORT_COMMENTS_SQL: &str = "SELECT id, post_id, body, state, created_at FROM comments \
     WHERE author_id = $1 AND state <> 3 ORDER BY id";
const EXPORT_LIKES_SQL: &str =
    "SELECT post_id, created_at FROM likes WHERE user_id = $1 ORDER BY created_at, post_id";
const EXPORT_NOT_INTERESTED_SQL: &str = "SELECT post_id, created_at FROM not_interested \
     WHERE user_id = $1 ORDER BY created_at, post_id";

type ExportPost = (
    i64,
    i16,
    i16,
    String,
    Timestamp,
    Option<Timestamp>,
    Option<Timestamp>,
    Vec<i64>,
);

impl Social {
    /// Deletes everything of `user_id` in this crate, in the order of the module's text, in one
    /// transaction for this one user; a second run finds nothing and changes nothing. The counts
    /// of other users' posts lose the user's likes and visible comments as deltas after the
    /// commit, and each published post of the user leaves the feeds by `PostGone`.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let user = user_id.as_i64();
        let mut tx = self.pool().begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let found: Option<i32> = sqlx::query_scalar(LOCK_USER_SQL)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_none() {
            // No users row: every row of this crate that named the user went with it.
            tx.rollback().await?;
            return Ok(());
        }
        let posts: Vec<(i64, i16)> = sqlx::query_as(LOCK_POSTS_SQL)
            .bind(user)
            .fetch_all(&mut *tx)
            .await?;
        let ids: Vec<i64> = posts.iter().map(|(id, _)| *id).collect();
        // A deleted or removed post released its media when it left that state.
        let holding: Vec<i64> = posts
            .iter()
            .filter(|(_, state)| matches!(state, 0 | 1 | 4))
            .map(|(id, _)| *id)
            .collect();
        let media: Vec<i64> = sqlx::query_scalar(MEDIA_OF_POSTS_SQL)
            .bind(&holding)
            .fetch_all(&mut *tx)
            .await?;
        for m in media {
            self.inner.media.release(&mut tx, Id::from_i64(m)).await?;
        }
        let mut deltas: HashMap<i64, Delta> = HashMap::new();
        let mut caused: Vec<(i64, i64)> = Vec::new();
        let comments: Vec<(i64, i64, i64, bool)> = sqlx::query_as(DELETE_COMMENTS_SQL)
            .bind(user)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
        for (post, post_author, author, visible) in comments {
            if post_author != user {
                if visible {
                    deltas.entry(post).or_default().comments -= 1;
                }
                if author == user {
                    caused.push((post_author, post));
                }
            }
        }
        let likes: Vec<(i64, i64, i64)> = sqlx::query_as(DELETE_LIKES_SQL)
            .bind(user)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
        for (post, post_author, liker) in likes {
            if post_author != user && liker == user {
                deltas.entry(post).or_default().likes -= 1;
                caused.push((post_author, post));
            }
        }
        sqlx::query(DELETE_NOT_INTERESTED_SQL)
            .bind(user)
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        Social::purge_notes(&mut tx, user_id).await?;
        caused.sort_unstable();
        caused.dedup();
        let (authors, their_posts): (Vec<i64>, Vec<i64>) = caused.into_iter().unzip();
        let notifications: Vec<i64> = sqlx::query_scalar(NOTIFICATIONS_SQL)
            .bind(&ids)
            .bind(user)
            .bind(&authors)
            .bind(&their_posts)
            .fetch_all(&mut *tx)
            .await?;
        if !notifications.is_empty() {
            sqlx::query(DELETE_NOTIFICATIONS_SQL)
                .bind(&notifications)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(DELETE_COUNTERS_SQL)
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        sqlx::query(DELETE_POSTS_SQL)
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        self.commit_with_deltas(tx, &deltas).await?;
        for (post, state) in posts {
            if state == 1 {
                self.emit(SocialEvent::PostGone {
                    post_id: Id::from_i64(post),
                    author_id: user_id,
                });
            }
        }
        // Instants are in no feed and name the user in their own tables only.
        self.purge_instants(user_id).await?;
        Ok(())
    }

    /// The user's own data in this crate: their posts in every state but deleted, with their
    /// media ids, less a published story past its expiry, which no read serves; the comments
    /// they wrote; the posts they liked and marked not interested. Nothing another user wrote,
    /// liked or marked is in it.
    pub async fn export_user(&self, user_id: Id) -> Result<Value, sqlx::Error> {
        let user = user_id.as_i64();
        let posts: Vec<ExportPost> = sqlx::query_as(EXPORT_POSTS_SQL)
            .bind(user)
            .fetch_all(self.pool())
            .await?;
        let comments: Vec<(i64, i64, String, i16, Timestamp)> = sqlx::query_as(EXPORT_COMMENTS_SQL)
            .bind(user)
            .fetch_all(self.pool())
            .await?;
        let marks = |sql: &'static str| async move {
            let rows: Vec<(i64, Timestamp)> = sqlx::query_as(sql)
                .bind(user)
                .fetch_all(self.pool())
                .await?;
            Ok::<Vec<Value>, sqlx::Error>(
                rows.into_iter()
                    .map(|(post, at)| json!({"post_id": post.to_string(), "created_at": rfc3339(at)}))
                    .collect(),
            )
        };
        let likes = marks(EXPORT_LIKES_SQL).await?;
        let not_interested = marks(EXPORT_NOT_INTERESTED_SQL).await?;
        let posts: Vec<Value> = posts
            .into_iter()
            .map(
                |(id, kind, state, caption, created, published, expires, media)| {
                    json!({
                        "id": id.to_string(),
                        "kind": kind_name(kind),
                        "state": state_name(state),
                        "caption": caption,
                        "media_ids": media.iter().map(i64::to_string).collect::<Vec<_>>(),
                        "created_at": rfc3339(created),
                        "published_at": published.map(rfc3339),
                        "expires_at": expires.map(rfc3339),
                    })
                },
            )
            .collect();
        let comments: Vec<Value> = comments
            .into_iter()
            .map(|(id, post, body, state, created)| {
                json!({
                    "id": id.to_string(),
                    "post_id": post.to_string(),
                    "body": body,
                    "state": if state == 1 { "visible" } else { "removed" },
                    "created_at": rfc3339(created),
                })
            })
            .collect();
        let instants = self.export_instants(user_id).await?;
        let mut out = json!({
            "posts": posts,
            "comments": comments,
            "likes": likes,
            "not_interested": not_interested,
            "instants": instants,
        });
        if let (Some(out), Value::Object(notes)) =
            (out.as_object_mut(), self.export_notes(user_id).await?)
        {
            out.extend(notes);
        }
        Ok(out)
    }
}
