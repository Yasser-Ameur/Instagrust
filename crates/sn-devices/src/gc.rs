//! The `devices.gc` job (DESIGN 4.11): deletes devices still pending 24 hours after their
//! registration, in batches found through `devices_pending`, devices revoked more than 30 days
//! ago, found through `devices_revoked`, and one-time key packages older than 60 days, found
//! through the primary key, never a last-resort package, and history transfers past their 7
//! days, whose blobs it gives back.

use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

/// Rows one statement deletes at most; the statement carries it as a literal.
const BATCH: u64 = 1_000;

/// One batch of pending devices older than 24 hours.
///
/// Both statements lock the rows they delete in ascending id order, as registration, revocation,
/// certification and rotation lock a user's devices, and skip any row another transaction holds,
/// so the gc never waits for a device row and cannot close a cycle with those writers. A skipped
/// row is deleted by a later run. `FOR UPDATE` checks each row's conditions again once it is
/// locked, so a device certified or revoked meanwhile is kept.
const PENDING_SQL: &str = "WITH doomed AS ( \
     SELECT id FROM devices WHERE certified_at IS NULL AND revoked_at IS NULL \
       AND created_at < now() - interval '24 hours' \
     ORDER BY id LIMIT 1000 FOR UPDATE SKIP LOCKED) \
     DELETE FROM devices d USING doomed WHERE d.id = doomed.id";

/// The rows of the comparison of a device link that expired, and the hello log lines older than
/// the hour they count in (DESIGN 4.10.9). Each is deleted whole: nothing refers to either.
///
/// The comparison rows are locked in ascending device order and a row another transaction holds is
/// skipped, as a purge of the user deletes them with their devices in the same order.
const LINK_SAS_SQL: &str = "DELETE FROM link_sas WHERE target_device_id IN ( \
     SELECT target_device_id FROM link_sas WHERE expires_at < now() \
     ORDER BY target_device_id LIMIT 1000 FOR UPDATE SKIP LOCKED)";
/// A line a purge of its user holds is skipped, so the gc never waits for one.
const LINK_LOG_SQL: &str = "DELETE FROM link_hello_log WHERE ctid = ANY(ARRAY( \
     SELECT ctid FROM link_hello_log WHERE at < now() - interval '1 hour' \
     LIMIT 1000 FOR UPDATE SKIP LOCKED))";

/// One batch of devices revoked more than 30 days ago. The span is fixed here and is no setting.
/// Chat has long since removed such a device from every group. A revoked device a backup or a history
/// transfer still names is kept: deleting it would cascade to that row. Chat's tables that refer
/// to devices are added to this list by the revision that creates them.
const REVOKED_SQL: &str = "WITH doomed AS ( \
     SELECT id FROM devices d WHERE revoked_at < now() - interval '30 days' \
       AND NOT EXISTS (SELECT 1 FROM backups b WHERE b.device_id = d.id) \
       AND NOT EXISTS (SELECT 1 FROM history_transfers h \
                       WHERE h.source_device_id = d.id OR h.target_device_id = d.id) \
     ORDER BY id LIMIT 1000 FOR UPDATE SKIP LOCKED) \
     DELETE FROM devices d USING doomed WHERE d.id = doomed.id";

/// One batch of one-time key packages minted more than 60 days ago (DESIGN 4.11). An id is
/// minted at the upload, so `id < $1`, the first id of that instant, walks the primary key
/// rather than reading the table. The last-resort package is never deleted here; it goes with
/// its device. A package a claim holds is skipped, and the claim deletes it.
const KEY_PACKAGES_SQL: &str = "WITH doomed AS ( \
     SELECT id FROM key_packages WHERE id < $1 AND NOT last_resort \
     ORDER BY id LIMIT 1000 FOR UPDATE SKIP LOCKED) \
     DELETE FROM key_packages k USING doomed WHERE k.id = doomed.id";

/// The next expired history transfers, oldest first, each with the owner of its blob, which is
/// the user of the sending device. The order is that of `history_transfers_expires_at`
/// (migration 0016), so the scan reads only the rows it returns.
pub(crate) const EXPIRED_HISTORY_SQL: &str = "SELECT h.target_device_id, d.user_id \
     FROM history_transfers h JOIN devices d ON d.id = h.source_device_id \
     WHERE h.expires_at <= now() ORDER BY h.expires_at, h.target_device_id LIMIT 100";

