//! Engagement with a post: likes and unlikes, not interested and shares (DESIGN 4.4.3). Each
//! write runs in a task of its own and in one transaction that first locks the users rows of
//! the author and the viewer in ascending id order and the viewer's follow row of the author,
//! then reads the post under the
//! visibility rule of THREAT-MODEL section 6, holding it `FOR SHARE` so neither a block, an
//! unfollow nor a delete can pass between that read and the write; a post the viewer may not
//! see answers 404 exactly like a missing one. An unlike removes the caller's own like without
//! any of them. Counter deltas enter memory with the commit, and `SocialEvent::Engaged` goes out
//! after it, only for a write that changed something.

use sn_accounts::CurrentUser;
use sn_core::{ApiError, EngagementKind, ErrorCode, Id, SocialEvent};
use sqlx::PgConnection;

use crate::Social;
use crate::counters::Delta;
use crate::write::{finish, not_found};

/// Post `p` of author `u` is one viewer $1 may engage with: published, its author active, a
/// story not expired, and the viewer the author or (the author public or followed by the
/// viewer, and no block between them in either direction). Unlike `HYDRATE_SQL`, the author's
/// own waiting, failed or removed posts are left out: none of them can be engaged with.
macro_rules! engage_rule {
    () => {
        "p.state = 1 AND u.state = 0 AND (p.kind <> 4 OR p.expires_at > now()) \
         AND (p.author_id = $1 OR ((NOT u.is_private OR EXISTS (SELECT 1 FROM follows vf \
           WHERE vf.follower_id = $1 AND vf.followee_id = u.id)) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 AND vb.blocked_id = u.id) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = u.id AND vb.blocked_id = $1)))"
    };
}
pub(crate) use engage_rule;

/// The author of post $2 when viewer $1 may engage with it.
pub(crate) const ENGAGE_SQL: &str = concat!(
    "SELECT p.author_id FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = $2 AND ",
    engage_rule!()
);
/// The posts among $2 viewer $1 may engage with, which a counter stream follows.
pub(crate) const ENGAGE_MANY_SQL: &str = concat!(
    "SELECT p.id FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = ANY($2) AND ",
    engage_rule!()
);

/// The author of post $1, whatever its state, which never changes.
const POST_AUTHOR_SQL: &str = "SELECT author_id FROM posts WHERE id = $1";
/// A share lock on the viewer's users row $1, which every block of the viewer takes `FOR
/// UPDATE`, when the viewer is active. A request that passed the session layer
/// before a deletion request or a suspension committed finds no row here once it has the lock
/// (the row is rechecked after the wait), so it writes nothing.
const LOCK_VIEWER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 AND state = 0 FOR SHARE";
/// A key share lock on the author's users row $1: the lock the foreign keys of the write's
/// notification take on it later, taken here in its place in the order. It conflicts only with
/// `FOR UPDATE` (a block, a purge), not with the author's own updates nor with other writes.
const LOCK_AUTHOR_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE";
/// A share lock on the follow row of follower $1 and followee $2 when there is one, which an
/// unfollow and a remove follower delete.
const LOCK_FOLLOW_SQL: &str =
    "SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2 FOR SHARE";

const INSERT_LIKE_SQL: &str =
    "INSERT INTO likes (post_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";
/// Removes the caller's own like whatever the post's visibility, returning the post's author.
const DELETE_LIKE_SQL: &str = "DELETE FROM likes l USING posts p \
     WHERE l.post_id = $1 AND l.user_id = $2 AND p.id = l.post_id RETURNING p.author_id";
const INSERT_NOT_INTERESTED_SQL: &str =
    "INSERT INTO not_interested (user_id, post_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";

/// Maps a database error; a lock wait cut by a lock timeout (SQLSTATE 55P03, which only a
/// comment's bounded lock phase sets) is 503 `unavailable`, nothing having been written.
pub(crate) fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| match &e {
        sqlx::Error::Database(d) if d.code().as_deref() == Some("55P03") => busy(),
        _ => sn_db::map_err(context, e),
    }
}

/// An engagement that could not take its turn or its locks in time: try again shortly.
pub(crate) fn busy() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "the post is busy, try again shortly",
    )
}

