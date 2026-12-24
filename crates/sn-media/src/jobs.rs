//! The job handlers of the crate (DESIGN 4.9, 4.11): `media.process_image`, `upload.gc` and
//! `blob.gc` with its weekly sweep, and the steps every media job shares (start under the lease,
//! the failure policy, staging and the store transaction), which `media.process_video` uses too.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sn_core::{BoxFut, Id};
use sn_jobs::{ClaimedJob, JobError, JobHandler, NewJob};
use sn_store::{BlobName, Ext};
use sqlx::{Connection, PgConnection};

use crate::media::release_where;
use crate::worker::{FailCode, ImageRequest, ImageResult};
use crate::{Media, UploadPurpose, blobs, sandbox, worker};

pub(crate) const IMAGE_KIND: &str = "media.process_image";
pub(crate) const VIDEO_KIND: &str = "media.process_video";
pub(crate) const SETTLED_KIND: &str = "media.settled";
const UPLOAD_GC_KIND: &str = "upload.gc";
const BLOB_GC_KIND: &str = "blob.gc";
/// Every media job may run this many times (DESIGN 4.9.2: internal errors up to 8 times).
pub(crate) const MEDIA_MAX_ATTEMPTS: i32 = 8;
/// Rows the collectors take per statement or transaction; a run loops until a batch is short.
const GC_ROWS: i64 = 100;
const FINISHED_ROWS: i64 = 10_000;
/// A staging file of an upload whose row never committed is left this long first, so a
/// `POST /uploads` between its file and its commit keeps its file.
const ORPHAN_PART_AGE: Duration = Duration::from_secs(3600);
/// A copy of a rendition left in staging by a crash is removed after this long.
const ORPHAN_TMP_AGE: Duration = Duration::from_secs(24 * 3600);

/// The statements of `upload.gc`, each through its partial index of DESIGN 4.3.4 and with a
/// literal LIMIT, so a generic plan keeps the index scan.
///
/// Open uploads past their deadline (no bytes for the idle expiry, or 24 hours after creation);
/// `$1` is the media clock. The collector marks each busy before it abandons it, so a `PUT`
/// never writes into a part being collected.
pub(crate) const EXPIRED_SQL: &str = "SELECT id FROM uploads \
     WHERE state = 0 AND expires_at <= $1 ORDER BY expires_at LIMIT @LIMIT@";
/// Abandons the uploads `$1` names that are still open and past their deadline at `$2` (a `PUT`
/// that finished between the pick and the mark moved the deadline), and gives their declared
/// bytes back to the counter of the UTC day they were created on, if the owner's counter still
/// holds that day (never below 0): an upload that never completed does not keep the daily quota
/// (DESIGN 4.4.3). Lock order: uploads, then user_storage.
pub(crate) const ABANDON_SQL: &str = "WITH gone AS ( \
       UPDATE uploads SET state = 2 \
       WHERE id = ANY(ARRAY(SELECT id FROM uploads WHERE id = ANY($1) ORDER BY id FOR UPDATE)) \
         AND state = 0 AND expires_at <= $2 \
       RETURNING id, owner_id, declared_size, (created_at AT TIME ZONE 'UTC')::date AS day), \
     refund AS ( \
       UPDATE user_storage s SET day_bytes = greatest(s.day_bytes - g.bytes, 0) \
       FROM (SELECT owner_id, day, sum(declared_size)::bigint AS bytes FROM gone GROUP BY 1, 2) g \
       WHERE s.user_id = g.owner_id AND s.day = g.day) \
     SELECT id FROM gone";
pub(crate) const UNREGISTERED_SQL: &str = "SELECT id FROM uploads WHERE state = 1 \
     AND result_blob IS NOT NULL AND registered_at IS NULL \
     AND created_at < now() - interval '24 hours' ORDER BY created_at LIMIT @LIMIT@";
pub(crate) const UNATTACHED_SQL: &str = "SELECT id FROM media_assets WHERE attached_at IS NULL \
     AND state IN (0, 1, 2, 3) AND created_at < now() - interval '24 hours' \
     ORDER BY created_at LIMIT @LIMIT@";
/// Failed assets older than 7 days, through `media_failed`.
pub(crate) const FAILED_SQL: &str = "SELECT id FROM media_assets WHERE state = 3 \
     AND updated_at < now() - interval '7 days' ORDER BY updated_at LIMIT @LIMIT@";
/// Finished upload rows after 7 days, except a registration not yet released, which
/// `Media::release_blob` still needs.
pub(crate) const FINISHED_SQL: &str = "DELETE FROM uploads WHERE id = ANY(ARRAY( \
     SELECT id FROM uploads WHERE id = ANY(ARRAY(SELECT id FROM uploads \
       WHERE state IN (1, 2) AND created_at < now() - interval '7 days' \
       AND (registered_at IS NULL OR released_at IS NOT NULL) \
       ORDER BY created_at LIMIT @LIMIT@)) \
     ORDER BY id FOR UPDATE))";

/// The CAS that moves an asset into processing at the start of an attempt, fenced by the job's
/// lease token (DESIGN 4.9.2, 4.11). An attempt after a crash finds it in processing already.
pub(crate) const START_SQL: &str = "UPDATE media_assets SET state = 1, updated_at = now() \
     WHERE id = $1 AND state IN (0, 1) \
     AND EXISTS (SELECT 1 FROM jobs WHERE id = $2 AND lease_token = $3 AND state = 1) \
     RETURNING owner_id, staging_file, purpose";
