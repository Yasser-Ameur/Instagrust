//! The writes: creating a post, publishing or failing a waiting one, deleting one, and the
//! avatar. Each runs in one transaction that ends in an explicit commit or rollback, in a task
//! of its own so a dropped request cannot stop it between its commit and its events, and builds
//! its answer from what that transaction read and wrote.

use std::collections::HashMap;

use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, ErrorCode, Id, ImageRef, MediaView, PostKind, SocialEvent, Timestamp};
use sqlx::PgConnection;

use crate::reads::{HYDRATE_SQL, HydrateRow, UNPUBLISHED_MAX, parse_avatar, rfc3339};
use crate::{PostView, Social};

/// At most 30 posts per user in any 24 hours, stories included (DESIGN 4.12).
pub(crate) const POSTS_PER_DAY: i64 = 30;
/// A photo post takes 1 to 10 `post_image` media; every other kind exactly one (DESIGN 4.4.3).
pub(crate) const PHOTO_MEDIA_MAX: usize = 10;
/// How long a story is served after it is published (PRD R18, design choice).
const STORY_HOURS: &str = "24 hours";
pub(crate) const CAPTION_MAX_CHARS: usize = 2200;
/// How often a write starts again when a medium changed state between the read of its views and
/// the lock of its row (design choice); states only move forward, so a second try settles it.
const ATTEMPTS: usize = 3;

/// The author's post creation lock: creations of one author run one at a time from the count of
/// the 30 posts rule to their commit, so the count sees every post committed before it. Class
/// 7005 (7001 is the audit chain, 7002 the job claims, 7003 the login burst check, 7004
/// notification repeats); the second key is the author id folded to 31 bits.
const CREATE_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(7005, $1)";
/// The publish lock, one for the whole database: a writer takes it right before it mints a
/// feed id and holds it to its commit, so the next feed id is minted only after the previous
/// publish is visible, and feed ids increase in commit order. Class 7006.
const PUBLISH_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(7006, 0)";
/// How long a writer waits for the publish lock before it gives up (design choice): a stalled
/// publish then costs each waiter at most this, never a pool connection for the length of the
/// stall. A create answers 503 with Retry-After; a settle fails and its job retries.
pub(crate) const PUBLISH_LOCK_WAIT: &str = "500ms";
const LOCK_TIMEOUT_SQL: &str = "SELECT set_config('lock_timeout', $1, true)";
/// The Retry-After of a 503 for a publish lock that stayed taken, in seconds.
const PUBLISH_BUSY_RETRY_S: u32 = 1;
/// How many transactions of one process may be on their way to the publish lock at once
/// (design choice): a create whose media are all ready, or a settle, takes a place before it
/// takes a pool connection and keeps it to its commit. While the lock is held elsewhere, at
/// most this many connections wait on it, so the rest of the pool stays with the reads. The
/// bound is per process: N `snd serve` processes on one database hold at most N times this.
pub(crate) const PUBLISH_SLOTS: usize = 4;
/// How long a writer waits for a place before it answers 503 (design choice): long enough
/// that ordinary contention, 128 publishers at once, never meets it.
const PUBLISH_SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
/// SQLSTATE lock_not_available, what a lock wait past `lock_timeout` raises.
const LOCK_NOT_AVAILABLE: &str = "55P03";
/// Failure codes of DESIGN 4.9.2 that are the server's doing, not the file's: a post that fails
/// only for these does not count toward the 30 posts rule (maintainers' ruling, DESIGN 4.12).
const SERVER_FAILURES: [&str; 3] = ["timeout", "killed", "internal"];

/// When the author already has 30 posts created in the last 24 hours, the seconds until the 30th
/// newest leaves the window; no row otherwise. Every post counts whatever its state, a deleted one
/// included, except one that failed for a server side cause. Reads the author's entries of
/// `posts_author_created` in the window, at most 30 plus the server failures among them.
fn posts_per_day_sql() -> String {
    format!(
        "SELECT ceil(extract(epoch FROM created_at + interval '24 hours' - now()))::bigint \
         FROM posts WHERE author_id = $1 AND created_at > now() - interval '24 hours' \
         AND NOT failed_by_server ORDER BY created_at DESC OFFSET {} LIMIT 1",
        POSTS_PER_DAY - 1
    )
}

/// How many waiting and failed posts the author holds, read up to $2 through
/// `posts_author_unpublished`.
const UNPUBLISHED_COUNT_SQL: &str = "SELECT count(*) FROM (SELECT 1 FROM posts \
     WHERE author_id = $1 AND state IN (0, 4) LIMIT $2) t";
const INSERT_POST_SQL: &str = "INSERT INTO posts (id, author_id, kind, state, caption) \
     VALUES ($1, $2, $3, 0, $4) RETURNING created_at";