/// Deletes one expired transfer and gives its blob back, in a transaction that takes the user's
/// row first, as every writer of the user's devices does. A transfer fetched, replaced or
/// renewed since the scan is not expired any more, and nothing happens.
async fn expire_history(
    pool: &sqlx::PgPool,
    media: &sn_media::Media,
    target: i64,
    user: i64,
) -> Result<bool, sn_core::ApiError> {
    let db = |e| sn_db::map_err("expiring a history transfer", e);
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let key: Option<Vec<u8>> = sqlx::query_scalar(
        "DELETE FROM history_transfers WHERE target_device_id = $1 AND expires_at <= now() \
         RETURNING blob_key",
    )
    .bind(target)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let expired = key.is_some();
    if let Some(key) = key {
        crate::routes::archive::release(media, &mut tx, sn_core::Id::from_i64(user), &key).await?;
    }
    tx.commit().await.map_err(db)?;
    Ok(expired)
}

/// Expires every transfer past its 7 days; returns how many.
async fn expire_histories(
    pool: &sqlx::PgPool,
    media: &sn_media::Media,
) -> Result<u64, sn_core::ApiError> {
    let mut expired = 0;
    loop {
        let batch: Vec<(i64, i64)> = sqlx::query_as(EXPIRED_HISTORY_SQL)
            .fetch_all(pool)
            .await
            .map_err(|e| sn_db::map_err("listing expired history transfers", e))?;
        let size = batch.len();
        for (target, user) in batch {
            if expire_history(pool, media, target, user).await? {
                expired += 1;
            }
        }
        if size < 100 {
            return Ok(expired);
        }
    }
}

/// Runs one statement until it deletes fewer than a batch; returns the rows deleted. `before`
/// is bound as $1 when the statement has it.
async fn delete_batches(
    pool: &sqlx::PgPool,
    statement: &'static str,
    before: Option<i64>,
) -> Result<u64, sqlx::Error> {
    let mut deleted = 0;
    loop {
        let mut query = sqlx::query(statement);
        if let Some(before) = before {
            query = query.bind(before);
        }
        let done = query.execute(pool).await?;
        deleted += done.rows_affected();
        if done.rows_affected() < BATCH {
            return Ok(deleted);
        }
    }
}

struct DevicesGc {
    pool: sqlx::PgPool,
    media: sn_media::Media,
}

impl JobHandler for DevicesGc {
    fn kind(&self) -> &'static str {
        "devices.gc"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it deletes only devices still pending or revoked past the limit,
    /// and one-time key packages past theirs.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let pending = delete_batches(&self.pool, PENDING_SQL, None)
                .await
                .map_err(|e| JobError::Retryable(format!("deleting pending devices: {e}")))?;
            let revoked = delete_batches(&self.pool, REVOKED_SQL, None)
                .await
                .map_err(|e| JobError::Retryable(format!("deleting revoked devices: {e}")))?;
            let links = delete_batches(&self.pool, LINK_SAS_SQL, None)
                .await
                .map_err(|e| JobError::Retryable(format!("deleting link comparisons: {e}")))?;
            let log = delete_batches(&self.pool, LINK_LOG_SQL, None)
                .await
                .map_err(|e| JobError::Retryable(format!("pruning the link hello log: {e}")))?;
            let cutoff = crate::now_ms().saturating_sub(crate::KEY_PACKAGE_DAYS * crate::DAY_MS);
            let key_packages = delete_batches(
                &self.pool,
                KEY_PACKAGES_SQL,
                Some(sn_core::Id::min_at(cutoff).as_i64()),
            )
            .await
            .map_err(|e| JobError::Retryable(format!("deleting key packages: {e}")))?;
            let histories = expire_histories(&self.pool, &self.media)
                .await
                .map_err(|e| JobError::Retryable(format!("expiring history transfers: {e}")))?;
            tracing::info!(
                pending,
                revoked,
                key_packages,
                histories,
                links,
                log,
                "devices deleted"
            );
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

pub(crate) fn handlers(pool: &sqlx::PgPool, media: &sn_media::Media) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(DevicesGc {
        pool: pool.clone(),
        media: media.clone(),
    })]
}