/// The final step's lock on the asset, still processing and still under this lease.
const LOCK_PROCESSING_SQL: &str = "SELECT owner_id FROM media_assets \
     WHERE id = $1 AND state = 1 \
     AND EXISTS (SELECT 1 FROM jobs WHERE id = $2 AND lease_token = $3 AND state = 1) \
     FOR UPDATE";
/// The asset's content hash is among the blocked ones (exact SHA-256 of the uploaded bytes).
const BLOCKED_ASSET_SQL: &str = "SELECT 1 FROM media_assets m \
     JOIN blocked_hashes b ON b.content_hash = m.content_hash WHERE m.id = $1";
/// Back to uploaded for a retry.
const RETRY_SQL: &str = "UPDATE media_assets SET state = 0, updated_at = now() \
     WHERE id = $1 AND state = 1 \
     AND EXISTS (SELECT 1 FROM jobs WHERE id = $2 AND lease_token = $3 AND state = 1)";
/// A deterministic failure, final at once.
const FAIL_SQL: &str = "UPDATE media_assets SET state = 3, failure = $4, staging_file = NULL, updated_at = now() \
     WHERE id = $1 AND state = 1 \
     AND EXISTS (SELECT 1 FROM jobs WHERE id = $2 AND lease_token = $3 AND state = 1)";

