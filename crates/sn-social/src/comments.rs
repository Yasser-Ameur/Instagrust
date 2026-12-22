//! Comments (DESIGN 4.4.3, THREAT-MODEL section 6, row Comment): a comment is seen by a viewer
//! who can see its post, while it is visible and its author is active and not in a block with
//! the viewer; it is written by a viewer who can see the post, and deleted by its author or the
//! post's author whatever blocks lie between them. A comment the viewer may not see answers 404
//! exactly like a missing one.

use serde::Serialize;
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, EngagementKind, ErrorCode, Id, Timestamp};

use std::sync::Arc;
use std::time::Duration;

use crate::Social;
use crate::counters::Delta;
use crate::engage::{busy, db, engage_rule};
use crate::reads::{parse_avatar, rfc3339};
use crate::write::finish;

/// A comment body holds 1 to 2,200 characters (DESIGN 4.3.6).
pub(crate) const BODY_MAX_CHARS: usize = 2200;

/// CommentView of DESIGN 4.4.2.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct CommentView {
    pub(crate) id: Id,
    pub(crate) post_id: Id,
    pub(crate) author: UserBrief,
    pub(crate) body: String,
    pub(crate) created_at: String,
}

/// Whether viewer $1 sees comment $2, read without a lock: the comment visible, its author `cu`
/// active and in no block with the viewer, and its post `p` (author `u`) one the viewer may
/// engage with, by the same rule as every engagement write.
const COMMENT_SEEN_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 \
     FROM comments c JOIN users cu ON cu.id = c.author_id JOIN posts p ON p.id = c.post_id \
     JOIN users u ON u.id = p.author_id \
     WHERE c.id = $2 AND c.state = 1 AND cu.state = 0 \
     AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = $1 AND b.blocked_id = cu.id) \
     AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = cu.id AND b.blocked_id = $1) \
     AND ",
    engage_rule!(),
    ")"
);

/// Comment $1 when caller $2 wrote it or its post, the comment visible and the post not deleted,
/// locked for the delete. Ownership alone decides: no block or visibility term, so removing your
/// own content never depends on who can see it. Someone else's request takes no lock.
const LOCK_OWN_COMMENT_SQL: &str = "SELECT c.post_id, p.author_id, c.author_id \
     FROM comments c JOIN posts p ON p.id = c.post_id \
     WHERE c.id = $1 AND c.state = 1 AND p.state <> 3 AND $2 IN (c.author_id, p.author_id) \
     FOR UPDATE OF c";
const DELETE_COMMENT_SQL: &str = "UPDATE comments SET state = 3 WHERE id = $1";
/// The notification about the comment, which went to the post's author $1 from the comment's
/// author $2 about post $3, through `notifications_dedup`.
pub(crate) const DELETE_COMMENT_NOTIFICATION_SQL: &str = "DELETE FROM notifications \
     WHERE user_id = $1 AND actor_id = $2 AND kind = 2 AND coalesce(post_id, 0) = $3 \
       AND comment_id = $4";

/// Serialises the comments of one post across processes, so their ids follow commit order and
/// a page's cursor never passes a comment still to commit: taken before the id is minted, held
/// to the commit. The single bigint key form keyed on the whole post id, so no two posts share
/// a key. The other single key locks of the repo (7001 the audit chain, 727001 the test
/// databases, 727100 to 728123 the CLI ids, 728200 to 729223 `snd serve`, 4242 in sn-graph's
/// tests) are all below 2^22,
/// the smallest id minted after the first millisecond of `EPOCH_UNIX_MS`, so no post id meets
/// them. Within a process the post's comment queue (`CommentTurn`) orders the commenters before
/// they take a connection, so this lock is met uncontended there. A comment takes it after the
/// viewer, follow and post locks and before `Graph::notify` takes 7004.
const COMMENT_ORDER_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1)";
/// The longest a commenter waits for its turn on a post (design choice): past it the comment
/// answers 503 `unavailable`.
const COMMENT_TURN_WAIT: Duration = Duration::from_secs(3);
/// The longest a commenter holding its turn waits for its locks, the users, follow, post and
/// order locks (design choice): past it the comment answers 503 and gives up its turn, so one
/// commenter whose row is held elsewhere never holds up the post's other commenters.
const COMMENT_LOCK_WAIT: Duration = Duration::from_secs(1);
/// The lock timeout of a comment's lock phase, `COMMENT_LOCK_WAIT` on the database's side.
const COMMENT_LOCK_TIMEOUT_SQL: &str = "SELECT set_config('lock_timeout', '1000ms', true)";
/// Lifts the lock timeout once the comment holds its locks.
const NO_LOCK_TIMEOUT_SQL: &str = "SELECT set_config('lock_timeout', '0', true)";

