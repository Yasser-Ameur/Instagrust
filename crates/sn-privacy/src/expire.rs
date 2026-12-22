//! The job `exports.expire` (DESIGN 4.11): a ready export past its expiry is marked expired and
//! gives back its reference on the archive's blob and has its file removed at once; `blob.gc` removes the row after its hour at 0, and the file too when this missed it.

use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::{BATCH, Inner, lower_blob, remove_archives};

struct ExportsExpire(Arc<Inner>);

pub(crate) fn handlers(inner: &Arc<Inner>) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(ExportsExpire(inner.clone()))]
}

/// One batch, oldest expiry first through `exports_expiry`, locked in id order and skipping rows
/// another run holds. Each row is marked and its reference given back in the same transaction,
/// so a second run never lowers a count twice.
async fn expire_batch(inner: &Inner) -> Result<usize, sqlx::Error> {
    let mut tx = inner.pool.begin().await?;
    let rows: Vec<(i64, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT id, blob_key FROM exports WHERE id IN ( \
           SELECT id FROM exports WHERE state = 1 AND expires_at <= now() \
           ORDER BY expires_at LIMIT $1) AND state = 1 ORDER BY id FOR UPDATE SKIP LOCKED",
    )
    .bind(BATCH)
    .fetch_all(&mut *tx)
    .await?;
    let mut lowered = Vec::new();
    for (id, key) in &rows {
        if let Some(key) = key
            && lower_blob(&mut tx, key).await?
        {
            lowered.push(key.clone());
        }
        sqlx::query("UPDATE exports SET state = 3, blob_key = NULL WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    remove_archives(inner, &lowered).await;
    Ok(rows.len())
}

impl JobHandler for ExportsExpire {
    fn kind(&self) -> &'static str {
        "exports.expire"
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

    /// Batches until one finds nothing due. A rerun finds only rows still ready.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let mut total = 0;
            loop {
                let n = expire_batch(&self.0)
                    .await
                    .map_err(|e| JobError::Retryable(format!("expiring exports: {e}")))?;
                total += n;
                if i64::try_from(n).unwrap_or(i64::MAX) < BATCH {
                    break;
                }
            }
            if total > 0 {
                tracing::info!(total, "exports expired");
            }
            Ok(())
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