impl Social {
    /// The author of `post` when `viewer` may engage with it, read and held `FOR SHARE` on
    /// `conn` until its transaction ends; 404 otherwise (THREAT-MODEL T10). Before anything else
    /// it locks the users rows of the author (`FOR KEY SHARE`) and the viewer (`FOR SHARE`) in
    /// ascending id order, the order in which a block and a purge take theirs `FOR UPDATE`, so
    /// the foreign key checks of the write's later inserts take no new lock on them and a block
    /// or purge either commits first and is seen or waits for this write. Then it share locks
    /// the viewer's follow row of the author when there is one, which an unfollow or a remove
    /// follower deletes. Neither lock conflicts with the author's own updates (a privacy change
    /// included) nor with another viewer's write (see the crate's lock order).
    pub(crate) async fn engage_lock(
        &self,
        conn: &mut PgConnection,
        viewer: Id,
        post: Id,
    ) -> Result<Id, ApiError> {
        let author: Option<i64> = sqlx::query_scalar(POST_AUTHOR_SQL)
            .bind(post.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("reading a post"))?;
        let author = author.ok_or_else(not_found)?;
        let mut rows = vec![(viewer.as_i64(), LOCK_VIEWER_SQL)];
        if author != viewer.as_i64() {
            rows.push((author, LOCK_AUTHOR_SQL));
        }
        rows.sort_unstable_by_key(|(id, _)| *id);
        for (id, sql) in rows {
            // A user removed while this write waited on their row (a purge) leaves nothing to
            // engage with or as.
            sqlx::query_scalar::<_, i32>(sql)
                .bind(id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(db("locking the users of an engagement"))?
                .ok_or_else(not_found)?;
        }
        if author != viewer.as_i64() {
            sqlx::query(LOCK_FOLLOW_SQL)
                .bind(viewer.as_i64())
                .bind(author)
                .execute(&mut *conn)
                .await
                .map_err(db("locking the follow of an engagement"))?;
        }
        let sql = sqlx::AssertSqlSafe(format!("{ENGAGE_SQL} FOR SHARE OF p"));
        let author: Option<i64> = sqlx::query_scalar(sql)
            .bind(viewer.as_i64())
            .bind(post.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("reading a post"))?;
        let author = author.map(Id::from_i64).ok_or_else(not_found)?;
        self.seam("engage_locked").await;
        Ok(author)
    }

    /// The author of `post` when `viewer` may engage with it, read without a lock; 404 otherwise.
    pub(crate) async fn engage_check(&self, viewer: Id, post: Id) -> Result<Id, ApiError> {
        let author: Option<i64> = sqlx::query_scalar(ENGAGE_SQL)
            .bind(viewer.as_i64())
            .bind(post.as_i64())
            .fetch_optional(self.pool())
            .await
            .map_err(db("reading a post"))?;
        author.map(Id::from_i64).ok_or_else(not_found)
    }

    /// Tells the author about a like, or with `comment` about a comment, in the caller's
    /// transaction; `Graph::notify` skips the author's own and blocked actors.
    pub(crate) async fn notify(
        &self,
        conn: &mut PgConnection,
        author: Id,
        actor: Id,
        post: Id,
        comment: Option<Id>,
    ) -> Result<(), sqlx::Error> {
        let kind = if comment.is_some() {
            sn_graph::NotificationKind::Comment
        } else {
            sn_graph::NotificationKind::Like
        };
        self.inner
            .graph
            .notify(
                conn,
                sn_graph::NewNotification {
                    user_id: author,
                    kind,
                    actor_id: Some(actor),
                    post_id: Some(post),
                    comment_id: comment,
                    statement_id: None,
                    report_id: None,
                },
            )
            .await
            .map(|_| ())
    }

    pub(crate) fn engaged(
        &self,
        viewer: Id,
        post: Id,
        author: Id,
        kind: EngagementKind,
        request_id: Option<[u8; 16]>,
    ) {
        self.emit(SocialEvent::Engaged {
            viewer_id: viewer,
            post_id: Some(post),
            author_id: author,
            kind,
            request_id,
        });
    }

    /// `PUT /posts/{post_id}/like`: idempotent. A new like notifies the author (a repeat within
    /// 24 hours notifies once, `Graph::notify`), adds one to the count and is an engagement.
    pub(crate) async fn like(
        &self,
        user: &CurrentUser,
        post: Id,
        request_id: Option<[u8; 16]>,
    ) -> Result<(), ApiError> {
        let (social, viewer) = (self.clone(), user.user_id);
        finish(
            "liking a post",
            tokio::spawn(async move {
                let mut tx = social.pool().begin().await.map_err(db("starting a like"))?;
                let author = social.engage_lock(&mut tx, viewer, post).await?;
                let added = sqlx::query(INSERT_LIKE_SQL)
                    .bind(post.as_i64())
                    .bind(viewer.as_i64())
                    .execute(&mut *tx)
                    .await
                    .map_err(db("saving a like"))?
                    .rows_affected()
                    == 1;
                if added {
                    social
                        .notify(&mut tx, author, viewer, post, None)
                        .await
                        .map_err(db("notifying a like"))?;
                }
                let delta = Delta {
                    likes: i64::from(added),
                    ..Delta::default()
                };
                social
                    .commit_with_delta(tx, post, delta)
                    .await
                    .map_err(db("committing a like"))?;
                if added {
                    social.engaged(viewer, post, author, EngagementKind::Like, request_id);
                }
                Ok(())
            }),
        )
        .await
    }

    /// `DELETE /posts/{post_id}/like`: removes the caller's own like whatever the post's
    /// visibility, taking one from the count; it is an engagement only on a post the caller may
    /// still engage with. Without a like it is
    /// idempotent for a viewer who may engage with the post and 404 for anyone else, so it
    /// tells nothing about a post the caller cannot see.
    pub(crate) async fn unlike(&self, user: &CurrentUser, post: Id) -> Result<(), ApiError> {
        let (social, viewer) = (self.clone(), user.user_id);
        finish(
            "unliking a post",
            tokio::spawn(async move {
                let mut tx = social
                    .pool()
                    .begin()
                    .await
                    .map_err(db("starting an unlike"))?;
                let removed: Option<i64> = sqlx::query_scalar(DELETE_LIKE_SQL)
                    .bind(post.as_i64())
                    .bind(viewer.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db("removing a like"))?;
                let Some(author) = removed.map(Id::from_i64) else {
                    let _ = tx.rollback().await;
                    return social.engage_check(viewer, post).await.map(|_| ());
                };
                // A like removed from a post the caller can no longer see is no engagement.
                let seen: Option<i64> = sqlx::query_scalar(ENGAGE_SQL)
                    .bind(viewer.as_i64())
                    .bind(post.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db("reading a post"))?;
                let delta = Delta {
                    likes: -1,
                    ..Delta::default()
                };
                social
                    .commit_with_delta(tx, post, delta)
                    .await
                    .map_err(db("committing an unlike"))?;
                if seen.is_some() {
                    social.engaged(viewer, post, author, EngagementKind::Unlike, None);
                }
                Ok(())
            }),
        )
        .await
    }

    /// `POST /posts/{post_id}/not-interested`: idempotent. A new mark is an engagement and
    /// changes the viewer's hidden set, which the feeds read.
    pub(crate) async fn mark_not_interested(
        &self,
        user: &CurrentUser,
        post: Id,
        request_id: Option<[u8; 16]>,
    ) -> Result<(), ApiError> {
        let (social, viewer) = (self.clone(), user.user_id);
        finish(
            "marking a post not interested",
            tokio::spawn(async move {
                let mut tx = social
                    .pool()
                    .begin()
                    .await
                    .map_err(db("starting a not interested mark"))?;
                let author = social.engage_lock(&mut tx, viewer, post).await?;
                let added = sqlx::query(INSERT_NOT_INTERESTED_SQL)
                    .bind(viewer.as_i64())
                    .bind(post.as_i64())
                    .execute(&mut *tx)
                    .await
                    .map_err(db("saving a not interested mark"))?
                    .rows_affected()
                    == 1;
                tx.commit()
                    .await
                    .map_err(db("committing a not interested mark"))?;
                if added {
                    social.engaged(
                        viewer,
                        post,
                        author,
                        EngagementKind::NotInterested,
                        request_id,
                    );
                    social.emit(SocialEvent::HiddenChanged { user_id: viewer });
                }
                Ok(())
            }),
        )
        .await
    }

    /// `POST /posts/{post_id}/share`: every share through the share button is an engagement;
    /// nothing is stored besides it.
    pub(crate) async fn share(
        &self,
        user: &CurrentUser,
        post: Id,
        request_id: Option<[u8; 16]>,
    ) -> Result<(), ApiError> {
        let author = self.engage_check(user.user_id, post).await?;
        self.engaged(
            user.user_id,
            post,
            author,
            EngagementKind::Share,
            request_id,
        );
        Ok(())
    }
}