const INSERT_POST_MEDIA_SQL: &str = "INSERT INTO post_media (post_id, position, media_id) \
     SELECT $1, (t.ord - 1)::smallint, t.m FROM unnest($2::bigint[]) WITH ORDINALITY AS t(m, ord)";
const INSERT_COUNTERS_SQL: &str = "INSERT INTO post_counters (post_id) VALUES ($1)";
/// Publishes a waiting post; a story gets its expiry, `STORY_HOURS` after its publication.
fn publish_sql() -> String {
    format!(
        "UPDATE posts SET state = 1, feed_id = $2, published_at = c.t, \
           expires_at = CASE WHEN kind = {story} THEN c.t + interval '{STORY_HOURS}' END \
         FROM (SELECT clock_timestamp() AS t) c \
         WHERE id = $1 AND state = 0 RETURNING published_at, expires_at",
        story = PostKind::Story as i16
    )
}
const FAIL_SQL: &str =
    "UPDATE posts SET state = 4, failed_by_server = $2 WHERE id = $1 AND state = 0";
const AUTHOR_SQL: &str = "SELECT username, display_name, avatar::text, is_private, dense_id, \
     restricted FROM users WHERE id = $1";

/// A post and its author, locked for a settle; restricted when the post or its author is.
const LOCK_POST_SQL: &str = "SELECT p.author_id, p.state, p.kind, p.restricted OR u.restricted, \
     u.dense_id \
     FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = $1 FOR UPDATE OF p";
const MEDIA_OF_POST_SQL: &str =
    "SELECT media_id FROM post_media WHERE post_id = $1 ORDER BY media_id";
/// The `users` rows of the authors of posts $1, in ascending id order, `FOR KEY SHARE`: the
/// strength of the foreign key check a counter row's insert makes, so the lock this takes first
/// is the one the write would take last (Revision 50), and what a purge's `FOR UPDATE` waits on
/// before it takes any post.
const LOCK_AUTHORS_OF_SQL: &str = "SELECT u.id FROM users u \
     WHERE u.id IN (SELECT author_id FROM posts WHERE id = ANY($1)) \
     ORDER BY u.id FOR KEY SHARE OF u";
/// The caller's own post, locked for a delete. The author is matched in the statement, so no
/// one else's request ever takes the row's lock.
const LOCK_OWN_POST_SQL: &str =
    "SELECT state, kind FROM posts WHERE id = $1 AND author_id = $2 AND state <> 3 FOR UPDATE";
const DELETE_POST_SQL: &str = "UPDATE posts SET state = 3 WHERE id = $1";
/// Every notification about the posts $1, whoever it was for, through `notifications_post`
/// (DESIGN 4.3.5 note). Every delete of several notifications in this crate locks them in
/// ascending id order, so two of them never wait on each other in a circle.
pub(crate) const DELETE_NOTIFICATIONS_OF_SQL: &str = "DELETE FROM notifications WHERE id IN ( \
     SELECT id FROM notifications WHERE post_id = ANY($1) ORDER BY id FOR UPDATE)";

/// The waiting posts that hold medium $1, each with all its media in position order.
const WAITING_POSTS_SQL: &str = "SELECT pm.post_id, pm.media_id FROM post_media pm \
     WHERE pm.post_id IN (SELECT w.post_id FROM post_media w JOIN posts p ON p.id = w.post_id \
       WHERE w.media_id = $1 AND p.state IN (0, 4)) \
     ORDER BY pm.post_id, pm.position";
/// A failed post's server side mark, set again from all its media whenever one of them settles.
const REMARK_SQL: &str =
    "UPDATE posts SET failed_by_server = $2 WHERE id = $1 AND state = 4 AND failed_by_server <> $2";

/// The media views a settle read, by media id: state and failure code.
type Views = HashMap<i64, (String, Option<String>)>;

/// Whether the post holding `media` failed for a server side cause only: every medium is ready or
/// failed with a code of `SERVER_FAILURES`, so none is still waiting (maintainers' ruling). A missing or
/// released medium is the user's cause. The answer depends on the media alone, never on the
/// order they settled in; until the last one settles the post counts toward the day rule.
fn failed_by_server(media: &[i64], views: &Views) -> bool {
    media.iter().all(|m| {
        views.get(m).is_some_and(|(st, code)| {
            st == "ready"
                || st == "failed"
                    && code
                        .as_deref()
                        .is_some_and(|c| SERVER_FAILURES.contains(&c))
        })
    })
}

/// The author's `users` row, taken before the post of a delete or a create, when the author is
/// active: a request that passed the session layer before a deletion request or a suspension
/// committed finds no row once it has the lock, and writes nothing.
const LOCK_AUTHOR_SQL: &str = "SELECT 1 FROM users WHERE id = $1 AND state = 0 FOR KEY SHARE";
/// NO KEY UPDATE: a post insert's foreign key check takes KEY SHARE on the author's row, which
/// this lock leaves free, so an avatar change and a post on the same medium cannot deadlock.
const LOCK_USER_AVATAR_SQL: &str =
    "SELECT avatar_media_id, state FROM users WHERE id = $1 FOR NO KEY UPDATE";