/// The media id of a media job's payload `{"media_id":"<Id>"}`.
pub(crate) fn media_of(job: &ClaimedJob) -> Option<Id> {
    job.payload
        .get("media_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.parse().ok())
}

/// Enqueues `media.settled` with dedup key `settled:<media_id>` and the literal payload
/// `{"media_id":"<Id>"}` in the caller's transaction (DESIGN 4.9.2).
pub(crate) async fn enqueue_settled(
    media: &Media,
    conn: &mut PgConnection,
    media_id: Id,
) -> Result<(), sqlx::Error> {
    media
        .inner
        .jobs
        .enqueue(
            conn,
            NewJob {
                kind: SETTLED_KIND,
                dedup_key: format!("settled:{media_id}"),
                payload: serde_json::json!({ "media_id": media_id.to_string() }),
                delay: Duration::ZERO,
                owner_id: None,
                max_attempts: MEDIA_MAX_ATTEMPTS,
            },
        )
        .await
        .map(|_| ())
}

/// Runs `work` in a transaction that ends with an explicit commit or rollback on every path.
async fn in_transaction<T>(
    media: &Media,
    work: impl for<'c> FnOnce(&'c mut PgConnection) -> BoxFut<'c, Result<(T, bool), sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    let mut conn = media.inner.pool.acquire().await?;
    let mut tx = conn.begin().await?;
    match work(&mut tx).await {
        Ok((value, true)) => {
            tx.commit().await?;
            Ok(value)
        }
        Ok((value, false)) => {
            tx.rollback().await?;
            Ok(value)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

pub(crate) fn retryable(context: &str, e: impl std::fmt::Display) -> JobError {
    JobError::Retryable(format!("internal: {context}: {e}"))
}

/// The label of a worker outcome for `sn_media_worker_exit_total{code}`.
pub(crate) fn exit_label(code: Option<FailCode>) -> &'static str {
    match code {
        None => "ok",
        Some(FailCode::UnsupportedFormat) => "unsupported_format",
        Some(FailCode::BadContainer) => "bad_container",
        Some(FailCode::TooManyPixels) => "too_many_pixels",
        Some(FailCode::TooLarge) => "too_large",
        Some(FailCode::Corrupt) => "corrupt",
        Some(FailCode::TooLong) => "too_long",
        Some(FailCode::NotVertical) => "not_vertical",
        Some(FailCode::NoVideoStream) => "no_video_stream",
        Some(FailCode::Timeout) => "timeout",
        Some(FailCode::Killed) => "killed",
        Some(FailCode::Internal) => "internal",
        Some(FailCode::TooSmall) => "too_small",
        Some(FailCode::FrameRateTooHigh) => "frame_rate_too_high",
    }
}

/// The failure code a dead media job leaves on its asset: `timeout` after a timeout or a kill
/// (retried once), else `internal` (DESIGN 4.9.2). The handler writes the code first in its error.
fn dead_failure(last_error: &str) -> &'static str {
    if last_error.starts_with("timeout") || last_error.starts_with("killed") {
        "timeout"
    } else {
        "internal"
    }
}

/// Marks the asset of a dead media job failed and enqueues its settling, inside the transaction
/// that marks the job dead. Shared by the image and video handlers.
pub(crate) async fn fail_dead_asset(
    media: &Media,
    conn: &mut PgConnection,
    job: &ClaimedJob,
    last_error: &str,
) -> Result<(), sqlx::Error> {
    let Some(media_id) = media_of(job) else {
        tracing::error!(id = %job.id, "a media job without a media id died");
        return Ok(());
    };
    let failed: Option<i64> = sqlx::query_scalar(
        "UPDATE media_assets SET state = 3, failure = $2, staging_file = NULL, updated_at = now() \
         WHERE id = $1 AND state IN (0, 1) RETURNING id",
    )
    .bind(media_id.as_i64())
    .bind(dead_failure(last_error))
    .fetch_optional(&mut *conn)
    .await?;
    if failed.is_some() {
        enqueue_settled(media, conn, media_id).await?;
    }
    Ok(())
}

/// One attempt of a media job that found its asset to process.
pub(crate) struct Started {
    pub(crate) media_id: Id,
    pub(crate) owner: Id,
    pub(crate) purpose: UploadPurpose,
    /// The upload's staging file.
    pub(crate) staging: PathBuf,
    /// `work/{job_id}-{lease_token}`, absolute.
    pub(crate) work: PathBuf,
}

/// Moves the job's asset into processing under the job's lease. None when the asset settled,
/// was deleted, or the lease is lost: then there is nothing to do.
pub(crate) async fn start(media: &Media, job: &ClaimedJob) -> Result<Option<Started>, JobError> {
    let inner = &media.inner;
    let Some(media_id) = media_of(job) else {
        return Err(JobError::Permanent(
            "internal: payload without media_id".to_owned(),
        ));
    };
    let started: Option<(i64, Option<String>, i16)> = sqlx::query_as(START_SQL)
        .bind(media_id.as_i64())
        .bind(job.id.as_i64())
        .bind(job.lease_token)
        .fetch_optional(&inner.pool)
        .await
        .map_err(|e| retryable("starting", e))?;
    let Some((owner, Some(staging), purpose)) = started else {
        return Ok(None);
    };
    let purpose = UploadPurpose::from_i16(purpose)
        .ok_or_else(|| JobError::Permanent(format!("internal: unknown purpose {purpose}")))?;
    let staging = staging_file(media, &staging).ok_or_else(|| {
        JobError::Retryable(format!(
            "internal: staging file {staging:?} is not an upload"
        ))
    })?;
    let work = absolute(&lease_work_dir(inner.store.as_ref(), job))
        .map_err(|e| retryable("work folder", e))?;
    Ok(Some(Started {
        media_id,
        owner: Id::from_i64(owner),
        purpose,
        staging,
        work,
    }))
}

/// A fresh job folder: `in/input` a copy of the upload, an empty `out`.
pub(crate) async fn prepare_work(staging: &Path, work: &Path) -> std::io::Result<()> {
    let (src, work) = (staging.to_path_buf(), work.to_path_buf());
    blocking(move || {
        match std::fs::remove_dir_all(&work) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        std::fs::create_dir_all(work.join("in"))?;
        std::fs::create_dir_all(work.join("out"))?;
        std::fs::copy(&src, work.join("in").join("input")).map(|_| ())
    })
    .await
}

/// A worker failure: deterministic codes are final at once and settle the asset; a timeout or
/// kill goes back to uploaded and is retried once; an internal error goes back to uploaded and
/// is retried up to the job's attempts (DESIGN 4.9.2).
pub(crate) async fn fail_attempt(
    media: &Media,
    job: &ClaimedJob,
    media_id: Id,
    staging: &Path,
    code: FailCode,
    detail: &str,
) -> Result<(), JobError> {
    let label = exit_label(Some(code));
    if code.is_deterministic() {
        let settle = media.clone();
        let lease = (job.id.as_i64(), job.lease_token);
        let failed = in_transaction(media, move |tx| {
            Box::pin(async move {
                let done = sqlx::query(FAIL_SQL)
                    .bind(media_id.as_i64())
                    .bind(lease.0)
                    .bind(lease.1)
                    .bind(label)
                    .execute(&mut *tx)
                    .await?;
                let moved = done.rows_affected() == 1;
                if moved {
                    enqueue_settled(&settle, tx, media_id).await?;
                }
                Ok((moved, true))
            })
        })
        .await
        .map_err(|e| retryable("failing the asset", e))?;
        if failed {
            remove_file(staging).await;
        }
        return Ok(());
    }
    sqlx::query(RETRY_SQL)
        .bind(media_id.as_i64())
        .bind(job.id.as_i64())
        .bind(job.lease_token)
        .execute(&media.inner.pool)
        .await
        .map_err(|e| retryable("readying the asset for a retry", e))?;
    let message = format!("{label}: {detail}");
    Err(match code {
        FailCode::Timeout | FailCode::Killed => JobError::RetryOnce(message),
        _ => JobError::Retryable(message),
    })
}

/// What a finished asset records besides its files.
pub(crate) struct Ready {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) thumbhash: Vec<u8>,
    pub(crate) duration_ms: Option<i32>,
}

