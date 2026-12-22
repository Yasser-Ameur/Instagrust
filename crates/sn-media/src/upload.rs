//! The upload and media routes (DESIGN 4.4.3, 4.9.1): `POST /uploads`, the resumable
//! `PUT`, `HEAD` and `DELETE /uploads/{upload_id}`, `POST /uploads/{upload_id}/complete`,
//! `GET /media/{media_id}` and `GET /me/storage`.
//!
//! No route holds a database connection while it streams a body or hashes a file: the `PUT`
//! reads the row, writes the body with no connection held, then records the new size with a
//! compare and set; `complete` hashes the staging file before its transaction opens. The only
//! file work inside a transaction is the `put_file` the lock order of DESIGN 4.6 places there.
//! A `PUT` and a `complete` of one upload hold its mark (`Media::try_busy`), so one request at a
//! time writes or hashes it.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, MediaView, RateAction, RateKey, RateLimiter};
use sn_jobs::NewJob;
use sn_store::{BlobName, Ext};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use crate::jobs::{IMAGE_KIND, MEDIA_MAX_ATTEMPTS, VIDEO_KIND};
use crate::media::{AssetRow, OWNED_ASSET_SQL};
use crate::{Media, UploadPurpose, blobs};

const UPLOAD_OFFSET: HeaderName = HeaderName::from_static("upload-offset");
/// An open upload expires when it has received no bytes for `media.upload_idle_expiry_minutes`,
/// or this long after its creation, whichever comes first; then `upload.gc` abandons it
/// (DESIGN 4.3.4, 4.9.1).
const UPLOAD_LIFETIME_HOURS: i32 = 24;
/// `media.upload_idle_expiry_minutes` as the integer `make_interval` takes.
fn idle_minutes(cfg: &sn_core::MediaConfig) -> i32 {
    i32::try_from(cfg.upload_idle_expiry_minutes).unwrap_or(i32::MAX)
}
/// The read size when hashing a staging file.
const HASH_CHUNK: usize = 64 * 1024;
/// How long a client that hit low disk is asked to wait (DESIGN 4.15).
const DISK_RETRY_AFTER_S: u32 = 60;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Media: FromRef<S>,
    sn_core::RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/uploads", post(create))
        .route(
            "/uploads/{upload_id}",
            put(append).head(head).delete(discard),
        )
        .route("/uploads/{upload_id}/complete", post(complete))
        .route("/media/{media_id}", get(media_view))
        .route("/me/storage", get(storage))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    purpose: UploadPurpose,
    byte_size: i64,
    content_type: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

#[derive(serde::Serialize)]
struct Created {
    upload_id: Id,
    max_bytes: i64,
}

#[derive(serde::Serialize)]
struct StorageView {
    total_bytes: i64,
    total_limit: u64,
    day_bytes: i64,
    day_limit: u64,
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "upload not found")
}

/// An id from the path; anything that is not one is the same 404 as an unknown id.
fn path_id(raw: &str, missing: fn() -> ApiError) -> Result<Id, ApiError> {
    raw.parse::<Id>().map_err(|_| missing())
}

/// The size cap of a purpose (DESIGN 4.4.3): images, video, attachments, archives and backups.
fn cap(media: &Media, purpose: UploadPurpose) -> u64 {
    let cfg = &media.inner.cfg;
    match purpose {
        UploadPurpose::PostImage | UploadPurpose::Avatar | UploadPurpose::InstantImage => {
            cfg.max_image_bytes
        }
        UploadPurpose::PostVideo | UploadPurpose::ReelVideo | UploadPurpose::StoryVideo => {
            cfg.max_video_bytes
        }
        UploadPurpose::ChatAttachment => cfg.max_attachment_bytes,
        UploadPurpose::HistoryArchive | UploadPurpose::Backup => cfg.max_archive_bytes,
    }
}

/// The content types a purpose accepts (DESIGN 4.4.3), compared without parameters.
fn accepts(purpose: UploadPurpose, content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let allowed: &[&str] = match purpose {
        UploadPurpose::PostImage | UploadPurpose::Avatar => {
            &["image/jpeg", "image/png", "image/webp"]
        }
        // What the camera of the app makes, and nothing else.
        UploadPurpose::InstantImage => &["image/jpeg"],
        UploadPurpose::PostVideo | UploadPurpose::ReelVideo | UploadPurpose::StoryVideo => {
            &["video/mp4", "video/quicktime", "video/webm"]
        }
        UploadPurpose::ChatAttachment | UploadPurpose::HistoryArchive | UploadPurpose::Backup => {
            &["application/octet-stream"]
        }
    };
    allowed.contains(&essence.as_str())
}

fn id_error(e: sn_core::IdError) -> ApiError {
    ApiError::from(e)
}

fn quota_exceeded(media: &Media, quota: &'static str) -> ApiError {
    media
        .inner
        .metrics
        .counter("sn_quota_exceeded_total", &[("quota", quota)])
        .inc();
    ApiError::new(
        ErrorCode::QuotaExceeded,
        format!("the {quota} storage quota is used up"),
    )
    .with_extra(serde_json::json!({ "quota": quota }))
}

fn open_cap_reached() -> ApiError {
    ApiError::new(
        ErrorCode::RateLimited,
        "too many uploads are waiting to be processed, try again shortly",
    )
    .with_extra(serde_json::json!({ "limit": "open_media" }))
}

fn open_uploads_reached() -> ApiError {
    ApiError::new(
        ErrorCode::RateLimited,
        "too many uploads are open, finish one first",
    )
    .with_extra(serde_json::json!({ "limit": "open_uploads" }))
}

/// 503 with `Retry-After`: the storage filesystem is low or full (DESIGN 4.15).
fn disk_full() -> ApiError {
    let mut e = ApiError::new(
        ErrorCode::Unavailable,
        "the server is low on storage, try again later",
    );
    e.retry_after_s = Some(DISK_RETRY_AFTER_S);
    e
}