const BRIEF_SQL: &str =
    "SELECT id, username, display_name, avatar::text, is_private FROM users WHERE id = $1";

/// The second key of `CREATE_LOCK_SQL`. Two authors sharing a key only wait for each other.
fn author_key(author: Id) -> i32 {
    i32::try_from(author.as_i64() & 0x7fff_ffff).unwrap_or(0)
}

fn id_failure(e: sn_core::IdError) -> sqlx::Error {
    sqlx::Error::Encode(Box::new(e))
}

fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

fn validation(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such post")
}

/// The answer of a write's task, or 500 when the task panicked.
pub(crate) async fn finish<T>(
    context: &'static str,
    task: tokio::task::JoinHandle<Result<T, ApiError>>,
) -> Result<T, ApiError> {
    task.await
        .unwrap_or_else(|e| Err(ApiError::internal(context, &e)))
}

/// Whether each view read before the transaction states what `attach` found under the row lock:
/// the same state, and for a ready medium the same size and duration. The port tells ready and
/// failed apart from waiting, not uploaded from processing, so a waiting view may say either.
fn views_agree(attached: &[crate::AttachedMedia], views: &[MediaView]) -> bool {
    let same = |view: Option<u32>, row: Option<i32>| view.map(i64::from) == row.map(i64::from);
    attached.iter().all(|a| {
        views.iter().find(|v| v.id == a.media_id).is_some_and(|v| {
            if a.ready {
                v.state == "ready"
                    && same(v.width, a.width)
                    && same(v.height, a.height)
                    && same(v.duration_ms, a.duration_ms)
            } else if a.failed {
                v.state == "failed"
            } else {
                matches!(v.state.as_str(), "uploaded" | "processing")
            }
        })
    })
}

/// A database error of a statement that ran after the publish lock was asked for: a wait past
/// `PUBLISH_LOCK_WAIT` is 503 with Retry-After, anything else as `sn_db::map_err` says.
fn publish_err(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| {
        let busy = matches!(&e, sqlx::Error::Database(d) if d.code().as_deref() == Some(LOCK_NOT_AVAILABLE));
        if busy {
            tracing::warn!(context, "publish lock busy");
            publish_busy()
        } else {
            sn_db::map_err(context, e)
        }
    }
}

/// 503 with Retry-After for a publish that could not start or finish for the publish lock.
fn publish_busy() -> ApiError {
    let mut err = ApiError::new(
        ErrorCode::Unavailable,
        "posts are being published, try again shortly",
    );
    err.retry_after_s = Some(PUBLISH_BUSY_RETRY_S);
    err
}

/// What one try of a write did.
enum Try<T> {
    Done(T),
    /// A medium moved between the read of its view and the lock of its row: start again.
    Moved,
}

/// A published post's event fields.
struct Published {
    feed_id: Id,
    published_at: Timestamp,
    expires_at: Option<Timestamp>,
}

/// The kind of a `POST /posts` body, from its API name.
pub(crate) fn parse_kind(name: &str) -> Option<PostKind> {
    match name {
        "photo" => Some(PostKind::Photo),
        "video" => Some(PostKind::Video),
        "reel" => Some(PostKind::Reel),
        "story" => Some(PostKind::Story),
        _ => None,
    }
}

/// Whether a medium of upload purpose `purpose` may be part of a post of `kind` (DESIGN 4.4.3).
fn purpose_fits(kind: PostKind, purpose: &str) -> bool {
    match kind {
        PostKind::Photo => purpose == "post_image",
        PostKind::Video => purpose == "post_video",
        PostKind::Reel => purpose == "reel_video",
        PostKind::Story => matches!(purpose, "post_image" | "story_video"),
    }
}

/// Whether a published post of `kind` counts on its author's profile: a story does not, since it
/// is on no grid and goes after a day.
pub(crate) fn counted(kind: PostKind) -> bool {
    kind != PostKind::Story
}