/// The store step of every media job (DESIGN 4.9.3, 4.9.4): in one short transaction it locks
/// the asset under the lease, counts the storage, raises the blob rows, puts the files, writes
/// the file rows, moves the asset to ready and enqueues its settling. The staging copies a put
/// did not consume are removed afterwards; the upload's staging file goes once the commit is in.
pub(crate) async fn store_ready(
    media: &Media,
    job: &ClaimedJob,
    media_id: Id,
    owner: Id,
    staging: &Path,
    staged: Vec<Staged>,
    ready: Ready,
) -> Result<(), JobError> {
    let byte_size: i64 = staged.iter().map(|s| s.size).sum();
    let mut names: Vec<(BlobName, i64, i32)> = Vec::new();
    for s in &staged {
        match names.iter_mut().find(|n| n.0 == s.name) {
            Some(n) => n.2 += 1,
            None => names.push((s.name, s.size, 1)),
        }
    }
    let settle = media.clone();
    let lease = (job.id.as_i64(), job.lease_token);
    let files = staged.clone();
    let stored = in_transaction(media, move |tx| {
        Box::pin(async move {
            let held: Option<i64> = sqlx::query_scalar(LOCK_PROCESSING_SQL)
                .bind(media_id.as_i64())
                .bind(lease.0)
                .bind(lease.1)
                .fetch_optional(&mut *tx)
                .await?;
            if held.is_none() {
                return Ok((false, false));
            }
            // Content blocked while the job ran is never made ready: the asset is released, as
            // a complete of blocked content makes none, and settles so a post waiting on it ends.
            let blocked: Option<i32> = sqlx::query_scalar(BLOCKED_ASSET_SQL)
                .bind(media_id.as_i64())
                .fetch_optional(&mut *tx)
                .await?;
            if blocked.is_some() {
                crate::media::release_where(tx, media_id, false).await?;
                enqueue_settled(&settle, tx, media_id).await?;
                return Ok((true, true));
            }
            sqlx::query(
                "INSERT INTO user_storage (user_id, total_bytes) VALUES ($1, $2) \
                 ON CONFLICT (user_id) DO UPDATE SET total_bytes = user_storage.total_bytes + EXCLUDED.total_bytes",
            )
            .bind(owner.as_i64())
            .bind(byte_size)
            .execute(&mut *tx)
            .await?;
            // The rows are raised before the files are put, and the commit comes after.
            blobs::raise(tx, &names).await?;
            for (name, _, _) in &names {
                let Some(source) = files.iter().find(|f| f.name == *name) else {
                    continue;
                };
                settle
                    .inner
                    .store
                    .put_file(*name, &source.path)
                    .await
                    .map_err(|e| sqlx::Error::Io(std::io::Error::other(e)))?;
            }
            for f in &files {
                sqlx::query(
                    "INSERT INTO media_files (media_id, name, blob_key, blob_ext, width, height, bitrate_kbps, byte_size) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(media_id.as_i64())
                .bind(&f.file_name)
                .bind(f.name.key.0.to_vec())
                .bind(f.name.ext.as_i16())
                .bind(f.width)
                .bind(f.height)
                .bind(f.bitrate)
                .bind(f.size)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query(
                "UPDATE media_assets SET state = 2, width = $2, height = $3, thumbhash = $4, \
                 duration_ms = $5, byte_size = $6, staging_file = NULL, failure = NULL, \
                 updated_at = now() WHERE id = $1",
            )
            .bind(media_id.as_i64())
            .bind(ready.width)
            .bind(ready.height)
            .bind((!ready.thumbhash.is_empty()).then_some(&ready.thumbhash))
            .bind(ready.duration_ms)
            .bind(byte_size)
            .execute(&mut *tx)
            .await?;
            enqueue_settled(&settle, tx, media_id).await?;
            Ok((true, true))
        })
    })
    .await;
    // Copies a put did not consume (the transaction stopped first, or a name repeated).
    for s in &staged {
        remove_file(&s.path).await;
    }
    match stored {
        Ok(true) => {
            remove_file(staging).await;
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(e) => {
            let _ = sqlx::query(RETRY_SQL)
                .bind(media_id.as_i64())
                .bind(job.id.as_i64())
                .bind(job.lease_token)
                .execute(&media.inner.pool)
                .await;
            Err(retryable("storing the renditions", e))
        }
    }
}

/// `media.process_image` (DESIGN 4.9.3): copy the staging file into the job's `in`, run the
/// worker, copy each checked output into staging while hashing it, then store them
/// (`store_ready`).
pub(crate) struct ImageJob {
    media: Media,
}

impl ImageJob {
    pub(crate) fn new(media: Media) -> ImageJob {
        ImageJob { media }
    }

    async fn process(&self, job: &ClaimedJob) -> Result<(), JobError> {
        let Some(started) = start(&self.media, job).await? else {
            return Ok(());
        };
        let outcome = self.attempt(job, &started).await;
        remove_dir(&started.work).await;
        outcome
    }

    async fn attempt(&self, job: &ClaimedJob, started: &Started) -> Result<(), JobError> {
        let inner = &self.media.inner;
        let (media_id, staging, work) = (started.media_id, &started.staging, &started.work);
        prepare_work(staging, work)
            .await
            .map_err(|e| retryable("copying the upload into the job", e))?;
        let out = work.join("out");
        let cfg = &inner.cfg;
        let req = ImageRequest {
            input: work.join("in").join("input"),
            out_dir: out.clone(),
            max_pixels: cfg.max_image_pixels,
            max_input_bytes: cfg.max_image_bytes,
            widths: cfg.image_widths.clone(),
            jpeg_quality: cfg.jpeg_quality,
            max_memory_bytes: cfg.worker_memory_limit_bytes,
        };
        let began = Instant::now();
        let result = worker::run_image(cfg, &req).await;
        inner
            .metrics
            .histogram("sn_media_processing_duration_us", &[("kind", "image")])
            .observe_us(u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX));
        inner
            .metrics
            .counter(
                "sn_media_worker_exit_total",
                &[("code", exit_label(result.as_ref().err().map(|e| e.0)))],
            )
            .inc();
        let result = match result {
            Ok(result) => result,
            Err((code, detail)) => {
                return fail_attempt(&self.media, job, media_id, staging, code, &detail).await;
            }
        };
        let ext = if started.purpose == UploadPurpose::InstantImage {
            Ext::Private
        } else {
            Ext::Jpg
        };
        let staged = stage_outputs(&self.media, &out, &result, ext)
            .await
            .map_err(|e| retryable("staging the renditions", e))?;
        let ready = Ready {
            width: i32::try_from(result.width).unwrap_or(i32::MAX),
            height: i32::try_from(result.height).unwrap_or(i32::MAX),
            // The placeholder of an Instant's photo would be a blurred copy of it: none is kept.
            thumbhash: if started.purpose == UploadPurpose::InstantImage {
                Vec::new()
            } else {
                result.thumbhash
            },
            duration_ms: None,
        };
        store_ready(
            &self.media,
            job,
            media_id,
            started.owner,
            staging,
            staged,
            ready,
        )
        .await
    }
}

impl JobHandler for ImageJob {
    fn kind(&self) -> &'static str {
        IMAGE_KIND
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(120)
    }

    fn concurrency(&self) -> usize {
        self.media.inner.cfg.image_workers.max(1)
    }

    fn per_owner(&self) -> i64 {
        i64::from(self.media.inner.cfg.max_running_media_jobs_per_user)
    }

    fn run<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        Box::pin(self.process(job))
    }

    fn stopped<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, ()> {
        Box::pin(remove_stopped_work(&self.media, job))
    }

    fn on_dead<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(fail_dead_asset(&self.media, conn, job, last_error))
    }
}

