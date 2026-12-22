//! The `media.settled` job (DESIGN 4.9.2, 4.11): the only job that publishes a waiting post.
//! The media service enqueues it, with dedup key `settled:<media_id>` and the literal payload
//! `{"media_id":"<Id>"}`, in the transaction that moves an asset to ready or failed, and in the
//! one that marks a media job dead.

use std::time::Duration;

use serde::Deserialize;
use sn_core::Id;
use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// The payload, exactly: one field, the medium's id as a JSON string of decimal digits.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    media_id: Id,
}

pub(crate) struct Settled {
    pub(crate) social: crate::Social,
}

impl JobHandler for Settled {
    fn kind(&self) -> &'static str {
        "media.settled"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(60)
    }

    fn concurrency(&self) -> usize {
        4
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it changes only posts still in state 0 under their row lock. A
    /// payload of any other shape is a permanent failure.
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let payload = Payload::deserialize(&job.payload)
                .map_err(|e| JobError::Permanent(format!("media.settled payload: {e}")))?;
            self.social
                .settle_media(payload.media_id)
                .await
                .map_err(|e| JobError::Retryable(format!("settling posts: {e}")))
        })
    }

    /// A settle that keeps failing leaves its posts waiting, which their authors can delete.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "media.settled job dead");
            Ok(())
        })
    }
}