/// `Media::video_available` on a blocking thread, since its first call runs ffmpeg and ffprobe.
async fn video_available(media: &Media) -> bool {
    let probe = media.clone();
    tokio::task::spawn_blocking(move || probe.video_available())
        .await
        .unwrap_or(false)
}

/// 503 for a video upload, created or completed, while this server processes no video.
fn video_unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "video uploads are not available")
}

/// 409 while another request finishes the same upload.
fn completing() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "this upload is being completed, ask again shortly",
    )
}

/// Runs `work` in a transaction that ends with an explicit commit (Ok) or rollback (Err) on
/// every path, so no lock outlives the request.
async fn transaction<T>(
    media: &Media,
    work: impl for<'c> FnOnce(&'c mut PgConnection) -> sn_core::BoxFut<'c, Result<T, ApiError>>,
) -> Result<T, ApiError> {
    let db = |e| sn_db::map_err("an upload transaction", e);
    let mut conn = media.inner.pool.acquire().await.map_err(db)?;
    let mut tx = conn.begin().await.map_err(db)?;
    match work(&mut tx).await {
        Ok(value) => {
            tx.commit().await.map_err(db)?;
            Ok(value)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// The open uploads of a user (receiving and not expired) and their declared bytes, through
/// `uploads_owner_receiving`; the cap bounds how many there are.
pub(crate) const OPEN_UPLOADS_SQL: &str = "SELECT count(*), coalesce(sum(declared_size), 0)::bigint \
     FROM uploads WHERE owner_id = $1 AND state = 0 AND expires_at > $2";
/// The open assets of a user, counted through `media_owner_open` up to the cap only.
pub(crate) const OPEN_COUNT_SQL: &str = "SELECT count(*) FROM (SELECT 1 FROM media_assets \
     WHERE owner_id = $1 AND state IN (0, 1) LIMIT @LIMIT@) open";
/// The storage view; the day's bytes read as 0 on a new UTC day of the media clock (`$2`).
pub(crate) const STORAGE_SQL: &str = "SELECT total_bytes, \
     CASE WHEN day = ($2 AT TIME ZONE 'UTC')::date THEN day_bytes ELSE 0 END \
     FROM user_storage WHERE user_id = $1";

/// The open asset cap of DESIGN 4.9.1.
async fn open_assets_at_cap(
    conn: &mut PgConnection,
    owner: Id,
    max_open: u32,
) -> Result<bool, ApiError> {
    let sql = blobs::with_limit(OPEN_COUNT_SQL, i64::from(max_open));
    let open: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(owner.as_i64())
        .fetch_one(conn)
        .await
        .map_err(|e| sn_db::map_err("counting open media", e))?;
    Ok(open >= i64::from(max_open))
}

/// `POST /uploads`: purpose, size, content type, availability, rate, free space, then in one
/// transaction under the user's storage row lock (so parallel uploads are counted one after
/// another) the open upload cap, the open asset cap, both quotas and the upload row. The daily
/// quota counts the bytes declared today; the total quota counts the stored bytes plus the
/// declared bytes of the user's open uploads, each byte once. The empty staging file is created
/// before the transaction and removed again if it does not commit.
async fn create(
    State(media): State<Media>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<CreateBody>,
) -> Result<Response, ApiError> {
    let purpose = body.purpose;
    if body.byte_size <= 0 {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "byte_size must be positive",
        ));
    }
    let size = body.byte_size;
    if size.unsigned_abs() > cap(&media, purpose) {
        return Err(ApiError::new(
            ErrorCode::PayloadTooLarge,
            "the file is larger than this kind of upload allows",
        ));
    }
    if !accepts(purpose, &body.content_type) {
        return Err(ApiError::new(
            ErrorCode::UnsupportedMediaType,
            "this content type is not accepted for this upload",
        ));
    }
    if purpose.is_video() && !video_available(&media).await {
        return Err(video_unavailable());
    }
    if let Err(e) = limiter.check(RateAction::Upload, &RateKey::User(user.user_id)) {
        media
            .inner
            .metrics
            .counter("sn_rate_limited_total", &[("action", "upload")])
            .inc();
        return Err(e.with_extra(serde_json::json!({ "limit": "rate" })));
    }
    check_free_space(&media).await?;

    let id = media.inner.ids.next_id().map_err(id_error)?;
    let staging = media.inner.store.staging_path(&format!("{id}.part"));
    let created = staging.clone();
    blocking(move || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&created)
            .map(drop)
    })
    .await
    .map_err(|e| ApiError::internal("creating a staging file", &e))?;

    let cfg = media.inner.cfg.clone();
    let owner = user.user_id;
    let session = user.session_id;
    let content_type = body.content_type.clone();
    let checker = media.clone();
    let now = media.now();
    let done = transaction(&media, move |tx| {
        Box::pin(async move {
            let db = |e| sn_db::map_err("creating an upload", e);
            sqlx::query(
                "INSERT INTO user_storage (user_id, day) VALUES ($1, ($2 AT TIME ZONE 'UTC')::date) \
                 ON CONFLICT (user_id) DO NOTHING",
            )
            .bind(owner.as_i64())
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            let (total, day): (i64, i64) = sqlx::query_as(
                "SELECT total_bytes, CASE WHEN day = ($2 AT TIME ZONE 'UTC')::date THEN day_bytes ELSE 0 END \
                 FROM user_storage WHERE user_id = $1 FOR UPDATE",
            )
            .bind(owner.as_i64())
            .bind(now)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            let (open, open_bytes): (i64, i64) = sqlx::query_as(OPEN_UPLOADS_SQL)
                .bind(owner.as_i64())
                .bind(now)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
            if open >= i64::from(cfg.max_open_uploads_per_user) {
                return Err(open_uploads_reached());
            }
            if purpose.is_media()
                && open_assets_at_cap(tx, owner, cfg.max_open_media_per_user).await?
            {
                return Err(open_cap_reached());
            }
            let day_after = day.saturating_add(size);
            if day_after.unsigned_abs() > cfg.quota_daily_bytes {
                return Err(quota_exceeded(&checker, "daily"));
            }
            // An open upload's declared bytes are on their way into storage: they count until
            // it completes (then the stored bytes count) or expires (DESIGN 4.4.3 Quotas).
            let total_after = total.saturating_add(open_bytes).saturating_add(size);
            if total_after.unsigned_abs() > cfg.quota_total_bytes {
                return Err(quota_exceeded(&checker, "total"));
            }
            sqlx::query(
                "UPDATE user_storage SET day = ($3 AT TIME ZONE 'UTC')::date, day_bytes = $2 \
                 WHERE user_id = $1",
            )
            .bind(owner.as_i64())
            .bind(day_after)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query(
                "INSERT INTO uploads (id, owner_id, purpose, declared_size, content_type, \
                   created_at, expires_at, session_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, least($6 + make_interval(hours => $7), \
                   $6 + make_interval(mins => $8)), $9)",
            )
            .bind(id.as_i64())
            .bind(owner.as_i64())
            .bind(purpose.as_i16())
            .bind(size)
            .bind(&content_type)
            .bind(now)
            .bind(UPLOAD_LIFETIME_HOURS)
            .bind(idle_minutes(&cfg))
            .bind(session.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        })
    })
    .await;
    if let Err(e) = done {
        let _ = blocking(move || std::fs::remove_file(&staging)).await;
        return Err(e);
    }
    Ok((
        StatusCode::CREATED,
        Json(Created {
            upload_id: id,
            max_bytes: size,
        }),
    )
        .into_response())
}