/// One output copied out of the child's folder into a staging file the server created, with
/// the `media_files` columns it gets.
#[derive(Clone)]
pub(crate) struct Staged {
    pub(crate) file_name: String,
    pub(crate) name: BlobName,
    pub(crate) path: PathBuf,
    pub(crate) size: i64,
    pub(crate) width: Option<i32>,
    pub(crate) height: Option<i32>,
    pub(crate) bitrate: Option<i32>,
}

/// Copies `source` into a new staging file of the server's own, hashing it into its blob key on
/// the way, refusing more than `limit` bytes, and flushes the copy, so `put_file` inside the
/// store transaction finds the bytes on disk already. The copy is removed on error.
pub(crate) fn copy_to_staging(
    keys: &sn_store::KeyDeriver,
    store: &dyn sn_store::BlobStore,
    source: &mut dyn Read,
    ext: Ext,
    limit: u64,
) -> std::io::Result<(PathBuf, BlobName, i64)> {
    let path = store.staging_path(&format!("{}.tmp", random_hex()?));
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let copied = (|| {
        let mut hasher = keys.hasher();
        let mut buf = vec![0u8; 64 * 1024];
        let mut size: u64 = 0;
        loop {
            let n = source.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let chunk = buf.get(..n).unwrap_or_default();
            size += n as u64;
            if size > limit {
                return Err(std::io::Error::other("an output grew past its cap"));
            }
            hasher.update(chunk);
            copy.write_all(chunk)?;
        }
        copy.flush()?;
        copy.sync_all()?;
        Ok((hasher.finish(), size))
    })();
    match copied {
        Ok((key, size)) => Ok((
            path,
            BlobName { key, ext },
            i64::try_from(size).unwrap_or(i64::MAX),
        )),
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(e)
        }
    }
}

/// Copies every output through `sandbox::open_child_output` into a new staging file of the
/// server's own (`copy_to_staging`), so the store never receives a file the child wrote
/// (DESIGN 4.9.5, THREAT-MODEL T17). On a blocking thread, holding nothing else.
async fn stage_outputs(
    media: &Media,
    out: &Path,
    result: &ImageResult,
    ext: Ext,
) -> std::io::Result<Vec<Staged>> {
    let wanted: Vec<(String, String, u32, u32)> = result
        .outputs
        .iter()
        .map(|o| (o.name.clone(), o.file.clone(), o.width, o.height))
        .collect();
    let keys = media.inner.keys.clone();
    let store = media.inner.store.clone();
    let out = out.to_path_buf();
    blocking(move || {
        let mut staged: Vec<Staged> = Vec::with_capacity(wanted.len());
        let result = (|| {
            for (file_name, file, width, height) in wanted {
                let mut source = sandbox::open_child_output(&out, Path::new(&file))?;
                let (path, name, size) = copy_to_staging(
                    &keys,
                    store.as_ref(),
                    &mut source,
                    ext,
                    sandbox::MAX_CHILD_FILE_BYTES,
                )?;
                staged.push(Staged {
                    file_name,
                    name,
                    path,
                    size,
                    width: Some(i32::try_from(width).unwrap_or(i32::MAX)),
                    height: Some(i32::try_from(height).unwrap_or(i32::MAX)),
                    bitrate: None,
                });
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok(staged),
            Err(e) => {
                for s in &staged {
                    let _ = std::fs::remove_file(&s.path);
                }
                Err(e)
            }
        }
    })
    .await
}

/// 16 lower case hex digits from the OS random source, for a staging name.
pub(crate) fn random_hex() -> std::io::Result<String> {
    let n = getrandom::u64().map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(format!("{n:016x}"))
}

/// The path of an asset's staging file from its column, `staging/<upload id>.part`; None for
/// anything else, so a column the job did not write is never followed.
pub(crate) fn staging_file(media: &Media, column: &str) -> Option<PathBuf> {
    let leaf = column.strip_prefix("staging/")?;
    let id = leaf.strip_suffix(".part")?;
    id.parse::<Id>().ok()?;
    Some(media.inner.store.staging_path(leaf))
}

/// The work folder of one lease of a job, `work/{job_id}-{lease_token}`: a run whose lease was
/// lost and the run that took the job over never share a folder, so neither removes the other's.
pub(crate) fn lease_work_dir(store: &dyn sn_store::BlobStore, job: &ClaimedJob) -> PathBuf {
    store
        .work_dir(job.id)
        .with_file_name(format!("{}-{}", job.id, job.lease_token))
}

/// The job id and lease token of a work folder's name; None for any other name.
fn lease_of_folder(name: &str) -> Option<(i64, i64)> {
    let (job, token) = name.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(job) || !digits(token) {
        return None;
    }
    Some((job.parse().ok()?, token.parse().ok()?))
}

/// An absolute, normal path without a verbatim prefix, which `worker::run_image` requires; the
/// store root may be relative in development.
pub(crate) fn absolute(path: &Path) -> std::io::Result<PathBuf> {
    std::path::absolute(path)
}

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

pub(crate) async fn remove_file(path: &Path) {
    let path = path.to_path_buf();
    let _ = blocking(move || match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(path = %path.display(), error = %e, "removing a file failed");
            Ok(())
        }
        _ => Ok(()),
    })
    .await;
}