const INSERT_COMMENT_SQL: &str = "INSERT INTO comments (id, post_id, author_id, body) \
     VALUES ($1, $2, $3, $4) RETURNING created_at";
const BRIEF_SQL: &str =
    "SELECT username, display_name, avatar::text, is_private FROM users WHERE id = $1";

/// The visible comments of post $2 for viewer $1 after comment id $3, oldest first, each with
/// its author, in one statement through `comments_post`. The LIMIT is an integer literal.
fn list_sql(limit: i64) -> String {
    format!(
        "SELECT c.id, c.body, c.created_at, cu.id, cu.username, cu.display_name, cu.avatar::text, \
           cu.is_private \
         FROM comments c JOIN users cu ON cu.id = c.author_id \
         WHERE c.post_id = $2 AND c.state = 1 AND c.id > $3 AND cu.state = 0 \
           AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = $1 AND b.blocked_id = cu.id) \
           AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = cu.id AND b.blocked_id = $1) \
         ORDER BY c.id LIMIT {limit}"
    )
}

type ListRow = (
    i64,
    String,
    Timestamp,
    i64,
    String,
    String,
    Option<String>,
    bool,
);

pub(crate) fn comment_not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such comment")
}

/// One commenter's turn in its post's comment queue, held from before its connection to its
/// commit. The queue's entry leaves the map with its last holder or waiter, so the map holds
/// one entry per post with a comment in flight and never more than the comments in flight.
pub(crate) struct CommentTurn {
    social: Social,
    post: i64,
    queue: Arc<tokio::sync::Mutex<()>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for CommentTurn {
    fn drop(&mut self) {
        drop(self.guard.take());
        let mut queues = self
            .social
            .inner
            .comment_queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The map's handle and this one: nobody else holds or waits for the queue, and nobody
        // can start to, since a new handle is taken only under the map's lock.
        if Arc::strong_count(&self.queue) == 2 {
            queues.remove(&self.post);
        }
    }
}

impl Social {
    /// How many posts have a comment queue, that is a comment in flight.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn comment_queues_in_use(&self) -> usize {
        self.inner
            .comment_queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Waits for `post`'s turn, at most `COMMENT_TURN_WAIT`: the comments of one post take
    /// their turns one at a time, in arrival order (tokio's mutex is fair); 503 past the wait.
    pub(crate) async fn comment_turn(&self, post: Id) -> Result<CommentTurn, ApiError> {
        let queue = self
            .inner
            .comment_queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(post.as_i64())
            .or_default()
            .clone();
        // Built before the wait, so a wait given up still leaves the map through its drop.
        let mut turn = CommentTurn {
            social: self.clone(),
            post: post.as_i64(),
            queue: queue.clone(),
            guard: None,
        };
        let guard = tokio::time::timeout(COMMENT_TURN_WAIT, queue.lock_owned())
            .await
            .map_err(|_| busy())?;
        turn.guard = Some(guard);
        Ok(turn)
    }

    /// One page of `post`'s comments for `viewer`, oldest first: at most `limit` after comment
    /// `after`, and whether more follow. 404 for a post the viewer may not engage with.
    pub(crate) async fn comment_page(
        &self,
        viewer: &CurrentUser,
        post: Id,
        after: Option<Id>,
        limit: u32,
    ) -> Result<(Vec<CommentView>, bool), ApiError> {
        self.engage_check(viewer.user_id, post).await?;
        let rows: Vec<ListRow> =
            sqlx::query_as(sqlx::AssertSqlSafe(list_sql(i64::from(limit) + 1)))
                .bind(viewer.user_id.as_i64())
                .bind(post.as_i64())
                .bind(after.map_or(0, Id::as_i64))
                .fetch_all(self.pool())
                .await
                .map_err(db("listing comments"))?;
        let more = rows.len() > usize::try_from(limit).unwrap_or(usize::MAX);
        let items = rows
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(
                |(id, body, created_at, author, username, display_name, avatar, is_private)| {
                    CommentView {
                        id: Id::from_i64(id),
                        post_id: post,
                        author: UserBrief {
                            id: Id::from_i64(author),
                            username,
                            display_name,
                            avatar: parse_avatar(avatar.as_deref()),
                            is_private,
                        },
                        body,
                        created_at: rfc3339(created_at),
                    }
                },
            )
            .collect();
        Ok((items, more))
    }