/// 503 when the storage filesystem has less than `media.min_free_disk_percent` free, or when the
/// reading fails. Where no reading exists (development targets) the check is skipped.
async fn check_free_space(media: &Media) -> Result<(), ApiError> {
    let probe = media.inner.disk;
    let root = media.inner.store.blobs_root();
    let space = blocking(move || probe.read(&root)).await;
    match space {
        Ok(Some(space)) => {
            media
                .inner
                .metrics
                .gauge("sn_disk_free_bytes", &[("path", "storage")])
                .set(i64::try_from(space.free).unwrap_or(i64::MAX));
            if space.below(media.inner.cfg.min_free_disk_percent) {
                tracing::warn!(
                    free = space.free,
                    total = space.total,
                    "uploads refused: low disk"
                );
                return Err(disk_full());
            }
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(e) => {
            tracing::warn!(error = %e, "reading the free space failed; uploads refused");
            Err(disk_full())
        }
    }
}

/// The owner's upload row; another user's upload is None like an unknown one.
#[derive(sqlx::FromRow)]
struct UploadRow {
    owner_id: i64,
    purpose: i16,
    declared_size: i64,
    received_size: i64,
    state: i16,
    receiving: bool,
    result_media: Option<i64>,
    result_blob: Option<Vec<u8>>,
    result_ext: Option<i16>,
    content_hash: Option<Vec<u8>>,
}

pub(crate) const UPLOAD_SQL: &str = "SELECT owner_id, purpose, declared_size, received_size, state, \
     (state = 0 AND expires_at > $2) AS receiving, result_media, result_blob, result_ext, \
     content_hash FROM uploads WHERE id = $1";

/// `users.state` of an active user. A complete or a discard by anyone else (suspended, pending
/// deletion, purged) finds nothing, read under the user's row lock.
const USER_ACTIVE: i16 = 0;

async fn upload_row(media: &Media, id: Id, owner: Id) -> Result<Option<UploadRow>, ApiError> {
    let row: Option<UploadRow> = sqlx::query_as(UPLOAD_SQL)
        .bind(id.as_i64())
        .bind(media.now())
        .fetch_optional(&media.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading an upload", e))?;
    Ok(row.filter(|r| r.owner_id == owner.as_i64()))
}

fn offset_mismatch(received: i64) -> ApiError {
    ApiError::new(
        ErrorCode::OffsetMismatch,
        format!("upload offset is {received}"),
    )
    .with_extra(serde_json::json!({ "offset": received }))
}

fn with_offset(status: StatusCode, offset: i64) -> Response {
    let mut response = status.into_response();
    response
        .headers_mut()
        .insert(UPLOAD_OFFSET, HeaderValue::from(offset));
    response
}

/// `PUT /uploads/{upload_id}`: appends the body at `Upload-Offset`, which must equal the size
/// received so far. The body is streamed chunk by chunk into the staging file, each chunk written
/// before the next is read, and the declared size is a hard cap counted while reading: a body
/// that would pass it is refused with 413 and none of its bytes are kept. A body that breaks off,
/// or sends nothing for `media.upload_idle_timeout_ms`, keeps what arrived and frees the upload,
/// so the client resumes from `HEAD`. A write that fails while the storage filesystem is low or
/// full answers 503 with `Retry-After` (DESIGN 4.15).
async fn append(
    State(media): State<Media>,
    user: CurrentUser,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let id = path_id(&raw, not_found)?;
    let offset = headers
        .get(&UPLOAD_OFFSET)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .ok_or_else(|| {
            ApiError::new(ErrorCode::BadRequest, "Upload-Offset must be a byte offset")
        })?;
    let row = upload_row(&media, id, user.user_id)
        .await?
        .filter(|r| r.receiving)
        .ok_or_else(not_found)?;
    let Some(_busy) = media.try_busy(id) else {
        // Another write to this upload is running; the client asks again where to resume.
        return Err(offset_mismatch(row.received_size));
    };
    // Read again under the mark, so a write that finished meanwhile is seen.
    let row = upload_row(&media, id, user.user_id)
        .await?
        .filter(|r| r.receiving)
        .ok_or_else(not_found)?;
    if offset != row.received_size {
        return Err(offset_mismatch(row.received_size));
    }
    let room = row.declared_size - row.received_size;
    let declared_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared_length.is_some_and(|n| n > room.unsigned_abs()) {
        return Err(too_large());
    }
    let path = media.inner.store.staging_path(&format!("{id}.part"));
    let idle = Duration::from_millis(media.inner.cfg.upload_idle_timeout_ms);
    let written = match write_body(&path, offset, room, idle, body).await {
        Ok(written) => written,
        Err(WriteError::TooLarge) => return Err(too_large()),
        Err(WriteError::Io(e)) => return Err(write_failed(&media, &e).await),
    };
    let received = offset + written.bytes;
    if written.bytes > 0 {
        // The new bytes move the idle deadline, never past 24 hours after creation.
        let done = sqlx::query(
            "UPDATE uploads SET received_size = $2, expires_at = least( \
               created_at + make_interval(hours => $5), $4 + make_interval(mins => $6)) \
             WHERE id = $1 AND state = 0 AND received_size = $3",
        )
        .bind(id.as_i64())
        .bind(received)
        .bind(offset)
        .bind(media.now())
        .bind(UPLOAD_LIFETIME_HOURS)
        .bind(idle_minutes(&media.inner.cfg))
        .execute(&media.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("recording an upload's size", e))?;
        if done.rows_affected() != 1 {
            return Err(not_found());
        }
    }
    if written.broken {
        return Err(
            ApiError::new(ErrorCode::BadRequest, "the request body could not be read")
                .with_extra(serde_json::json!({ "offset": received })),
        );
    }
    Ok(with_offset(StatusCode::NO_CONTENT, received))
}

fn too_large() -> ApiError {
    ApiError::new(
        ErrorCode::PayloadTooLarge,
        "the body runs past the upload's declared size",
    )
}

struct Written {
    bytes: i64,
    broken: bool,
}

enum WriteError {
    TooLarge,
    Io(std::io::Error),
}

/// A failed staging write: 503 with `Retry-After` when the filesystem says it is full or the
/// free space reading is below `media.min_free_disk_percent`, else 500.
async fn write_failed(media: &Media, e: &std::io::Error) -> ApiError {
    let full = matches!(
        e.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    );
    let probe = media.inner.disk;
    let root = media.inner.store.blobs_root();
    let percent = media.inner.cfg.min_free_disk_percent;
    let low = blocking(move || probe.read(&root))
        .await
        .is_ok_and(|space| space.is_some_and(|s| s.below(percent)));
    if full || low {
        tracing::warn!(error = %e, "an upload write failed on a full disk");
        return disk_full();
    }
    ApiError::internal("writing an upload", e)
}

/// Writes the body at `offset`, refusing (413, the file cut back to `offset`) a body longer
/// than `room`. A body that sends nothing for `idle` ends like a broken one. Bytes are flushed
/// to disk before the size is recorded, so a crash leaves a file at least as long as its row
/// says; a longer tail is cut by the next write.
async fn write_body(
    path: &std::path::Path,
    offset: i64,
    room: i64,
    idle: Duration,
    body: Body,
) -> Result<Written, WriteError> {
    let io = WriteError::Io;
    let start = offset.unsigned_abs();
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .await
        .map_err(io)?;
    file.set_len(start).await.map_err(io)?;
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(io)?;
    let mut stream = body.into_data_stream();
    let mut written: i64 = 0;
    let mut broken = false;
    let mut overflow = false;
    loop {
        let Ok(next) = tokio::time::timeout(idle, stream.next()).await else {
            broken = true;
            break;
        };
        let Some(chunk) = next else {
            break;
        };
        let Ok(chunk) = chunk else {
            broken = true;
            break;
        };
        let len = i64::try_from(chunk.len()).unwrap_or(i64::MAX);
        if written.saturating_add(len) > room {
            overflow = true;
            break;
        }
        file.write_all(&chunk).await.map_err(io)?;
        written += len;
    }
    if overflow {
        file.set_len(start).await.map_err(io)?;
        file.sync_data().await.map_err(io)?;
        return Err(WriteError::TooLarge);
    }
    file.flush().await.map_err(io)?;
    file.sync_data().await.map_err(io)?;
    Ok(Written {
        bytes: written,
        broken,
    })
}

/// `HEAD /uploads/{upload_id}`: 204 with the size received so far, for a receiving or completed
/// upload of the caller. Every answer is bodiless.
async fn head(State(media): State<Media>, user: CurrentUser, Path(raw): Path<String>) -> Response {
    let Ok(id) = raw.parse::<Id>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match upload_row(&media, id, user.user_id).await {
        Ok(Some(row)) if row.receiving || row.state == 1 => {
            with_offset(StatusCode::NO_CONTENT, row.received_size)
        }
        Ok(_) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => StatusCode::from_u16(e.code.status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            .into_response(),
    }
}

/// `DELETE /uploads/{upload_id}`: the owner discards an upload they will not finish
/// (DECISIONS Revision 66), so a cancelled attachment frees its part and its bytes at once and
/// not at the `upload.gc` after its 24 hours. Two kinds are discardable. An open one is
/// abandoned as `upload.gc` abandons it, its declared bytes going back to the counter of the day
/// it was made on. A completed ciphertext no message registered gives back its stored bytes and
/// its blob reference, as `upload.gc` does after a day. Under the upload's row lock the state
/// moves to 2 in the same transaction as the refund, so of any number of discards one refunds
/// and the rest answer 404. Another user's upload, an unknown or expired one, a media upload and
/// a registered ciphertext are the same 404; one a `PUT` or a completion holds answers 409.
async fn discard(
    State(media): State<Media>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = path_id(&raw, not_found)?;
    let Some(_busy) = media.try_busy(id) else {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "another request is working on this upload, ask again shortly",
        ));
    };
    let (owner, now) = (user.user_id, media.now());
    let was_open = transaction(&media, move |tx| {
        Box::pin(async move {
            let db = |e| sn_db::map_err("discarding an upload", e);
            // The lock order of `complete`: the user's row, the upload, the counter, the blob.
            let alive: Option<i16> =
                sqlx::query_scalar("SELECT state FROM users WHERE id = $1 FOR NO KEY UPDATE")
                    .bind(owner.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            if alive.is_none_or(|state| state != USER_ACTIVE) {
                return Err(not_found());
            }
            let row: Option<DiscardRow> = sqlx::query_as(
                "SELECT state, expires_at > $3, declared_size, result_blob, result_ext, \
                        registered_at IS NOT NULL, (created_at AT TIME ZONE 'UTC')::date \
                 FROM uploads WHERE id = $1 AND owner_id = $2 FOR UPDATE",
            )
            .bind(id.as_i64())
            .bind(owner.as_i64())
            .bind(now)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            let (state, live, size, blob, ext, registered, day) = row.ok_or_else(not_found)?;
            let open = state == 0 && live;
            let stored = state == 1 && blob.is_some() && !registered;
            if !open && !stored {
                return Err(not_found());
            }
            sqlx::query("UPDATE uploads SET state = 2 WHERE id = $1")
                .bind(id.as_i64())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            if open {
                sqlx::query(
                    "UPDATE user_storage SET day_bytes = greatest(day_bytes - $2, 0) \
                     WHERE user_id = $1 AND day = $3",
                )
                .bind(owner.as_i64())
                .bind(size)
                .bind(day)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            } else {
                sqlx::query(
                    "UPDATE user_storage SET total_bytes = greatest(total_bytes - $2, 0) \
                     WHERE user_id = $1",
                )
                .bind(owner.as_i64())
                .bind(size)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                if let (Some(key), Some(ext)) = (blob, ext)
                    && let Some(name) = crate::media::blob_name(&key, ext)
                {
                    blobs::lower(tx, name, 1).await.map_err(db)?;
                }
            }
            Ok(open)
        })
    })
    .await?;
    if was_open {
        let part = media.inner.store.staging_path(&format!("{id}.part"));
        let _ = blocking(move || remove_if_present(&part)).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `state`, not expired, declared size, result blob and its extension, registered, creation day.
type DiscardRow = (
    i16,
    bool,
    i64,
    Option<Vec<u8>>,
    Option<i16>,
    bool,
    time::Date,
);

/// What a completed upload answers, also to a repeated `complete`.
enum Completed {
    Media(Id),
    Blob(BlobName, i64),
}

/// `POST /uploads/{upload_id}/complete`: the size must equal the declared size; under the
/// upload's mark the staging file is hashed before any transaction; then media purposes create
/// the asset and its job, and ciphertext purposes raise the blob row, put a copy of the file made
/// while hashing and count the storage, each in one transaction. The staging part stays until
/// that transaction commits, so a completion whose commit fails or whose process dies can be
/// retried. The answer is read inside that transaction, so a completion that committed answers
/// what it made even if the asset is released at once. A repeated completion answers the result
/// as it is now: a ciphertext blob byte for byte, a media asset's current view (404 once it was
/// released). One that comes while another runs answers 409.
async fn complete(
    State(media): State<Media>,
    user: CurrentUser,
    Path(raw): Path<String>,
    Json(_): Json<EmptyBody>,
) -> Result<Response, ApiError> {
    let id = path_id(&raw, not_found)?;
    let row = upload_row(&media, id, user.user_id)
        .await?
        .ok_or_else(not_found)?;
    if let Some(done) = finished(&row) {
        return answer(&media, done).await;
    }
    if !row.receiving {
        return Err(not_found());
    }
    let Some(_busy) = media.try_busy(id) else {
        return Err(completing());
    };
    // Read again under the mark: a completion that committed meanwhile is answered.
    let row = upload_row(&media, id, user.user_id)
        .await?
        .ok_or_else(not_found)?;
    if let Some(done) = finished(&row) {
        return answer(&media, done).await;
    }
    if !row.receiving {
        return Err(not_found());
    }
    if row.received_size != row.declared_size {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "received {} of {} declared bytes",
                row.received_size, row.declared_size
            ),
        ));
    }
    let purpose = UploadPurpose::from_i16(row.purpose)
        .ok_or_else(|| ApiError::internal("completing an upload", &"unknown purpose"))?;
    // A video upload made while video was on would queue a job no handler runs now.
    if purpose.is_video() && !video_available(&media).await {
        return Err(video_unavailable());
    }
    let part = media.inner.store.staging_path(&format!("{id}.part"));
    // The deadline is judged when the completion began: the hash may run past it, and the mark
    // keeps `upload.gc` away meanwhile.
    let began = media.now();
    // A media upload's hash is kept on its row: every byte is in, so a repeated complete (one
    // refused as blocked content, say) reads it back instead of hashing the file again.
    let digest = match row
        .content_hash
        .clone()
        .filter(|_| !purpose.is_ciphertext())
    {
        Some(hash) => Hashed::Content(hash),
        None => {
            let digest = hash_file(&media, part.clone(), purpose, row.declared_size)
                .await
                .map_err(|e| ApiError::internal("hashing an upload", &e))?;
            if let Hashed::Content(hash) = &digest {
                sqlx::query("UPDATE uploads SET content_hash = $2 WHERE id = $1 AND state = 0")
                    .bind(id.as_i64())
                    .bind(hash)
                    .execute(&media.inner.pool)
                    .await
                    .map_err(|e| sn_db::map_err("keeping an upload's hash", e))?;
            }
            digest
        }
    };
    let copy = match &digest {
        Hashed::Blob(_, copy) => Some(copy.clone()),
        Hashed::Content(_) => None,
    };
    let owner = user.user_id;
    let declared = row.declared_size;
    let worker = media.clone();
    let reply = transaction(&media, move |tx| {
        Box::pin(async move {
            let db = |e| sn_db::map_err("completing an upload", e);
            // The user's row first, the main lock order, as `Media::purge_user` takes it: a
            // complete commits before a purge sees the user's uploads, or finds the user gone.
            // NO KEY UPDATE, so the key share lock a new upload row's foreign key takes on the
            // same row does not wait on it; the account's own updates still do.
            let user_state: Option<i16> =
                sqlx::query_scalar("SELECT state FROM users WHERE id = $1 FOR NO KEY UPDATE")
                    .bind(owner.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            if user_state.is_none_or(|state| state != USER_ACTIVE) {
                return Err(not_found());
            }
            let locked: Option<UploadRow> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!("{UPLOAD_SQL} FOR UPDATE")))
                    .bind(id.as_i64())
                    .bind(began)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            let locked = locked.ok_or_else(not_found)?;
            let done = match finished(&locked) {
                Some(done) => done,
                None => {
                    if !locked.receiving || locked.received_size != declared {
                        return Err(not_found());
                    }
                    sqlx::query("SELECT 1 FROM user_storage WHERE user_id = $1 FOR UPDATE")
                        .bind(owner.as_i64())
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(db)?;
                    match digest {
                        Hashed::Content(hash) => {
                            complete_media(&worker, tx, id, owner, purpose, &hash).await?
                        }
                        Hashed::Blob(name, copy) => {
                            complete_blob(&worker, tx, id, owner, name, declared, &copy).await?
                        }
                    }
                }
            };
            // The answer is read before the commit: a release right after it cannot turn a
            // completion that succeeded into a 404.
            reply(&worker, tx, done).await
        })
    })
    .await;
    // A put consumed the copy; a transaction that stopped before it leaves it.
    if let Some(copy) = copy {
        let _ = blocking(move || remove_if_present(&copy)).await;
    }
    let reply = reply?;
    // The part of a committed ciphertext upload is no longer needed; one left behind by a crash
    // here is collected by upload.gc.
    if matches!(reply, Reply::Blob(..)) {
        let _ = blocking(move || remove_if_present(&part)).await;
    }
    #[cfg(feature = "test-seams")]
    media.inner.seams.after_commit(id).await;
    Ok(respond(reply))
}

