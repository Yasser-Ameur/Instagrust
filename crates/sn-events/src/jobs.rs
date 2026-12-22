//! The `events.partitions` job (DESIGN 4.11): once a day, the partitions of the 31 days ahead
//! and the drop of those older than 90 days, both fixed by the partition function.

use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

struct Partitions {
    pool: sqlx::PgPool,
    /// `sn_events_partition_drops_skipped_total`: expired partitions a run could not drop.
    skipped: sn_core::Counter,
}

impl JobHandler for Partitions {
    fn kind(&self) -> &'static str {
        "events.partitions"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(5 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: the function creates only missing partitions and drops only
    /// those past the retention. A run whose creations fail is logged and retried; a run that
    /// finds another call running leaves the work to that call. Expired partitions a run could
    /// not drop are logged and counted, and the next run tries them again.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            match crate::store::ensure_partitions(&self.pool).await {
                Ok(Some(skipped)) if skipped > 0 => {
                    tracing::warn!(skipped, "expired event partitions could not be dropped");
                    self.skipped.add(u64::try_from(skipped).unwrap_or(0));
                    Ok(())
                }
                Ok(Some(_)) => Ok(()),
                Ok(None) => {
                    tracing::info!("another call of the partition function is running");
                    Ok(())
                }
                Err(e) => {
                    tracing::warn!(error = %e, "the partition function failed");
                    Err(JobError::Retryable(format!(
                        "ensuring event partitions: {e}"
                    )))
                }
            }
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) fn handlers(pool: &sqlx::PgPool, skipped: sn_core::Counter) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(Partitions {
        pool: pool.clone(),
        skipped,
    })]
}