impl Social {
    /// A place among the `PUBLISH_SLOTS`, waiting at most `PUBLISH_SLOT_WAIT`; 503 otherwise.
    /// Taken while the caller holds no connection.
    async fn publish_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
        match tokio::time::timeout(
            PUBLISH_SLOT_WAIT,
            self.inner.publishers.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(e)) => Err(ApiError::internal("waiting to publish", &e)),
            Err(_) => {
                tracing::warn!("no publish place within the wait");
                Err(publish_busy())
            }
        }
    }

    /// Takes the publish lock, waiting at most `PUBLISH_LOCK_WAIT`; it is held to the commit.
    /// Everything a publish reads or locks besides its own post rows comes before this call.
    async fn take_publish_lock(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query(LOCK_TIMEOUT_SQL)
            .bind(PUBLISH_LOCK_WAIT)
            .execute(&mut *conn)
            .await?;
        sqlx::query(PUBLISH_LOCK_SQL).execute(&mut *conn).await?;
        self.seam("publish_locked").await;
        Ok(())
    }

    /// Mints the feed id and publishes post `post_id`, whose row the caller holds in state 0,
    /// under the publish lock. `IdGen::next_id` waits out a backward clock step of up to 1 s
    /// with a blocking sleep: here that holds the lock, so every other publish gives up after
    /// `PUBLISH_LOCK_WAIT` (503, or a settle retried by its job); a longer step fails this
    /// publish with ClockBehind and rolls its transaction back.
    async fn publish_row(
        &self,
        conn: &mut PgConnection,
        post_id: Id,
    ) -> Result<Published, sqlx::Error> {
        let feed_id = self.inner.ids.next_id().map_err(id_failure)?;
        let (published_at, expires_at): (Timestamp, Option<Timestamp>) =
            sqlx::query_as(sqlx::AssertSqlSafe(publish_sql()))
                .bind(post_id.as_i64())
                .bind(feed_id.as_i64())
                .fetch_one(&mut *conn)
                .await?;
        Ok(Published {
            feed_id,
            published_at,
            expires_at,
        })
    }

    /// `POST /posts`: the body is validated by the caller. Runs in a task of its own.
    pub(crate) async fn create_post(
        &self,
        user: &CurrentUser,
        kind: PostKind,
        caption: String,
        media: Vec<Id>,
    ) -> Result<PostView, ApiError> {
        let (social, user) = (self.clone(), user.clone());
        finish(
            "creating a post",
            tokio::spawn(async move {
                for _ in 0..ATTEMPTS {
                    let views = social.inner.media.views(&media).await?;
                    // Only a create that may publish takes a place; one whose media changed
                    // to ready meanwhile fails `views_agree` and comes back here.
                    let _slot = if views.iter().all(|v| v.state == "ready") {
                        Some(social.publish_slot().await?)
                    } else {
                        None
                    };
                    if let Try::Done((view, event)) = social
                        .create_once(&user, kind, &caption, &media, &views)
                        .await?
                    {
                        if let Some(ev) = event {
                            social.inner.published.inc();
                            social.emit(ev);
                        }
                        return Ok(view);
                    }
                }
                Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "the media changed while the post was saved, try again",
                ))
            }),
        )
        .await
    }

    async fn create_once(
        &self,
        user: &CurrentUser,
        kind: PostKind,
        caption: &str,
        media: &[Id],
        views: &[MediaView],
    ) -> Result<Try<(PostView, Option<SocialEvent>)>, ApiError> {
        let mut tx = self
            .inner
            .pool
            .begin()
            .await
            .map_err(db("starting a post"))?;
        match self
            .create_in(&mut tx, user, kind, caption, media, views)
            .await
        {
            Ok(Try::Done(out)) => {
                self.seam("committing").await;
                tx.commit().await.map_err(db("committing a post"))?;
                Ok(Try::Done(out))
            }
            Ok(Try::Moved) => {
                tx.rollback().await.map_err(db("ending a post"))?;
                Ok(Try::Moved)
            }
            Err(e) => {
                // The error is the answer; a failed rollback closes the connection anyway.
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }

    /// The statements of a post creation, in lock order: the author's creation lock, their
    /// `users` row `FOR KEY SHARE`, the 30 posts rule, the media rows (through `attach`), the
    /// post, its media and counters, and when every medium is ready the counter row and the
    /// publish lock.
    async fn create_in(
        &self,
        conn: &mut PgConnection,
        user: &CurrentUser,
        kind: PostKind,
        caption: &str,
        media: &[Id],
        views: &[MediaView],
    ) -> Result<Try<(PostView, Option<SocialEvent>)>, ApiError> {
        let author = user.user_id;
        sqlx::query(CREATE_LOCK_SQL)
            .bind(author_key(author))
            .execute(&mut *conn)
            .await
            .map_err(db("locking the author's posts"))?;
        // The author's row before any other row (Revision 28): the post insert's foreign key
        // takes it anyway, and a purge that committed meanwhile answers 401, as for a user
        // whose session ended, instead of a violation answered as 500.
        let author_row: Option<i32> = sqlx::query_scalar(LOCK_AUTHOR_SQL)
            .bind(author.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("locking the author"))?;
        if author_row.is_none() {
            return Err(ApiError::new(
                ErrorCode::Unauthenticated,
                "the account is not available",
            ));
        }
        let wait: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(posts_per_day_sql()))
            .bind(author.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("counting the author's posts"))?;
        if let Some(wait) = wait {
            self.inner.limited_posts_per_day.inc();
            let mut e = ApiError::new(ErrorCode::RateLimited, "at most 30 posts in any 24 hours")
                .with_extra(serde_json::json!({"limit": "posts_per_day"}));
            e.retry_after_s = Some(u32::try_from(wait.clamp(1, 86_400)).unwrap_or(86_400));
            return Err(e);
        }
        // Counted under the same lock, so parallel creates cannot pass the cap either.
        let unpublished: i64 = sqlx::query_scalar(UNPUBLISHED_COUNT_SQL)
            .bind(author.as_i64())
            .bind(UNPUBLISHED_MAX)
            .fetch_one(&mut *conn)
            .await
            .map_err(db("counting the author's unpublished posts"))?;
        if unpublished >= UNPUBLISHED_MAX {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "You have 50 posts that are processing or failed. Delete the failed ones from your profile, then share again.",
            )
            .with_extra(serde_json::json!({"limit": "unpublished"})));
        }
        let attached = self.inner.media.attach(conn, author, media).await?;
        self.seam("attached").await;
        if !attached.iter().all(|a| purpose_fits(kind, &a.purpose)) {
            return Err(validation(
                "a medium's purpose does not match the post's kind",
            ));
        }
        if attached.iter().any(|a| a.failed) {
            return Err(validation("a medium failed processing"));
        }
        if !views_agree(&attached, views) {
            return Ok(Try::Moved);
        }
        let post_id = self.inner.ids.next_id().map_err(ApiError::from)?;
        let created_at: Timestamp = sqlx::query_scalar(INSERT_POST_SQL)
            .bind(post_id.as_i64())
            .bind(author.as_i64())
            .bind(kind as i16)
            .bind(caption)
            .fetch_one(&mut *conn)
            .await
            .map_err(db("saving a post"))?;
        let raw: Vec<i64> = media.iter().map(|m| m.as_i64()).collect();
        sqlx::query(INSERT_POST_MEDIA_SQL)
            .bind(post_id.as_i64())
            .bind(&raw)
            .execute(&mut *conn)
            .await
            .map_err(db("saving a post's media"))?;
        sqlx::query(INSERT_COUNTERS_SQL)
            .bind(post_id.as_i64())
            .execute(&mut *conn)
            .await
            .map_err(db("saving a post's counters"))?;
        // The author is read before the publish lock, so the lock is held for the publish alone.
        let (username, display_name, avatar, is_private, dense, restricted): (
            String,
            String,
            Option<String>,
            bool,
            i32,
            bool,
        ) = sqlx::query_as(AUTHOR_SQL)
            .bind(author.as_i64())
            .fetch_one(&mut *conn)
            .await
            .map_err(db("reading a post's author"))?;
        let published = if attached.iter().all(|a| a.ready) {
            if counted(kind) {
                self.inner
                    .graph
                    .adjust_post_count(conn, author, 1)
                    .await
                    .map_err(db("counting the author's posts"))?;
            }
            self.take_publish_lock(conn)
                .await
                .map_err(publish_err("taking the publish lock"))?;
            Some(
                self.publish_row(conn, post_id)
                    .await
                    .map_err(db("publishing a post"))?,
            )
        } else {
            None
        };
        let view = PostView {
            id: post_id,
            author: UserBrief {
                id: author,
                username,
                display_name,
                avatar: parse_avatar(avatar.as_deref()),
                is_private,
            },
            kind: crate::reads::kind_name(kind as i16).to_owned(),
            state: if published.is_some() {
                "published"
            } else {
                "processing"
            }
            .to_owned(),
            caption: caption.to_owned(),
            media: media
                .iter()
                .filter_map(|m| views.iter().find(|v| v.id == *m).cloned())
                .collect(),
            created_at: rfc3339(created_at),
            published_at: published.as_ref().map(|p| rfc3339(p.published_at)),
            expires_at: published.as_ref().and_then(|p| p.expires_at).map(rfc3339),
            counts: crate::PostCounts {
                likes: 0,
                comments: 0,
            },
            liked: false,
        };
        let event = published.map(|p| SocialEvent::PostPublished {
            post_id,
            feed_id: p.feed_id,
            author_id: author,
            author_dense: u32::try_from(dense).unwrap_or(0),
            kind,
            restricted,
        });
        Ok(Try::Done((view, event)))
    }

    /// `DELETE /posts/{post_id}` by `user`. Runs in a task of its own.
    pub(crate) async fn delete_post(&self, user: &CurrentUser, post: Id) -> Result<(), ApiError> {
        let (social, user) = (self.clone(), user.clone());
        finish(
            "deleting a post",
            tokio::spawn(async move {
                let mut tx = social
                    .inner
                    .pool
                    .begin()
                    .await
                    .map_err(db("starting a delete"))?;
                match social.delete_in(&mut tx, &user, post).await {
                    Ok(()) => {
                        tx.commit().await.map_err(db("committing a delete"))?;
                        social.emit(SocialEvent::PostGone {
                            post_id: post,
                            author_id: user.user_id,
                        });
                        Ok(())
                    }
                    Err(e) => {
                        let _ = tx.rollback().await;
                        Err(e)
                    }
                }
            }),
        )
        .await
    }

    /// The statements of a delete, in lock order: the author's `users` row `FOR KEY SHARE`, the
    /// post row, its media (released through the port), the post's state, then the author's
    /// counter row. A caller who is not the author
    /// gets 403 when they can see the post and 404 otherwise, so a delete reveals nothing the
    /// reads do not.
    async fn delete_in(
        &self,
        conn: &mut PgConnection,
        user: &CurrentUser,
        post: Id,
    ) -> Result<(), ApiError> {
        // The counter row's upsert below takes this lock through its foreign key whenever it
        // inserts, after the post: a purge holding the row `FOR UPDATE` and waiting for the post
        // would wait in a circle. Taken first, a purge waits for the delete or the delete finds
        // the user gone.
        let author: Option<i32> = sqlx::query_scalar(LOCK_AUTHOR_SQL)
            .bind(user.user_id.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("locking the author"))?;
        if author.is_none() {
            return Err(not_found());
        }
        let row: Option<(i16, i16)> = sqlx::query_as(LOCK_OWN_POST_SQL)
            .bind(post.as_i64())
            .bind(user.user_id.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("locking a post"))?;
        let Some((state, kind)) = row else {
            // Not the caller's live post: an unlocked read of what they may see answers it, 403
            // for a post they can see and 404 for a missing or hidden one, so the two run the
            // same statements (THREAT-MODEL T11).
            let visible: Option<HydrateRow> = sqlx::query_as(HYDRATE_SQL)
                .bind(user.user_id.as_i64())
                .bind(vec![post.as_i64()])
                .fetch_optional(&mut *conn)
                .await
                .map_err(db("checking a post's visibility"))?;
            return Err(match visible {
                Some(_) => ApiError::new(ErrorCode::Forbidden, "only the author deletes a post"),
                None => not_found(),
            });
        };
        self.seam("delete_locked").await;
        let media: Vec<i64> = sqlx::query_scalar(MEDIA_OF_POST_SQL)
            .bind(post.as_i64())
            .fetch_all(&mut *conn)
            .await
            .map_err(db("reading a post's media"))?;
        for m in media {
            self.inner
                .media
                .release(conn, Id::from_i64(m))
                .await
                .map_err(db("releasing a post's media"))?;
        }
        sqlx::query(DELETE_POST_SQL)
            .bind(post.as_i64())
            .execute(&mut *conn)
            .await
            .map_err(db("deleting a post"))?;
        sqlx::query(DELETE_NOTIFICATIONS_OF_SQL)
            .bind(vec![post.as_i64()])
            .execute(&mut *conn)
            .await
            .map_err(db("deleting a post's notifications"))?;
        if state == 1 && PostKind::from_i16(kind).is_some_and(counted) {
            self.inner
                .graph
                .adjust_post_count(conn, user.user_id, -1)
                .await
                .map_err(db("counting the author's posts"))?;
        }
        Ok(())
    }

    /// The `media.settled` job for one medium: publishes each waiting post holding it whose media
    /// are now all ready, and fails each whose media include a failed or released one. The views
    /// are read before the transaction: a settled state only moves on to deleted, which the
    /// post's own lock then shows as a deleted post. Repeating it changes nothing, because it
    /// touches only posts still in state 0 under their row lock.
    pub(crate) async fn settle_media(&self, media_id: Id) -> Result<(), ApiError> {
        let pairs: Vec<(i64, i64)> = sqlx::query_as(WAITING_POSTS_SQL)
            .bind(media_id.as_i64())
            .fetch_all(&self.inner.pool)
            .await
            .map_err(db("finding the posts waiting on a medium"))?;
        if pairs.is_empty() {
            return Ok(());
        }
        let all: Vec<Id> = pairs.iter().map(|(_, m)| Id::from_i64(*m)).collect();
        let views: Views = self
            .inner
            .media
            .views(&all)
            .await?
            .into_iter()
            .map(|v| (v.id.as_i64(), (v.state, v.failure)))
            .collect();
        let mut posts: Vec<(i64, Vec<i64>)> = Vec::new();
        for (post, m) in pairs {
            match posts.last_mut() {
                Some((p, ms)) if *p == post => ms.push(m),
                _ => posts.push((post, vec![m])),
            }
        }
        let social = self.clone();
        finish(
            "settling posts",
            tokio::spawn(async move {
                let _slot = social.publish_slot().await?;
                let mut tx = social
                    .inner
                    .pool
                    .begin()
                    .await
                    .map_err(db("starting a settle"))?;
                match social.settle_in(&mut tx, &posts, &views).await {
                    Ok((events, failed)) => {
                        tx.commit().await.map_err(db("committing a settle"))?;
                        for _ in 0..failed {
                            social.inner.failed.inc();
                        }
                        for ev in events {
                            social.inner.published.inc();
                            social.emit(ev);
                        }
                        Ok(())
                    }
                    Err(e) => {
                        let _ = tx.rollback().await;
                        Err(e)
                    }
                }
            }),
        )
        .await
    }

    /// The statements of a settle, in lock order: the `users` rows of the posts' authors in
    /// ascending id order, every post row in ascending id order, then the
    /// failures, then the counter row of each post to publish, then the publish lock once and
    /// the publishes. Returns the events to send after the commit and the number of posts failed.
    async fn settle_in(
        &self,
        conn: &mut PgConnection,
        posts: &[(i64, Vec<i64>)],
        views: &Views,
    ) -> Result<(Vec<SocialEvent>, u64), ApiError> {
        // Before any post, as in a delete: a publish's counter row upsert needs the author's row.
        let ids: Vec<i64> = posts.iter().map(|(post, _)| *post).collect();
        sqlx::query(LOCK_AUTHORS_OF_SQL)
            .bind(&ids)
            .fetch_all(&mut *conn)
            .await
            .map_err(db("locking the authors of waiting posts"))?;
        let (mut waiting, mut failed_before) = (Vec::new(), Vec::new());
        for (post, media) in posts {
            let row: Option<(i64, i16, i16, bool, i32)> = sqlx::query_as(LOCK_POST_SQL)
                .bind(*post)
                .fetch_optional(&mut *conn)
                .await
                .map_err(db("locking a waiting post"))?;
            match row {
                Some((author, 0, kind, restricted, dense)) => {
                    waiting.push((*post, media, author, kind, restricted, dense));
                }
                Some((_, 4, ..)) => failed_before.push((*post, media)),
                _ => {}
            }
        }
        if waiting.is_empty() && failed_before.is_empty() {
            return Ok((Vec::new(), 0));
        }
        self.seam("settle_locked").await;
        // A post that failed already is marked again from all its media, so a sibling that
        // failed later for a cause in the user's file clears a server side mark.
        for (post, media) in failed_before {
            sqlx::query(REMARK_SQL)
                .bind(post)
                .bind(failed_by_server(media, views))
                .execute(&mut *conn)
                .await
                .map_err(db("marking a failed post"))?;
        }
        let mut failed = 0;
        let mut ready = Vec::new();
        for (post, media, author, kind, restricted, dense) in waiting {
            let states: Vec<Option<&(String, Option<String>)>> =
                media.iter().map(|m| views.get(m)).collect();
            let failing: Vec<Option<&(String, Option<String>)>> = states
                .iter()
                .copied()
                .filter(|s| {
                    !s.is_some_and(|(st, _)| {
                        matches!(st.as_str(), "ready" | "uploaded" | "processing")
                    })
                })
                .collect();
            if !failing.is_empty() {
                sqlx::query(FAIL_SQL)
                    .bind(post)
                    .bind(failed_by_server(media, views))
                    .execute(&mut *conn)
                    .await
                    .map_err(db("failing a post"))?;
                failed += 1;
            } else if states
                .iter()
                .all(|s| s.is_some_and(|(st, _)| st == "ready"))
            {
                ready.push((post, author, kind, restricted, dense));
            }
        }
        let mut events = Vec::new();
        if ready.is_empty() {
            return Ok((events, failed));
        }
        for (_, author, kind, ..) in &ready {
            if PostKind::from_i16(*kind).is_some_and(counted) {
                self.inner
                    .graph
                    .adjust_post_count(conn, Id::from_i64(*author), 1)
                    .await
                    .map_err(db("counting the author's posts"))?;
            }
        }
        self.take_publish_lock(conn)
            .await
            .map_err(publish_err("taking the publish lock"))?;
        for (post, author, kind, restricted, dense) in ready {
            let post_id = Id::from_i64(post);
            let p = self
                .publish_row(conn, post_id)
                .await
                .map_err(db("publishing a post"))?;
            events.push(SocialEvent::PostPublished {
                post_id,
                feed_id: p.feed_id,
                author_id: Id::from_i64(author),
                author_dense: u32::try_from(dense).unwrap_or(0),
                kind: PostKind::from_i16(kind).unwrap_or(PostKind::Photo),
                restricted,
            });
        }
        Ok((events, failed))
    }

    /// Fails waiting post `post` for a server side cause, if it is still waiting; true when it
    /// did. The `posts.sweep` job's way out for a post whose media never settled.
    pub(crate) async fn fail_stranded(&self, post: Id) -> Result<bool, ApiError> {
        let done = sqlx::query(FAIL_SQL)
            .bind(post.as_i64())
            .bind(true)
            .execute(&self.inner.pool)
            .await
            .map_err(db("failing a stranded post"))?
            .rows_affected()
            == 1;
        if done {
            self.inner.failed.inc();
        }
        Ok(done)
    }

    /// `PUT /me/avatar`: an `avatar` medium of the user in state ready, or None to remove it.
    /// The avatar it replaces is released in the same transaction. Runs in a task of its own.
    pub(crate) async fn set_avatar(
        &self,
        user: &CurrentUser,
        media: Option<Id>,
    ) -> Result<UserBrief, ApiError> {
        let (social, user) = (self.clone(), user.clone());
        finish(
            "setting the avatar",
            tokio::spawn(async move {
                for _ in 0..ATTEMPTS {
                    let image = match media {
                        Some(m) => social
                            .inner
                            .media
                            .image_ref(m)
                            .await
                            .map_err(db("reading an avatar"))?,
                        None => None,
                    };
                    let mut tx = social
                        .inner
                        .pool
                        .begin()
                        .await
                        .map_err(db("starting an avatar change"))?;
                    match social
                        .avatar_in(&mut tx, &user, media, image.as_ref())
                        .await
                    {
                        Ok(Try::Done(brief)) => {
                            tx.commit()
                                .await
                                .map_err(db("committing an avatar change"))?;
                            return Ok(brief);
                        }
                        Ok(Try::Moved) => {
                            tx.rollback().await.map_err(db("ending an avatar change"))?;
                        }
                        Err(e) => {
                            let _ = tx.rollback().await;
                            return Err(e);
                        }
                    }
                }
                Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "the media changed while the avatar was saved, try again",
                ))
            }),
        )
        .await
    }

    /// The statements of an avatar change, in lock order: the user's row, the new medium's row
    /// (through `attach`), then the old medium's (through `release`).
    async fn avatar_in(
        &self,
        conn: &mut PgConnection,
        user: &CurrentUser,
        media: Option<Id>,
        image: Option<&ImageRef>,
    ) -> Result<Try<UserBrief>, ApiError> {
        let (current, state): (Option<i64>, i16) = sqlx::query_as(LOCK_USER_AVATAR_SQL)
            .bind(user.user_id.as_i64())
            .fetch_one(&mut *conn)
            .await
            .map_err(db("locking the user"))?;
        // Read under the lock, after any wait for it: a request that passed the session layer
        // before a deletion request or a suspension committed changes nothing.
        if state != 0 {
            return Err(ApiError::new(
                ErrorCode::Unauthenticated,
                "the account is not available",
            ));
        }
        let current = current.map(Id::from_i64);
        if media != current {
            if let Some(m) = media {
                let attached = self.inner.media.attach(conn, user.user_id, &[m]).await?;
                let Some(a) = attached.first() else {
                    return Err(not_found());
                };
                if a.purpose != "avatar" {
                    return Err(validation("an avatar takes an avatar medium"));
                }
                if a.failed {
                    return Err(validation("the medium failed processing"));
                }
                if !a.ready {
                    return Err(ApiError::new(ErrorCode::Conflict, "media not ready yet"));
                }
                let Some(image) = image else {
                    // Ready under the lock but not when its picture was read: read it again.
                    return Ok(Try::Moved);
                };
                self.accounts()
                    .set_avatar(conn, user.user_id, Some(m), Some(image))
                    .await
                    .map_err(db("setting the avatar"))?;
            } else {
                self.accounts()
                    .set_avatar(conn, user.user_id, None, None)
                    .await
                    .map_err(db("removing the avatar"))?;
            }
            if let Some(old) = current {
                self.inner
                    .media
                    .release(conn, old)
                    .await
                    .map_err(db("releasing the old avatar"))?;
            }
        }
        let (id, username, display_name, avatar, is_private): (
            i64,
            String,
            String,
            Option<String>,
            bool,
        ) = sqlx::query_as(BRIEF_SQL)
            .bind(user.user_id.as_i64())
            .fetch_one(&mut *conn)
            .await
            .map_err(db("reading the user"))?;
        Ok(Try::Done(UserBrief {
            id: Id::from_i64(id),
            username,
            display_name,
            avatar: parse_avatar(avatar.as_deref()),
            is_private,
        }))
    }

    /// A hydrated view of one post for `viewer`, or 404.
    pub(crate) async fn one_post(
        &self,
        viewer: &CurrentUser,
        post: Id,
    ) -> Result<PostView, ApiError> {
        self.hydrate(Some(viewer), &[post])
            .await?
            .into_iter()
            .next()
            .ok_or_else(not_found)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_posts_rule_skips_29() {
        assert!(super::posts_per_day_sql().contains("OFFSET 29 LIMIT 1"));
    }
}