fn remove_if_present(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn finished(row: &UploadRow) -> Option<Completed> {
    if row.state != 1 {
        return None;
    }
    if let Some(media) = row.result_media {
        return Some(Completed::Media(Id::from_i64(media)));
    }
    let name = crate::media::blob_name(row.result_blob.as_deref()?, row.result_ext?)?;
    Some(Completed::Blob(name, row.declared_size))
}

async fn complete_media(
    media: &Media,
    tx: &mut PgConnection,
    upload: Id,
    owner: Id,
    purpose: UploadPurpose,
    hash: &[u8],
) -> Result<Completed, ApiError> {
    let db = |e| sn_db::map_err("creating a media asset", e);
    let blocked: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM blocked_hashes WHERE content_hash = $1")
            .bind(hash)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
    if blocked.is_some() {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "content not allowed",
        ));
    }
    if open_assets_at_cap(tx, owner, media.inner.cfg.max_open_media_per_user).await? {
        return Err(open_cap_reached());
    }
    let media_id = media.inner.ids.next_id().map_err(id_error)?;
    sqlx::query(
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, staging_file) \
         VALUES ($1, $2, $3, 0, $4, $5)",
    )
    .bind(media_id.as_i64())
    .bind(owner.as_i64())
    .bind(purpose.as_i16())
    .bind(hash)
    .bind(format!("staging/{upload}.part"))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE uploads SET state = 1, result_media = $2 WHERE id = $1")
        .bind(upload.as_i64())
        .bind(media_id.as_i64())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    media
        .inner
        .jobs
        .enqueue(
            tx,
            NewJob {
                kind: if purpose.is_video() {
                    VIDEO_KIND
                } else {
                    IMAGE_KIND
                },
                dedup_key: format!("media:{media_id}"),
                payload: serde_json::json!({ "media_id": media_id.to_string() }),
                delay: Duration::ZERO,
                owner_id: Some(owner),
                max_attempts: MEDIA_MAX_ATTEMPTS,
            },
        )
        .await
        .map_err(db)?;
    Ok(Completed::Media(media_id))
}

