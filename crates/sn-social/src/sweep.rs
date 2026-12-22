//! The `posts.sweep` job (DESIGN 4.9.2, 4.11): the way out for a post whose `media.settled` job
//! died or never came. Every `SWEEP_EVERY` it reruns the idempotent settle for each post waiting
//! longer than `SWEEP_AFTER`, and fails one waiting longer than `STRANDED_AFTER` for a server
//! side cause, which the 30 posts rule then skips.

use std::time::Duration;

use sn_core::{ErrorCode, Id};
use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// How often the sweep runs (design choice), the period sn-api gives its `Periodic`.
pub const SWEEP_EVERY: Duration = Duration::from_secs(600);
/// The posts the sweep reads in one run, oldest first (design choice); the rest wait for the
/// next run.
const SWEEP_BATCH: i64 = 1000;

/// The waiting posts older than 10 minutes (`SWEEP_AFTER`, design choice: a settle normally
/// lands within seconds of its medium), oldest first, through `posts_processing`. Each comes
/// with whether it is older than 24 hours (`STRANDED_AFTER`, maintainers' ruling) and its first medium.
const SWEEP_SQL: &str = "SELECT p.id, p.created_at < now() - interval '24 hours', \
       (SELECT pm.media_id FROM post_media pm WHERE pm.post_id = p.id ORDER BY pm.position LIMIT 1) \
     FROM posts p WHERE p.state = 0 AND p.created_at < now() - interval '10 minutes' \
     ORDER BY p.id LIMIT $1";
const STATE_SQL: &str = "SELECT state FROM posts WHERE id = $1";

pub(crate) struct Sweep {
    pub(crate) social: crate::Social,
}

impl crate::Social {
    /// One sweep. A post's settle that fails is logged and the rest go on, except an
    /// Unavailable one (the publish lock stayed taken), which stops the run; a failed run
    /// returns an error so the job retries it.
    pub(crate) async fn sweep(&self) -> Result<(), String> {
        let rows: Vec<(i64, bool, Option<i64>)> = sqlx::query_as(SWEEP_SQL)
            .bind(SWEEP_BATCH)
            .fetch_all(&self.inner.pool)
            .await
            .map_err(|e| format!("reading waiting posts: {e}"))?;
        let mut last_error = None;
        for (post, stranded, medium) in rows {
            let post = Id::from_i64(post);
            if stranded {
                match self.fail_stranded(post).await {
                    Ok(true) => self.inner.swept_stranded.inc(),
                    Ok(false) => {}
                    Err(e) => last_error = Some(format!("failing post {post}: {e}")),
                }
                continue;
            }
            let Some(medium) = medium else { continue };
            if let Err(e) = self.settle_media(Id::from_i64(medium)).await {
                tracing::warn!(%post, error = %e, "sweep settle failed");
                // The publish lock stayed taken, or no connection could be had: every other post
                // would wait as long, so the run stops here and the job retries it.
                if e.code == ErrorCode::Unavailable {
                    return Err(format!("settling post {post}: {e}"));
                }
                last_error = Some(format!("settling post {post}: {e}"));
                continue;
            }
            let state: Option<i16> = sqlx::query_scalar(STATE_SQL)
                .bind(post.as_i64())
                .fetch_optional(&self.inner.pool)
                .await
                .map_err(|e| format!("reading post {post}: {e}"))?;
            if state.is_some_and(|s| s != 0) {
                self.inner.swept_settled.inc();
            }
        }
        last_error.map_or(Ok(()), Err)
    }
}

impl JobHandler for Sweep {
    fn kind(&self) -> &'static str {
        "posts.sweep"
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

    /// Repeating a run is safe: the settle is idempotent and a post fails only from state 0.
    /// The payload is ignored.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move { self.social.sweep().await.map_err(JobError::Retryable) })
    }

    /// A dead sweep changes nothing; the next period runs a new one.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "posts.sweep job dead");
            Ok(())
        })
    }
}