    /// `POST /posts/{post_id}/comments` with a body the caller validated: the comment, one more
    /// on the count, a notification to the post's author and an engagement. Runs in a task of
    /// its own.
    pub(crate) async fn add_comment(
        &self,
        user: &CurrentUser,
        post: Id,
        body: String,
        request_id: Option<[u8; 16]>,
    ) -> Result<CommentView, ApiError> {
        let (social, viewer) = (self.clone(), user.user_id);
        finish(
            "commenting",
            tokio::spawn(async move {
                // The post's queue before a connection: a commenter that waits holds none.
                let _turn = social.comment_turn(post).await?;
                let mut tx = social
                    .pool()
                    .begin()
                    .await
                    .map_err(db("starting a comment"))?;
                let author = tokio::time::timeout(COMMENT_LOCK_WAIT, async {
                    sqlx::query(COMMENT_LOCK_TIMEOUT_SQL)
                        .execute(&mut *tx)
                        .await
                        .map_err(db("bounding a comment's locks"))?;
                    let author = social.engage_lock(&mut tx, viewer, post).await?;
                    sqlx::query(COMMENT_ORDER_LOCK_SQL)
                        .bind(post.as_i64())
                        .execute(&mut *tx)
                        .await
                        .map_err(db("ordering a comment"))?;
                    sqlx::query(NO_LOCK_TIMEOUT_SQL)
                        .execute(&mut *tx)
                        .await
                        .map_err(db("bounding a comment's locks"))?;
                    Ok::<Id, ApiError>(author)
                })
                .await
                .map_err(|_| busy())??;
                let id = social.inner.ids.next_id().map_err(ApiError::from)?;
                social.seam("comment_minted").await;
                let created_at: Timestamp = sqlx::query_scalar(INSERT_COMMENT_SQL)
                    .bind(id.as_i64())
                    .bind(post.as_i64())
                    .bind(viewer.as_i64())
                    .bind(&body)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db("saving a comment"))?;
                let (username, display_name, avatar, is_private): (
                    String,
                    String,
                    Option<String>,
                    bool,
                ) = sqlx::query_as(BRIEF_SQL)
                    .bind(viewer.as_i64())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db("reading a comment's author"))?;
                social
                    .notify(&mut tx, author, viewer, post, Some(id))
                    .await
                    .map_err(db("notifying a comment"))?;
                let delta = Delta {
                    comments: 1,
                    ..Delta::default()
                };
                social
                    .commit_with_delta(tx, post, delta)
                    .await
                    .map_err(db("committing a comment"))?;
                social.engaged(viewer, post, author, EngagementKind::Comment, request_id);
                Ok(CommentView {
                    id,
                    post_id: post,
                    author: UserBrief {
                        id: viewer,
                        username,
                        display_name,
                        avatar: parse_avatar(avatar.as_deref()),
                        is_private,
                    },
                    body,
                    created_at: rfc3339(created_at),
                })
            }),
        )
        .await
    }

    /// `DELETE /comments/{comment_id}`: by the comment's author or the post's author, whatever
    /// blocks or follows lie between them; 403 for anyone else who sees the comment, 404 for one
    /// who does not. The comment's notification goes with it. Runs in a task of its own.
    pub(crate) async fn delete_comment(
        &self,
        user: &CurrentUser,
        comment: Id,
    ) -> Result<(), ApiError> {
        let (social, viewer) = (self.clone(), user.user_id);
        finish(
            "deleting a comment",
            tokio::spawn(async move {
                let mut tx = social
                    .pool()
                    .begin()
                    .await
                    .map_err(db("starting a comment delete"))?;
                let own: Option<(i64, i64, i64)> = sqlx::query_as(LOCK_OWN_COMMENT_SQL)
                    .bind(comment.as_i64())
                    .bind(viewer.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db("locking a comment"))?;
                let Some((post, post_author, comment_author)) = own else {
                    let seen: bool = sqlx::query_scalar(COMMENT_SEEN_SQL)
                        .bind(viewer.as_i64())
                        .bind(comment.as_i64())
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db("reading a comment"))?;
                    let _ = tx.rollback().await;
                    return Err(if seen {
                        ApiError::new(
                            ErrorCode::Forbidden,
                            "only the comment's author or the post's author deletes a comment",
                        )
                    } else {
                        comment_not_found()
                    });
                };
                sqlx::query(DELETE_COMMENT_SQL)
                    .bind(comment.as_i64())
                    .execute(&mut *tx)
                    .await
                    .map_err(db("deleting a comment"))?;
                sqlx::query(DELETE_COMMENT_NOTIFICATION_SQL)
                    .bind(post_author)
                    .bind(comment_author)
                    .bind(post)
                    .bind(comment.as_i64())
                    .execute(&mut *tx)
                    .await
                    .map_err(db("deleting a comment's notification"))?;
                let delta = Delta {
                    comments: -1,
                    ..Delta::default()
                };
                social
                    .commit_with_delta(tx, Id::from_i64(post), delta)
                    .await
                    .map_err(db("committing a comment delete"))
            }),
        )
        .await
    }
}