/// The ciphertext completion, in the lock order of DESIGN 4.6: raise the row, put the copy made
/// while hashing (the staging part itself stays until the commit), count the storage, record the
/// blob; the commit follows.
async fn complete_blob(
    media: &Media,
    tx: &mut PgConnection,
    upload: Id,
    owner: Id,
    name: BlobName,
    size: i64,
    path: &std::path::Path,
) -> Result<Completed, ApiError> {
    let db = |e| sn_db::map_err("storing a ciphertext upload", e);
    blobs::raise(tx, &[(name, size, 1)]).await.map_err(db)?;
    media
        .inner
        .store
        .put_file(name, path)
        .await
        .map_err(|e| ApiError::internal("storing a ciphertext upload", &e))?;
    sqlx::query(
        "INSERT INTO user_storage (user_id, total_bytes) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET total_bytes = user_storage.total_bytes + EXCLUDED.total_bytes",
    )
    .bind(owner.as_i64())
    .bind(size)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE uploads SET state = 1, result_blob = $2, result_ext = $3 WHERE id = $1")
        .bind(upload.as_i64())
        .bind(name.key.0.to_vec())
        .bind(name.ext.as_i16())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    Ok(Completed::Blob(name, size))
}

/// What a completion answers: the asset's view or the blob.
enum Reply {
    Media(MediaView),
    Blob(BlobName, i64),
}