/// The work folder of a job the runner stopped at shutdown (`JobHandler::stopped`), removed after
/// its lease was released; tried again every 100 ms while a killed child still holds its files open
/// (Windows), until the runner's release limit ends the wait.
pub(crate) async fn remove_stopped_work(media: &Media, job: &ClaimedJob) {
    let work = lease_work_dir(media.inner.store.as_ref(), job);
    loop {
        let again = work.clone();
        let gone = blocking(move || {
            Ok(match std::fs::remove_dir_all(&again) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            })
        })
        .await
        .unwrap_or(false);
        if gone {
            return;
        }
        tokio::time::sleep(STOPPED_REMOVE_PAUSE).await;
    }
}

/// How long `remove_stopped_work` waits between tries.
const STOPPED_REMOVE_PAUSE: Duration = Duration::from_millis(100);

pub(crate) async fn remove_dir(path: &Path) {
    let path = path.to_path_buf();
    let _ = blocking(move || match std::fs::remove_dir_all(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(path = %path.display(), error = %e, "removing a job folder failed");
            Ok(())
        }
        _ => Ok(()),
    })
    .await;
}

/// `upload.gc`, hourly (DESIGN 4.11): expired uploads abandoned and their staging files removed;
/// unregistered ciphertext released after 24 hours; assets never attached released after 24
/// hours and failed ones after 7 days; upload rows finished more than 7 days ago deleted; staging
/// files that no live upload or asset needs removed.
pub(crate) struct UploadGc {
    media: Media,
}

impl UploadGc {
    pub(crate) fn new(media: Media) -> UploadGc {
        UploadGc { media }
    }

    async fn collect(&self) -> Result<(), sqlx::Error> {
        self.abandon_expired().await?;
        self.release_unregistered().await?;
        self.release_assets(UNATTACHED_SQL, true).await?;
        self.release_assets(FAILED_SQL, false).await?;
        let delete = blobs::with_limit(FINISHED_SQL, FINISHED_ROWS);
        loop {
            let done = sqlx::query(sqlx::AssertSqlSafe(delete.clone()))
                .execute(&self.media.inner.pool)
                .await?;
            if done.rows_affected() < FINISHED_ROWS.unsigned_abs() {
                break;
            }
        }
        self.remove_stale_staging().await?;
        self.remove_stale_work().await
    }

