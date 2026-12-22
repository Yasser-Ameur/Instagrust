//! Stories (DESIGN 4.4.3, 4.7.3, 4.11): a user's story list, the authors of the story tray and
//! the `story.expire` job. A published story is served until its `expires_at`, 24 hours after
//! its publication, by no read path after it, and the job deletes it within its period after.

use std::time::Duration;

use sn_core::{Id, SocialEvent};
use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::Social;
use crate::write::DELETE_NOTIFICATIONS_OF_SQL;

/// How often `story.expire` runs (DESIGN 4.11): a story is deleted within this period of its
/// expiry (PRD R18).
pub(crate) const EXPIRE_EVERY: Duration = Duration::from_secs(3600);
/// The stories one transaction of the job deletes (design choice).
const EXPIRE_BATCH: i64 = 100;
/// The most batches one run works through (design choice): the rest wait for the next run, so a
/// run always ends well within its lease of 5 minutes.
const EXPIRE_BATCHES: usize = 100;
/// The most stories a story list holds (design choice): the 30 posts rule keeps a user well
/// under it.
const STORY_LIST_MAX: i64 = 100;

/// The published, unexpired stories of author $1, oldest first, through `posts_author`.
const STORY_IDS_SQL: &str = "SELECT id FROM posts WHERE author_id = $1 AND state = 1 AND kind = 4 \
     AND expires_at > now() ORDER BY feed_id LIMIT $2";

/// For each of the authors $1 who is active and unrestricted, their published, unexpired and
/// unrestricted stories: the newest one's feed id and how many, newest first.
const STORY_AUTHORS_SQL: &str = "SELECT p.author_id, max(p.feed_id), count(*) \
     FROM posts p JOIN users u ON u.id = p.author_id \
     WHERE p.author_id = ANY($1) AND p.state = 1 AND p.kind = 4 AND p.expires_at > now() \
       AND NOT p.restricted AND u.state = 0 AND NOT u.restricted \
     GROUP BY p.author_id ORDER BY max(p.feed_id) DESC";

/// The next expired stories, locked in ascending id order; one locked elsewhere (its author
/// deleting it) is skipped and left for a later batch or run. The outer condition is checked
/// again on the row as locked, so a story deleted or removed after the statement's snapshot is
/// left alone. Through `posts_story_expiry`.
const LOCK_EXPIRED_SQL: &str = "SELECT id, author_id FROM posts WHERE id IN ( \
       SELECT id FROM posts WHERE state = 1 AND kind = 4 AND expires_at <= now() \
       ORDER BY expires_at LIMIT $1) \
       AND state = 1 AND kind = 4 AND expires_at <= now() \
     ORDER BY id FOR UPDATE SKIP LOCKED";
const MEDIA_OF_POSTS_SQL: &str =
    "SELECT media_id FROM post_media WHERE post_id = ANY($1) ORDER BY post_id, position";
const DELETE_STORIES_SQL: &str = "UPDATE posts SET state = 3 WHERE id = ANY($1)";

pub(crate) struct Expire {
    pub(crate) social: Social,
}

impl Social {
    /// Followees with at least one unexpired story: (author, newest story feed_id, count). Only
    /// published, unrestricted stories of active, unrestricted authors count (DESIGN 4.7.3); the
    /// caller removes the viewer's hidden authors.
    pub async fn story_authors(&self, followees: &[Id]) -> Result<Vec<(Id, Id, i64)>, sqlx::Error> {
        if followees.is_empty() {
            return Ok(Vec::new());
        }
        let raw: Vec<i64> = followees.iter().map(|id| id.as_i64()).collect();
        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(STORY_AUTHORS_SQL)
            .bind(raw)
            .fetch_all(self.pool())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(a, f, n)| (Id::from_i64(a), Id::from_i64(f), n))
            .collect())
    }

    /// The ids of the published, unexpired stories of `author`, oldest first. The caller checks
    /// that the viewer may see the author's stories.
    pub(crate) async fn story_ids(&self, author: Id) -> Result<Vec<Id>, sqlx::Error> {
        let ids: Vec<i64> = sqlx::query_scalar(STORY_IDS_SQL)
            .bind(author.as_i64())
            .bind(STORY_LIST_MAX)
            .fetch_all(self.pool())
            .await?;
        Ok(ids.into_iter().map(Id::from_i64).collect())
    }

    /// One run of `story.expire`: deletes expired stories a batch per transaction, in the lock
    /// order of a delete (post rows, their media through the port, their state, then their
    /// notifications in ascending id order), and tells the feeds after each commit. A batch short
    /// of skipped rows goes on to the next; the run ends at a batch that locked nothing.
    pub(crate) async fn expire_stories(&self) -> Result<(), sqlx::Error> {
        for _ in 0..EXPIRE_BATCHES {
            let mut tx = self.pool().begin().await?;
            let rows: Vec<(i64, i64)> = sqlx::query_as(LOCK_EXPIRED_SQL)
                .bind(EXPIRE_BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if rows.is_empty() {
                tx.rollback().await?;
                return Ok(());
            }
            let ids: Vec<i64> = rows.iter().map(|(id, _)| *id).collect();
            let media: Vec<i64> = sqlx::query_scalar(MEDIA_OF_POSTS_SQL)
                .bind(&ids)
                .fetch_all(&mut *tx)
                .await?;
            for m in media {
                self.inner.media.release(&mut tx, Id::from_i64(m)).await?;
            }
            sqlx::query(DELETE_STORIES_SQL)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
            sqlx::query(DELETE_NOTIFICATIONS_OF_SQL)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            for (post, author) in &rows {
                self.emit(SocialEvent::PostGone {
                    post_id: Id::from_i64(*post),
                    author_id: Id::from_i64(*author),
                });
            }
        }
        Ok(())
    }
}

impl JobHandler for Expire {
    fn kind(&self) -> &'static str {
        "story.expire"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(300)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it deletes only published stories past their expiry. The
    /// payload is ignored.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            self.social
                .expire_stories()
                .await
                .map_err(|e| JobError::Retryable(format!("expiring stories: {e}")))
        })
    }

    /// A dead run changes nothing; the next period runs a new one, and no read path serves an
    /// expired story meanwhile.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "story.expire job dead");
            Ok(())
        })
    }
}