/// The reply of a completion, read on its own transaction before the commit.
async fn reply(media: &Media, tx: &mut PgConnection, done: Completed) -> Result<Reply, ApiError> {
    Ok(match done {
        Completed::Media(id) => Reply::Media(
            media
                .views_in(tx, &[id])
                .await?
                .pop()
                .ok_or_else(not_found)?,
        ),
        Completed::Blob(name, size) => Reply::Blob(name, size),
    })
}

/// The answer of a repeated completion, which asks about the result as it is now: the asset's
/// current view (404 once it was released), or the blob byte for byte.
async fn answer(media: &Media, done: Completed) -> Result<Response, ApiError> {
    let reply = match done {
        Completed::Media(id) => {
            Reply::Media(media.views(&[id]).await?.pop().ok_or_else(not_found)?)
        }
        Completed::Blob(name, size) => Reply::Blob(name, size),
    };
    Ok(respond(reply))
}

fn respond(reply: Reply) -> Response {
    match reply {
        Reply::Media(view) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "media": view })),
        )
            .into_response(),
        Reply::Blob(name, size) => (
            StatusCode::CREATED,
            Json(serde_json::json!({ "blob": name.to_api(), "byte_size": size })),
        )
            .into_response(),
    }
}

/// The hash a completion needs: SHA-256 of the original for media; for ciphertext the blob key
/// and a copy of the part written while hashing, which `put_file` consumes.
enum Hashed {
    Content(Vec<u8>),
    Blob(BlobName, PathBuf),
}