    /// Abandons expired open uploads a batch at a time. Each is marked busy first, as a `PUT`
    /// marks it, and an upload a `PUT` or complete holds is left for the next run; the parts go
    /// while the marks are still held.
    async fn abandon_expired(&self) -> Result<(), sqlx::Error> {
        let sql = blobs::with_limit(EXPIRED_SQL, GC_ROWS);
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .bind(self.media.now())
                .fetch_all(&self.media.inner.pool)
                .await?;
            let marks: Vec<(i64, _)> = ids
                .iter()
                .filter_map(|id| Some((*id, self.media.try_busy(Id::from_i64(*id))?)))
                .collect();
            let marked: Vec<i64> = marks.iter().map(|m| m.0).collect();
            let gone: Vec<i64> = sqlx::query_scalar(ABANDON_SQL)
                .bind(&marked)
                .bind(self.media.now())
                .fetch_all(&self.media.inner.pool)
                .await?;
            for id in &gone {
                remove_file(&self.media.inner.store.staging_path(&format!("{id}.part"))).await;
            }
            drop(marks);
            if gone.is_empty() || ids.len() < usize::try_from(GC_ROWS).unwrap_or(usize::MAX) {
                return Ok(());
            }
        }
    }

    /// Each unregistered ciphertext upload older than 24 hours in a transaction of its own:
    /// the upload, then its owner's storage, then the blob row.
    async fn release_unregistered(&self) -> Result<(), sqlx::Error> {
        let sql = blobs::with_limit(UNREGISTERED_SQL, GC_ROWS);
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .fetch_all(&self.media.inner.pool)
                .await?;
            for id in &ids {
                let id = *id;
                in_transaction(&self.media, move |tx| {
                    Box::pin(async move {
                        let row: Option<(i64, Vec<u8>, i16, i64)> = sqlx::query_as(
                            "SELECT owner_id, result_blob, result_ext, declared_size FROM uploads \
                             WHERE id = $1 AND state = 1 AND result_blob IS NOT NULL \
                             AND registered_at IS NULL FOR UPDATE",
                        )
                        .bind(id)
                        .fetch_optional(&mut *tx)
                        .await?;
                        let Some((owner, key, ext, size)) = row else {
                            return Ok(((), false));
                        };
                        sqlx::query(
                            "UPDATE user_storage SET total_bytes = greatest(total_bytes - $2, 0) \
                             WHERE user_id = $1",
                        )
                        .bind(owner)
                        .bind(size)
                        .execute(&mut *tx)
                        .await?;
                        if let Some(name) = crate::media::blob_name(&key, ext) {
                            blobs::lower(tx, name, 1).await?;
                        }
                        sqlx::query("UPDATE uploads SET state = 2 WHERE id = $1")
                            .bind(id)
                            .execute(&mut *tx)
                            .await?;
                        Ok(((), true))
                    })
                })
                .await?;
            }
            if ids.len() < usize::try_from(GC_ROWS).unwrap_or(usize::MAX) {
                return Ok(());
            }
        }
    }

    /// Releases each asset `select` finds, one transaction each; with `only_unattached` an asset
    /// attached since it was chosen stays.
    async fn release_assets(&self, select: &str, only_unattached: bool) -> Result<(), sqlx::Error> {
        let sql = blobs::with_limit(select, GC_ROWS);
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .fetch_all(&self.media.inner.pool)
                .await?;
            let mut released = 0;
            for id in &ids {
                let id = Id::from_i64(*id);
                let done = in_transaction(&self.media, move |tx| {
                    Box::pin(async move {
                        let done = release_where(tx, id, only_unattached).await?;
                        Ok((done, true))
                    })
                })
                .await?;
                released += usize::from(done);
            }
            if released == 0 || ids.len() < usize::try_from(GC_ROWS).unwrap_or(usize::MAX) {
                return Ok(());
            }
        }
    }

    /// Removes the work folders of leases no longer held: a run that lost its lease, or a process
    /// that died, leaves its `work/{job_id}-{lease_token}` behind. A lease is held while its job
    /// is running with that token; a run's folder exists only after its claim committed, so a
    /// folder of a held lease is never taken.
    async fn remove_stale_work(&self) -> Result<(), sqlx::Error> {
        let Some(dir) = self
            .media
            .inner
            .store
            .work_dir(Id::from_i64(0))
            .parent()
            .map(Path::to_path_buf)
        else {
            return Ok(());
        };
        let listed = blocking(move || {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(lease) = lease_of_folder(&name) {
                    found.push((lease, entry.path()));
                }
            }
            Ok(found)
        })
        .await;
        let found = match listed {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(error = %e, "listing work folders failed");
                return Ok(());
            }
        };
        for chunk in found.chunks(1000) {
            let ids: Vec<i64> = chunk.iter().map(|((job, _), _)| *job).collect();
            let held: Vec<(i64, i64)> =
                sqlx::query_as("SELECT id, lease_token FROM jobs WHERE id = ANY($1) AND state = 1")
                    .bind(&ids)
                    .fetch_all(&self.media.inner.pool)
                    .await?;
            for (lease, path) in chunk {
                if !held.contains(lease) {
                    remove_dir(path).await;
                }
            }
        }
        Ok(())
    }

    /// Removes staging files that nothing needs: an upload's `.part` unless the upload is still
    /// receiving, or complete with its asset not yet processed; a `.part` without a row once it
    /// is an hour old; a rendition copy (`.tmp`) after a day. A part the snapshot finds unneeded
    /// is decided again under its upload's row lock, which a completion holds until it commits,
    /// and removed while that lock is held.
    async fn remove_stale_staging(&self) -> Result<(), sqlx::Error> {
        let store = self.media.inner.store.clone();
        let Some(dir) = store.staging_path("probe").parent().map(Path::to_path_buf) else {
            return Ok(());
        };
        let listed = blocking(move || {
            let mut parts = Vec::new();
            let mut old_tmp = Vec::new();
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let age = meta
                    .modified()
                    .ok()
                    .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
                    .unwrap_or(Duration::ZERO);
                if let Some(id) = name
                    .strip_suffix(".part")
                    .and_then(|i| i.parse::<i64>().ok())
                {
                    parts.push((id, entry.path(), age));
                } else if name.ends_with(".tmp") && age > ORPHAN_TMP_AGE {
                    old_tmp.push(entry.path());
                }
            }
            Ok((parts, old_tmp))
        })
        .await;
        let (parts, old_tmp) = match listed {
            Ok(listed) => listed,
            Err(e) => {
                tracing::warn!(error = %e, "listing staging failed");
                return Ok(());
            }
        };
        for path in old_tmp {
            remove_file(&path).await;
        }
        for chunk in parts.chunks(1000) {
            let ids: Vec<i64> = chunk.iter().map(|p| p.0).collect();
            let needed: Vec<(i64, bool)> = sqlx::query_as(
                "SELECT u.id, coalesce((u.state = 0 AND u.expires_at > $2) \
                   OR (u.state = 1 AND m.state IN (0, 1)), false) \
                 FROM uploads u LEFT JOIN media_assets m ON m.id = u.result_media \
                 WHERE u.id = ANY($1)",
            )
            .bind(&ids)
            .bind(self.media.now())
            .fetch_all(&self.media.inner.pool)
            .await?;
            for (id, path, age) in chunk {
                match needed.iter().find(|n| n.0 == *id) {
                    Some((_, true)) => {}
                    Some((_, false)) => {
                        // A `PUT` or complete holding the upload keeps its part.
                        if let Some(_busy) = self.media.try_busy(Id::from_i64(*id)) {
                            self.remove_part_if_unneeded(*id, path).await?;
                        }
                    }
                    None if *age >= ORPHAN_PART_AGE => remove_file(path).await,
                    None => {}
                }
            }
        }
        Ok(())
    }
}