/// Hashes the staging file on a blocking thread, holding no connection; a file of another size
/// than declared is an error. For ciphertext the bytes are also copied into a new staging file
/// of the server's own and flushed, so the part survives the put (on unix `put_file` refuses a
/// source with a second hard link, so a copy, not a link).
async fn hash_file(
    media: &Media,
    path: PathBuf,
    purpose: UploadPurpose,
    declared: i64,
) -> std::io::Result<Hashed> {
    let keys = media.inner.keys.clone();
    let store = media.inner.store.clone();
    let began = std::time::Instant::now();
    let hashed = blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut copy = if purpose.is_ciphertext() {
            let name = store.staging_path(&format!("{}.tmp", crate::jobs::random_hex()?));
            let out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&name)?;
            Some((out, name))
        } else {
            None
        };
        let result = (|| {
            let mut buf = vec![0u8; HASH_CHUNK];
            let mut total: i64 = 0;
            let mut content = Sha256::new();
            let mut blob = keys.hasher();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let chunk = buf.get(..n).unwrap_or_default();
                if let Some((out, _)) = copy.as_mut() {
                    blob.update(chunk);
                    out.write_all(chunk)?;
                } else {
                    content.update(chunk);
                }
                total = total.saturating_add(i64::try_from(n).unwrap_or(i64::MAX));
                if total > declared {
                    break;
                }
            }
            if total != declared {
                return Err(std::io::Error::other(format!(
                    "the staging file holds {total} bytes, {declared} declared"
                )));
            }
            Ok(match copy.as_mut() {
                Some((out, name)) => {
                    out.sync_all()?;
                    Hashed::Blob(
                        BlobName {
                            key: blob.finish(),
                            ext: Ext::Bin,
                        },
                        name.clone(),
                    )
                }
                None => Hashed::Content(content.finalize().to_vec()),
            })
        })();
        if result.is_err()
            && let Some((out, name)) = copy
        {
            drop(out);
            let _ = remove_if_present(&name);
        }
        result
    })
    .await;
    media
        .inner
        .metrics
        .histogram("sn_upload_hash_duration_us", &[])
        .observe_us(u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX));
    hashed
}

/// `GET /media/{media_id}`: the caller's own asset. Another user's asset, a deleted one and an
/// unknown id answer the same 404 (DESIGN 4.4.1); others see media only through posts.
async fn media_view(
    State(media): State<Media>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "media not found");
    let id = path_id(&raw, missing)?;
    let asset: Option<AssetRow> = sqlx::query_as(OWNED_ASSET_SQL)
        .bind(id.as_i64())
        .bind(user.user_id.as_i64())
        .fetch_optional(&media.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading media", e))?;
    let asset = asset.ok_or_else(missing)?;
    let files = media
        .files_of(&[asset.id])
        .await
        .map_err(|e| sn_db::map_err("reading media files", e))?;
    Ok(Json(media.view(&asset, &files)).into_response())
}

/// `GET /me/storage`: stored bytes, the bytes declared today (0 on a new UTC day) and the limits.
async fn storage(State(media): State<Media>, user: CurrentUser) -> Result<Response, ApiError> {
    let row: Option<(i64, i64)> = sqlx::query_as(STORAGE_SQL)
        .bind(user.user_id.as_i64())
        .bind(media.now())
        .fetch_optional(&media.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading storage", e))?;
    let (total_bytes, day_bytes) = row.unwrap_or((0, 0));
    let cfg = &media.inner.cfg;
    Ok(Json(StorageView {
        total_bytes,
        total_limit: cfg.quota_total_bytes,
        day_bytes,
        day_limit: cfg.quota_daily_bytes,
    })
    .into_response())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::extract::{FromRef, Request};
    use axum::http::StatusCode;
    use http_body_util::BodyExt;
    use sn_accounts::{CurrentUser, SessionContext, UserState};
    use sn_core::{Id, IdGen, Metrics, RateLimiter, Role};
    use tower::ServiceExt;

    use crate::disk::{Probe, Space};
    use crate::{Media, UploadPurpose};

    #[derive(Clone)]
    struct State {
        media: Media,
        limiter: RateLimiter,
    }

    impl FromRef<State> for Media {
        fn from_ref(s: &State) -> Media {
            s.media.clone()
        }
    }

    impl FromRef<State> for RateLimiter {
        fn from_ref(s: &State) -> RateLimiter {
            s.limiter.clone()
        }
    }

    /// The routes on `db` and `store`, with free space read from `probe`.
    fn app_with(
        db: &sn_db::testing::TestDb,
        store: Arc<sn_store::FsStore>,
        probe: Probe,
    ) -> axum::Router {
        let ids = Arc::new(IdGen::new(1000).unwrap());
        let metrics = Metrics::new();
        let cfg = sn_core::Config::for_tests();
        let jobs = sn_jobs::JobQueue::new(db.app.clone(), ids.clone(), metrics.clone());
        let mut media = Media::new(
            db.app.clone(),
            store,
            Arc::new(sn_store::KeyDeriver::new([1; 32])),
            jobs,
            ids,
            &cfg.media,
            "https://media.test/m/",
            metrics,
        );
        Arc::get_mut(&mut media.inner).unwrap().disk = probe;
        super::router::<State>().with_state(State {
            media,
            limiter: RateLimiter::new(&cfg.limits),
        })
    }

    async fn user_row(db: &sn_db::testing::TestDb, label: &str) -> Id {
        sqlx::query(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
             feed_mode_default, reels_mode_default, terms_version) \
             VALUES (42, $1, false, true, DATE '2000-01-01', 3, 3, 1)",
        )
        .bind(label)
        .execute(&db.app)
        .await
        .unwrap();
        Id::from_i64(42)
    }

    /// `req` as `user`, through `app`: the status, the headers and the body.
    async fn send(
        app: axum::Router,
        user: Id,
        mut req: Request,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        req.extensions_mut().insert(SessionContext {
            user: Some(CurrentUser {
                user_id: user,
                dense_id: 1,
                session_id: user,
                session_created_at: time::OffsetDateTime::now_utc(),
                role: Role::User,
                is_minor: false,
                state: UserState::Active,
            }),
        });
        let response = app.oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        (status, headers, body)
    }

    fn create_request() -> Request {
        Request::post("/uploads")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"purpose":"chat_attachment","byte_size":10,"content_type":"application/octet-stream"}"#,
            ))
            .unwrap()
    }

    /// Free space below `media.min_free_disk_percent` answers 503 before anything is written; at
    /// the threshold the upload is created.
    #[tokio::test]
    async fn disk_low_503() {
        let Some(db) = sn_db::testing::test_db("disk_low_503").await else {
            return;
        };
        let root = crate::scratch::TempDir::new("disk-low");
        let store = Arc::new(sn_store::FsStore::open(&root).unwrap());
        let user = user_row(&db, "disk").await;
        for (free, expected) in [
            (4, StatusCode::SERVICE_UNAVAILABLE),
            (5, StatusCode::CREATED),
        ] {
            let app = app_with(&db, store.clone(), Probe::Fixed(Space { free, total: 100 }));
            let (status, _, body) = send(app, user, create_request()).await;
            assert_eq!(status, expected, "{free} percent free: {body}");
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(body["error"]["code"], "unavailable");
                let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM uploads")
                    .fetch_one(&db.app)
                    .await
                    .unwrap();
                assert_eq!(rows, 0, "nothing written");
            }
        }
    }

    /// A video upload made while video was on, completed while it is off, answers 503
    /// `unavailable` and queues nothing: no handler would run `media.process_video`.
    #[tokio::test]
    async fn video_completion_while_video_is_off_503() {
        let Some(db) = sn_db::testing::test_db("video_completion_while_video_is_off_503").await
        else {
            return;
        };
        let root = crate::scratch::TempDir::new("video-off-complete");
        let store = Arc::new(sn_store::FsStore::open(&root).unwrap());
        let user = user_row(&db, "video").await;
        let roomy = || {
            Probe::Fixed(Space {
                free: 50,
                total: 100,
            })
        };
        let (status, _, body) = send(
            app_with(&db, store.clone(), roomy()),
            user,
            create_request(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["upload_id"].as_str().unwrap().to_owned();
        let req = Request::put(format!("/uploads/{id}"))
            .header("upload-offset", "0")
            .header("content-type", "application/offset+octet-stream")
            .body(Body::from(vec![1u8; 10]))
            .unwrap();
        let (status, _, body) = send(app_with(&db, store.clone(), roomy()), user, req).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        // The row as a server with video on would have made it.
        sqlx::query("UPDATE uploads SET purpose = $2, content_type = 'video/mp4' WHERE id = $1")
            .bind(id.parse::<i64>().unwrap())
            .bind(UploadPurpose::PostVideo.as_i16())
            .execute(&db.app)
            .await
            .unwrap();

        let req = Request::post(format!("/uploads/{id}/complete"))
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let (status, _, body) = send(app_with(&db, store, roomy()), user, req).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["error"]["code"], "unavailable");
        for table in ["jobs", "media_assets"] {
            let rows: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(&db.app)
                    .await
                    .unwrap();
            assert_eq!(rows, 0, "{table}: nothing queued or made");
        }
    }

    /// A write that fails while the storage filesystem is below `media.min_free_disk_percent`
    /// answers 503 with `Retry-After` (DESIGN 4.15, disk full: uploads 503); the same failure
    /// with room on the disk stays a 500.
    #[tokio::test]
    async fn disk_full_during_put_503() {
        let Some(db) = sn_db::testing::test_db("disk_full_during_put_503").await else {
            return;
        };
        let root = crate::scratch::TempDir::new("disk-full-put");
        let store = Arc::new(sn_store::FsStore::open(&root).unwrap());
        let user = user_row(&db, "full").await;
        let roomy = || {
            Probe::Fixed(Space {
                free: 50,
                total: 100,
            })
        };
        let (status, _, body) = send(
            app_with(&db, store.clone(), roomy()),
            user,
            create_request(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["upload_id"].as_str().unwrap().to_owned();
        // The write fails: the staging file is a directory now.
        let part = sn_store::BlobStore::staging_path(store.as_ref(), &format!("{id}.part"));
        std::fs::remove_file(&part).unwrap();
        std::fs::create_dir(&part).unwrap();
        for (probe, expected) in [
            (roomy(), StatusCode::INTERNAL_SERVER_ERROR),
            (
                Probe::Fixed(Space {
                    free: 4,
                    total: 100,
                }),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ] {
            let req = Request::put(format!("/uploads/{id}"))
                .header("upload-offset", "0")
                .header("content-type", "application/offset+octet-stream")
                .body(Body::from(vec![1u8; 10]))
                .unwrap();
            let (status, headers, body) =
                send(app_with(&db, store.clone(), probe), user, req).await;
            assert_eq!(status, expected, "{body}");
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(body["error"]["code"], "unavailable");
                assert!(headers.contains_key("retry-after"), "{headers:?}");
            }
        }
    }
}