impl UploadGc {
    /// Removes an upload's part when its row, locked, still says nothing needs it.
    async fn remove_part_if_unneeded(&self, id: i64, path: &Path) -> Result<(), sqlx::Error> {
        let path = path.to_path_buf();
        let now = self.media.now();
        in_transaction(&self.media, move |tx| {
            Box::pin(async move {
                // The lock first; the decision in a statement of its own, whose snapshot sees
                // what the completion committed while this one waited (a locking read sees the
                // new version of the locked row only, not a row the other transaction inserted).
                sqlx::query("SELECT 1 FROM uploads WHERE id = $1 FOR UPDATE")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                let needed: Option<bool> = sqlx::query_scalar(PART_NEEDED_SQL)
                    .bind(id)
                    .bind(now)
                    .fetch_optional(&mut *tx)
                    .await?;
                if needed == Some(false) {
                    remove_file(&path).await;
                }
                Ok(((), true))
            })
        })
        .await
    }
}

/// Whether an upload's part is still needed: receiving and not expired, or complete with its
/// asset not yet processed.
const PART_NEEDED_SQL: &str = "SELECT coalesce((u.state = 0 AND u.expires_at > $2) \
       OR (u.state = 1 AND m.state IN (0, 1)), false) \
     FROM uploads u LEFT JOIN media_assets m ON m.id = u.result_media \
     WHERE u.id = $1";

impl JobHandler for UploadGc {
    fn kind(&self) -> &'static str {
        UPLOAD_GC_KIND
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

    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move { self.collect().await.map_err(|e| retryable("upload.gc", e)) })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

/// `blob.gc`, hourly (DESIGN 4.6, 4.11): collects count 0 rows at 0 for an hour and without a
/// live hold, deletes expired holds, and enqueues the week's sweep once; a job with the payload
/// `{"sweep":true}` runs the sweep instead.
pub(crate) struct BlobGc {
    media: Media,
}

impl BlobGc {
    pub(crate) fn new(media: Media) -> BlobGc {
        BlobGc { media }
    }

    async fn collect(&self) -> Result<(), sqlx::Error> {
        let pruned = blobs::prune_holds(&self.media).await?;
        let removed = blobs::collect(&self.media).await?;
        if pruned + removed > 0 {
            tracing::info!(pruned, removed, "blob.gc");
        }
        // One sweep per UTC week, whichever hourly run comes first; the dedup key holds it once.
        let mut conn = self.media.inner.pool.acquire().await?;
        let week: String = sqlx::query_scalar(
            "SELECT to_char(date_trunc('week', now() AT TIME ZONE 'UTC'), 'YYYY-MM-DD')",
        )
        .fetch_one(&mut *conn)
        .await?;
        self.media
            .inner
            .jobs
            .enqueue(
                &mut conn,
                NewJob {
                    kind: BLOB_GC_KIND,
                    dedup_key: format!("{BLOB_GC_KIND}:sweep:{week}"),
                    payload: serde_json::json!({ "sweep": true }),
                    delay: Duration::ZERO,
                    owner_id: None,
                    max_attempts: MEDIA_MAX_ATTEMPTS,
                },
            )
            .await?;
        Ok(())
    }
}

impl JobHandler for BlobGc {
    fn kind(&self) -> &'static str {
        BLOB_GC_KIND
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(1800)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    fn run<'a>(&'a self, job: &'a ClaimedJob) -> BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let sweep = job.payload.get("sweep") == Some(&serde_json::Value::Bool(true));
            let done = if sweep {
                blobs::sweep(&self.media).await.map(|removed| {
                    tracing::info!(removed, "blob sweep");
                })
            } else {
                self.collect().await
            };
            done.map_err(|e| retryable("blob.gc", e))
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::dead_failure;

    #[test]
    fn dead_failure_codes() {
        assert_eq!(
            dead_failure("timeout: the worker did not answer"),
            "timeout"
        );
        assert_eq!(dead_failure("killed: signal 9"), "timeout");
        assert_eq!(dead_failure("internal: reply refused"), "internal");
        assert_eq!(dead_failure("handler panicked"), "internal");
        assert_eq!(dead_failure("lease expired at max attempts"), "internal");
    }
}
