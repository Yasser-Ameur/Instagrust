//! The media service (DESIGN 4.2.6): assets and their views, attaching and releasing them,
//! ciphertext claims, evidence holds and the job handlers.
//!
//! Lock order, for every transaction of this crate that takes more than one kind of row:
//! `uploads`, then `media_assets`, then `user_storage`, then `blobs` in ascending `(key, ext)`
//! order (DESIGN 4.6). Two paths lock `user_storage` and then write a row of an earlier kind, and
//! both write a row their own transaction creates: `POST /uploads` inserts its `uploads` row and
//! a media completion inserts its `media_assets` row after the storage lock. No other transaction
//! can hold or wait for a row that is not committed yet, so neither can take part in a wait cycle.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sn_core::{
    ApiError, ErrorCode, Id, IdGen, ImageRef, MediaConfig, MediaView, Metrics, SizedUrl,
};
use sn_jobs::{JobHandler, JobQueue};
use sn_store::{BlobKey, BlobName, BlobStore, Ext, KeyDeriver};
use sqlx::PgConnection;

use crate::{MediaState, MediaSummary, UploadPurpose, blobs, disk, jobs};

#[derive(Clone)]
pub struct Media {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) pool: sqlx::PgPool,
    pub(crate) store: Arc<dyn BlobStore>,
    pub(crate) keys: Arc<KeyDeriver>,
    pub(crate) jobs: JobQueue,
    pub(crate) ids: Arc<IdGen>,
    pub(crate) cfg: MediaConfig,
    pub(crate) prefix: String,
    pub(crate) metrics: Metrics,
    /// Uploads a `PUT` is writing or a `complete` is finishing right now, so two writes never
    /// interleave in one file and one upload is hashed once at a time. The mark lives in this
    /// process only: one `snd serve` process serves a blob store (DESIGN 4.13).
    pub(crate) busy: Mutex<HashSet<i64>>,
    pub(crate) disk: disk::Probe,
    pub(crate) video: OnceLock<bool>,
    #[cfg(feature = "test-seams")]
    pub(crate) seams: crate::seams::Seams,
}

/// Where one rendition of an Instant's photo is kept: the blob and its size.
#[derive(Clone, Debug)]
pub struct ImageSource {
    pub key: Vec<u8>,
    pub ext: i16,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// One `media_assets` row as views need it.
#[derive(sqlx::FromRow)]
pub(crate) struct AssetRow {
    pub(crate) id: i64,
    pub(crate) purpose: i16,
    pub(crate) state: i16,
    pub(crate) failure: Option<String>,
    pub(crate) width: Option<i32>,
    pub(crate) height: Option<i32>,
    pub(crate) duration_ms: Option<i32>,
    pub(crate) thumbhash: Option<Vec<u8>>,
}

/// One `media_files` row as views need it.
#[derive(sqlx::FromRow)]
pub(crate) struct FileRow {
    pub(crate) media_id: i64,
    pub(crate) name: String,
    pub(crate) blob_key: Vec<u8>,
    pub(crate) blob_ext: i16,
    pub(crate) width: Option<i32>,
    pub(crate) height: Option<i32>,
}

/// One file of a ready asset of the user, for the export.
#[derive(sqlx::FromRow)]
struct ExportRow {
    media_id: i64,
    name: String,
    blob_key: Vec<u8>,
    blob_ext: i16,
    width: Option<i32>,
}

/// The view of one asset owned by `owner`, which never shows a deleted one.
pub(crate) const OWNED_ASSET_SQL: &str = "SELECT id, owner_id, purpose, state, failure, width, height, duration_ms, thumbhash \
     FROM media_assets WHERE id = $1 AND owner_id = $2 AND state <> 4";
const ASSETS_SQL: &str = "SELECT id, owner_id, purpose, state, failure, width, height, duration_ms, thumbhash \
     FROM media_assets WHERE id = ANY($1) AND state <> 4";
/// The next batch of a user's assets the purge releases, through `media_owner`.
pub(crate) const PURGE_ASSETS_SQL: &str =
    "SELECT id FROM media_assets WHERE owner_id = $1 AND state <> 4 ORDER BY id LIMIT 100";
/// The next batch of a user's ciphertext uploads the purge releases.
pub(crate) const PURGE_UPLOADS_SQL: &str = "SELECT id FROM uploads WHERE owner_id = $1 AND state = 1 \
     AND result_blob IS NOT NULL AND released_at IS NULL ORDER BY id LIMIT 100";
/// A ciphertext claim, found from the blob through `uploads_unregistered_blob`.
pub(crate) const CLAIM_SQL: &str = "UPDATE uploads SET registered_at = now() WHERE id = ( \
       SELECT id FROM uploads WHERE state = 1 AND result_blob IS NOT NULL \
         AND registered_at IS NULL AND result_blob = $1 AND result_ext = $2 \
         AND owner_id = $3 AND purpose = $4 \
       ORDER BY created_at LIMIT 1 FOR UPDATE) \
     RETURNING declared_size";
/// Marks the owner's oldest unreleased registration of a blob released, through
/// `uploads_registered_blob`. A second release waiting on the same row finds it released and
/// matches nothing.
pub(crate) const RELEASE_SQL: &str = "UPDATE uploads SET released_at = now() WHERE id = ( \
       SELECT id FROM uploads WHERE owner_id = $1 AND result_blob = $2 AND result_ext = $3 \
         AND registered_at IS NOT NULL AND released_at IS NULL \
       ORDER BY registered_at, id LIMIT 1 FOR UPDATE) \
     RETURNING declared_size";
/// Registers and releases in one step the oldest upload of the owner that holds a blob, was made
/// by `$5` (or by no recorded session) and is not registered yet: the upload of a request that
/// was refused. The upload of the calling session goes first, one of no session after it.
pub(crate) const REFUSE_SQL: &str = "UPDATE uploads SET registered_at = now(), released_at = now() WHERE id = ( \
       SELECT id FROM uploads WHERE state = 1 AND result_blob IS NOT NULL \
         AND registered_at IS NULL AND result_blob = $1 AND result_ext = $2 \
         AND owner_id = $3 AND purpose = $4 AND (session_id IS NULL OR session_id = $5) \
       ORDER BY session_id IS NULL, created_at LIMIT 1 FOR UPDATE) \
     RETURNING declared_size";
/// The files a view shows: image renditions, a video's poster and master playlist, never the
/// segments and rung playlists, which only the master names.
pub(crate) const FILES_SQL: &str = "SELECT media_id, name, blob_key, blob_ext, width, height FROM media_files \
     WHERE media_id = ANY($1) AND (name LIKE 'img\\_%' OR name IN ('poster', 'hls/master.m3u8'))";

impl Media {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature of DESIGN 4.2.6, which every caller copies"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        store: Arc<dyn BlobStore>,
        keys: Arc<KeyDeriver>,
        jobs: JobQueue,
        ids: Arc<IdGen>,
        cfg: &MediaConfig,
        public_media_prefix: &str,
        metrics: Metrics,
    ) -> Media {
        Media {
            inner: Arc::new(Inner {
                pool,
                store,
                keys,
                jobs,
                ids,
                cfg: cfg.clone(),
                prefix: public_media_prefix.to_owned(),
                metrics,
                busy: Mutex::default(),
                disk: disk::Probe::System,
                video: OnceLock::new(),
                #[cfg(feature = "test-seams")]
                seams: crate::seams::Seams::default(),
            }),
        }
    }

    /// The time the upload paths and `upload.gc` read: the system clock, or with the
    /// `test-seams` feature the time a test set.
    pub(crate) fn now(&self) -> sn_core::Timestamp {
        #[cfg(feature = "test-seams")]
        if let Some(at) = self.inner.seams.now() {
            return at;
        }
        time::OffsetDateTime::now_utc()
    }

    /// Locks the rows FOR UPDATE, checks owner and purpose, sets attached_at. Err NotFound or ValidationFailed.
    ///
    /// An unknown id, another user's asset and a deleted one are all `NotFound`, so existence
    /// does not leak; an empty list, a repeated id or an asset already attached is
    /// `ValidationFailed`. The caller checks each summary's purpose against what it attaches to.
    /// Rows are locked in id order. The summaries come back in the order asked.
    pub async fn attach(
        &self,
        conn: &mut PgConnection,
        owner: Id,
        ids: &[Id],
    ) -> Result<Vec<MediaSummary>, ApiError> {
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let distinct: HashSet<i64> = raw.iter().copied().collect();
        if raw.is_empty() || distinct.len() != raw.len() {
            return Err(ApiError::new(
                ErrorCode::ValidationFailed,
                "media ids must be distinct and not empty",
            ));
        }
        type Row = (
            i64,
            i64,
            i16,
            i16,
            Option<i32>,
            Option<i32>,
            Option<i32>,
            bool,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, owner_id, purpose, state, duration_ms, width, height, attached_at IS NOT NULL \
             FROM media_assets WHERE id = ANY($1) ORDER BY id FOR UPDATE",
        )
        .bind(&raw)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| sn_db::map_err("locking media to attach", e))?;
        let mut summaries = Vec::with_capacity(raw.len());
        for id in &raw {
            let row = rows
                .iter()
                .find(|r| r.0 == *id)
                .filter(|r| r.1 == owner.as_i64() && r.3 != 4);
            let Some(&(id, owner_id, purpose, state, duration_ms, width, height, attached)) = row
            else {
                return Err(ApiError::new(ErrorCode::NotFound, "media not found"));
            };
            if attached {
                return Err(ApiError::new(
                    ErrorCode::ValidationFailed,
                    "media is attached already",
                ));
            }
            let (Some(purpose), Some(state)) = (
                UploadPurpose::from_i16(purpose),
                MediaState::from_i16(state),
            ) else {
                return Err(ApiError::internal(
                    "attaching media",
                    &format!("asset {id} has purpose {purpose} and state {state}"),
                ));
            };
            summaries.push(MediaSummary {
                media_id: Id::from_i64(id),
                owner_id: Id::from_i64(owner_id),
                purpose,
                state,
                duration_ms,
                width,
                height,
            });
        }
        sqlx::query(
            "UPDATE media_assets SET attached_at = now(), updated_at = now() WHERE id = ANY($1)",
        )
        .bind(&raw)
        .execute(&mut *conn)
        .await
        .map_err(|e| sn_db::map_err("attaching media", e))?;
        Ok(summaries)
    }

    /// The views of the assets that exist and are not deleted, in the order asked.
    pub async fn views(&self, ids: &[Id]) -> Result<Vec<MediaView>, ApiError> {
        let mut conn = self
            .inner
            .pool
            .acquire()
            .await
            .map_err(|e| sn_db::map_err("loading media", e))?;
        self.views_in(&mut conn, ids).await
    }

    /// `views` on the caller's connection, so a transaction sees the assets it wrote itself.
    pub(crate) async fn views_in(
        &self,
        conn: &mut PgConnection,
        ids: &[Id],
    ) -> Result<Vec<MediaView>, ApiError> {
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let assets: Vec<AssetRow> = sqlx::query_as(ASSETS_SQL)
            .bind(&raw)
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| sn_db::map_err("loading media", e))?;
        let files: Vec<FileRow> = sqlx::query_as(FILES_SQL)
            .bind(&raw)
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| sn_db::map_err("loading media files", e))?;
        let mut views = Vec::with_capacity(assets.len());
        for id in &raw {
            if let Some(asset) = assets.iter().find(|a| a.id == *id) {
                views.push(self.view(asset, &files));
            }
        }
        Ok(views)
    }

    /// Ready images only.
    pub async fn image_ref(&self, media_id: Id) -> Result<Option<ImageRef>, sqlx::Error> {
        let asset: Option<AssetRow> = sqlx::query_as(
            "SELECT id, owner_id, purpose, state, failure, width, height, duration_ms, thumbhash \
             FROM media_assets WHERE id = $1 AND state = 2",
        )
        .bind(media_id.as_i64())
        .fetch_optional(&self.inner.pool)
        .await?;
        let Some(asset) =
            asset.filter(|a| UploadPurpose::from_i16(a.purpose).is_some_and(|p| !p.is_video()))
        else {
            return Ok(None);
        };
        let files = self.files_of(&[asset.id]).await?;
        let view = self.view(&asset, &files);
        Ok(Some(ImageRef {
            thumbhash: view.thumbhash.unwrap_or_default(),
            width: view.width.unwrap_or(0),
            height: view.height.unwrap_or(0),
            renditions: view.renditions,
        }))
    }

    /// The bytes of the largest rendition of a ready photo of an Instant, with its size, for a route
    /// that streams the photo itself because it has no address. `None` for an unknown, deleted or
    /// unfinished asset, for any other purpose, and for one whose file the store no longer has.
    pub async fn read_image(&self, media_id: Id) -> Result<Option<(Vec<u8>, u32, u32)>, ApiError> {
        let asset: Option<AssetRow> = sqlx::query_as(
            "SELECT id, purpose, state, failure, width, height, duration_ms, thumbhash \
             FROM media_assets WHERE id = $1 AND state = 2",
        )
        .bind(media_id.as_i64())
        .fetch_optional(&self.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("reading an image", e))?;
        if asset
            .is_none_or(|a| UploadPurpose::from_i16(a.purpose) != Some(UploadPurpose::InstantImage))
        {
            return Ok(None);
        }
        let files = self
            .files_of(&[media_id.as_i64()])
            .await
            .map_err(|e| sn_db::map_err("reading an image's files", e))?;
        let Some(file) = files
            .iter()
            .filter(|f| f.name.starts_with("img_"))
            .max_by_key(|f| f.width.unwrap_or(0))
        else {
            return Ok(None);
        };
        let Some(name) = blob_name(&file.blob_key, file.blob_ext) else {
            return Ok(None);
        };
        match self
            .inner
            .store
            .read_range(name, 0..sn_store::MAX_READ_RANGE)
            .await
        {
            Ok(bytes) if bytes.is_empty() => Ok(None),
            Ok(bytes) => Ok(Some((bytes, dimension(file.width), dimension(file.height)))),
            Err(sn_store::StoreError::NotFound) => Ok(None),
            Err(e) => Err(ApiError::internal("reading an image's file", &e)),
        }
    }

    /// Where the largest rendition of an Instant's photo is kept, in any state of the asset, so a
    /// caller can keep the pointer when the asset is gone. `None` for another purpose or for an
    /// asset without a rendition.
    pub async fn image_source(
        &self,
        conn: &mut PgConnection,
        media_id: Id,
    ) -> Result<Option<ImageSource>, sqlx::Error> {
        let purpose: Option<i16> =
            sqlx::query_scalar("SELECT purpose FROM media_assets WHERE id = $1")
                .bind(media_id.as_i64())
                .fetch_optional(&mut *conn)
                .await?;
        if purpose.and_then(UploadPurpose::from_i16) != Some(UploadPurpose::InstantImage) {
            return Ok(None);
        }
        type FileRow = (Vec<u8>, i16, Option<i32>, Option<i32>, i64);
        let file: Option<FileRow> = sqlx::query_as(
            "SELECT blob_key, blob_ext, width, height, byte_size FROM media_files \
             WHERE media_id = $1 AND name LIKE 'img\\_%' ORDER BY width DESC NULLS LAST LIMIT 1",
        )
        .bind(media_id.as_i64())
        .fetch_optional(&mut *conn)
        .await?;
        Ok(file.map(|(key, ext, width, height, bytes)| ImageSource {
            key,
            ext,
            width: dimension(width),
            height: dimension(height),
            bytes: u64::try_from(bytes).unwrap_or(0),
        }))
    }

    /// The bytes of a private blob (`Ext::Private`) by its place, up to the longest read the store
    /// allows. `None` when the store has no such file; any other extension is never read here.
    pub async fn read_private(&self, key: &[u8], ext: i16) -> Result<Option<Vec<u8>>, ApiError> {
        let Some(name) = blob_name(key, ext).filter(|n| n.ext == sn_store::Ext::Private) else {
            return Ok(None);
        };
        match self
            .inner
            .store
            .read_range(name, 0..sn_store::MAX_READ_RANGE)
            .await
        {
            Ok(bytes) if bytes.is_empty() => Ok(None),
            Ok(bytes) => Ok(Some(bytes)),
            Err(sn_store::StoreError::NotFound) => Ok(None),
            Err(e) => Err(ApiError::internal("reading a private blob", &e)),
        }
    }

    /// Decrements blob refcounts of every file of the asset, marks it deleted, returns the user's storage. Idempotent.
    ///
    /// The file rows stay, so an evidence hold can still find the blobs of a removed asset.
    pub async fn release(&self, conn: &mut PgConnection, media_id: Id) -> Result<(), sqlx::Error> {
        release_where(conn, media_id, false).await.map(|_| ())
    }

    /// For chat and devices: the blob came from a completed upload of this owner with this purpose and is not yet registered.
    ///
    /// Marks that upload registered and answers its size. Anything else (another user's blob,
    /// another purpose, an upload claimed already or released by `upload.gc`) is `NotFound`.
    pub async fn claim_ciphertext(
        &self,
        conn: &mut PgConnection,
        owner: Id,
        name: BlobName,
        purpose: UploadPurpose,
    ) -> Result<u64, ApiError> {
        let size: Option<i64> = sqlx::query_scalar(CLAIM_SQL)
            .bind(name.key.0.to_vec())
            .bind(name.ext.as_i16())
            .bind(owner.as_i64())
            .bind(purpose.as_i16())
            .fetch_optional(&mut *conn)
            .await
            .map_err(|e| sn_db::map_err("claiming a ciphertext upload", e))?;
        size.and_then(|s| u64::try_from(s).ok())
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "blob not found"))
    }

    /// Gives back one registration of a ciphertext blob that `owner` claimed: marks the oldest
    /// such upload released, takes exactly its declared size off the owner's `total_bytes`
    /// (never below 0) and one reference off the blob, in the lock order uploads, user_storage,
    /// blobs, and answers the bytes freed. NotFound, with nothing changed, when the owner holds
    /// no unreleased registration of the blob; of parallel releases of one registration one
    /// wins. At 0 the blob's row carries `zero_since` for `blob.gc`.
    pub async fn release_blob(
        &self,
        conn: &mut PgConnection,
        owner: Id,
        name: BlobName,
    ) -> Result<u64, ApiError> {
        let db = |e| sn_db::map_err("releasing a blob", e);
        let size: Option<i64> = sqlx::query_scalar(RELEASE_SQL)
            .bind(owner.as_i64())
            .bind(name.key.0.to_vec())
            .bind(name.ext.as_i16())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
        let Some(size) = size else {
            return Err(ApiError::new(ErrorCode::NotFound, "blob not found"));
        };
        sqlx::query(
            "UPDATE user_storage SET total_bytes = greatest(total_bytes - $2, 0) WHERE user_id = $1",
        )
        .bind(owner.as_i64())
        .bind(size)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
        if !blobs::lower(conn, name, 1).await.map_err(db)? {
            tracing::warn!(blob = %name.to_api(), "releasing a blob that has no row");
        }
        Ok(size.unsigned_abs())
    }

    /// Gives an unregistered upload back at once, for a request that named it and was refused: the
    /// upload is marked registered and released together, its bytes leave the owner's total and
    /// its reference leaves the blob. Only an upload of `session` (or of no recorded session)
    /// qualifies, so when two sessions of one owner sent the same bytes, each takes back only its
    /// own. Answers whether one was found; nothing changes when none was.
    pub async fn refuse_ciphertext(
        &self,
        conn: &mut PgConnection,
        owner: Id,
        name: BlobName,
        purpose: UploadPurpose,
        session: Id,
    ) -> Result<bool, ApiError> {
        let db = |e| sn_db::map_err("giving an upload back", e);
        let size: Option<i64> = sqlx::query_scalar(REFUSE_SQL)
            .bind(name.key.0.to_vec())
            .bind(name.ext.as_i16())
            .bind(owner.as_i64())
            .bind(purpose.as_i16())
            .bind(session.as_i64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
        let Some(size) = size else {
            return Ok(false);
        };
        sqlx::query(
            "UPDATE user_storage SET total_bytes = greatest(total_bytes - $2, 0) WHERE user_id = $1",
        )
        .bind(owner.as_i64())
        .bind(size)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
        if !blobs::lower(conn, name, 1).await.map_err(db)? {
            tracing::warn!(blob = %name.to_api(), "giving back a blob that has no row");
        }
        Ok(true)
    }

    /// Adds the content hash of the asset's original upload to `blocked_hashes` (R45), so a
    /// completion of the same bytes is refused. The asset may be in any state, deleted included.
    /// The same content blocked again keeps the first action. `RowNotFound` when no such asset
    /// exists.
    pub async fn add_blocked_hash(
        &self,
        conn: &mut PgConnection,
        media_id: Id,
        action_id: Id,
    ) -> Result<(), sqlx::Error> {
        let found: Option<bool> = sqlx::query_scalar(
            "WITH asset AS (SELECT content_hash FROM media_assets WHERE id = $1), \
             added AS (INSERT INTO blocked_hashes (content_hash, action_id) \
               SELECT content_hash, $2 FROM asset ON CONFLICT (content_hash) DO NOTHING) \
             SELECT true FROM asset",
        )
        .bind(media_id.as_i64())
        .bind(action_id.as_i64())
        .fetch_optional(&mut *conn)
        .await?;
        found.map(|_| ()).ok_or(sqlx::Error::RowNotFound)
    }

    /// Step 5 of the purge order (DESIGN 6.2): releases every asset of the user (its blob
    /// references and storage), gives back every blob reference the user's ciphertext uploads
    /// still hold, registered or not, then deletes the user's assets, uploads and storage row, and
    /// removes the staging parts they leave. Each release is a transaction of its own in the
    /// crate's lock order, after the user's row (locked first, as every writer locks it), so
    /// a complete either committed before the purge reads the user's assets or answers 404; a second
    /// run finds nothing left and changes nothing. A queued job of a released asset finds it deleted
    /// and ends at once, without a retry.
    /// The caller holds no lock on the user's row in another transaction while it waits.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let pool = &self.inner.pool;
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(PURGE_ASSETS_SQL)
                .bind(user_id.as_i64())
                .fetch_all(pool)
                .await?;
            if ids.is_empty() {
                break;
            }
            for id in ids {
                let mut tx = pool.begin().await?;
                sn_db::purge::lock_purges(&mut tx).await?;
                lock_user(&mut tx, user_id).await?;
                release_where(&mut tx, Id::from_i64(id), false).await?;
                tx.commit().await?;
            }
        }
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(PURGE_UPLOADS_SQL)
                .bind(user_id.as_i64())
                .fetch_all(pool)
                .await?;
            if ids.is_empty() {
                break;
            }
            for id in ids {
                let mut tx = pool.begin().await?;
                sn_db::purge::lock_purges(&mut tx).await?;
                lock_user(&mut tx, user_id).await?;
                let row: Option<(Vec<u8>, i16)> = sqlx::query_as(
                    "UPDATE uploads SET released_at = now() WHERE id = $1 AND released_at IS NULL \
                     RETURNING result_blob, result_ext",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(name) = row.and_then(|(key, ext)| blob_name(&key, ext)) {
                    blobs::lower(&mut tx, name, 1).await?;
                }
                tx.commit().await?;
            }
        }
        let mut tx = pool.begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        lock_user(&mut tx, user_id).await?;
        let parts: Vec<i64> = sqlx::query_scalar(
            "WITH gone AS (DELETE FROM uploads WHERE id = ANY(ARRAY( \
               SELECT id FROM uploads WHERE owner_id = $1 ORDER BY id FOR UPDATE)) \
             RETURNING id) SELECT id FROM gone",
        )
        .bind(user_id.as_i64())
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM media_assets WHERE owner_id = $1 AND state = 4")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM user_storage WHERE user_id = $1")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let store = self.inner.store.clone();
        let removed = tokio::task::spawn_blocking(move || {
            for id in parts {
                match std::fs::remove_file(store.staging_path(&format!("{id}.part"))) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            Ok(())
        })
        .await;
        if let Ok(Err(e)) | Err(e) = removed.map_err(std::io::Error::other) {
            // upload.gc removes a part without a row after an hour.
            tracing::warn!(user = %user_id, error = %e, "removing a purged user's staging parts");
        }
        Ok(())
    }

    /// The files of the user's data export (R48, DESIGN 4.2.16), as (archive path, blob), for
    /// each ready asset the user owns, oldest first: an image's largest rendition as
    /// `media/<id>.jpg`; a video's poster as `media/<id>/poster.jpg`, then the init and the
    /// segments of its largest rung in playlist order as `media/<id>/init.mp4` and
    /// `media/<id>/seg_<n>.m4s`, which joined in that order are one playable MP4 file.
    pub async fn export_files(&self, user_id: Id) -> Result<Vec<(String, BlobName)>, sqlx::Error> {
        let rows: Vec<ExportRow> = sqlx::query_as(
            "SELECT f.media_id, f.name, f.blob_key, f.blob_ext, f.width FROM media_files f \
             JOIN media_assets m ON m.id = f.media_id \
             WHERE m.owner_id = $1 AND m.state = 2 ORDER BY f.media_id, f.name",
        )
        .bind(user_id.as_i64())
        .fetch_all(&self.inner.pool)
        .await?;
        let mut files = Vec::new();
        for asset in rows.chunk_by(|a, b| a.media_id == b.media_id) {
            let Some(id) = asset.first().map(|a| a.media_id) else {
                continue;
            };
            let name = |row: &ExportRow| blob_name(&row.blob_key, row.blob_ext);
            let image = asset
                .iter()
                .filter(|r| r.name.starts_with("img_"))
                .max_by_key(|r| r.width.unwrap_or(0));
            if let Some(name) = image.and_then(name) {
                files.push((format!("media/{id}.jpg"), name));
                continue;
            }
            if let Some(name) = asset.iter().find(|r| r.name == "poster").and_then(name) {
                files.push((format!("media/{id}/poster.jpg"), name));
            }
            // The rung playlists carry the rung's width; the largest rung's folder wins.
            let Some(top) = asset
                .iter()
                .filter(|r| r.name.starts_with("hls/") && r.name.ends_with("/index.m3u8"))
                .max_by_key(|r| r.width.unwrap_or(0))
                .and_then(|r| r.name.strip_suffix("index.m3u8"))
            else {
                continue;
            };
            let in_top = |r: &&ExportRow| {
                r.name
                    .strip_prefix(top)
                    .is_some_and(|leaf| !leaf.contains('/'))
            };
            for (suffix, archive) in [(".mp4", "init.mp4"), (".m4s", "")] {
                for row in asset
                    .iter()
                    .filter(in_top)
                    .filter(|r| r.name.ends_with(suffix))
                {
                    let leaf = row.name.rsplit('/').next().unwrap_or_default();
                    let path = if archive.is_empty() { leaf } else { archive };
                    if let Some(name) = name(row) {
                        files.push((format!("media/{id}/{path}"), name));
                    }
                }
            }
        }
        Ok(files)
    }

    /// Evidence preservation: blob.gc keeps every file of these assets until `until`. Locks the assets' `blobs` rows FOR SHARE
    /// before inserting the hold rows (DESIGN 4.6), so blob.gc waits and then sees the hold.
    ///
    /// A blob that `blob.gc` removed already has no row to lock: the call fails with
    /// `RowNotFound` and inserts nothing, rather than claim a file it cannot keep. Holding the same
    /// blob again for the same report keeps the later date.
    pub async fn hold(
        &self,
        conn: &mut PgConnection,
        media_ids: &[Id],
        report_id: Id,
        until: sn_core::Timestamp,
    ) -> Result<(), sqlx::Error> {
        self.hold_for(conn, media_ids, report_id, None, until).await
    }

    /// `hold`, naming the instant the hold is placed for: the hold covers that instant and no other
    /// that happens to share the bytes. Holding again keeps the instant already named.
    pub async fn hold_for(
        &self,
        conn: &mut PgConnection,
        media_ids: &[Id],
        report_id: Id,
        instant: Option<Id>,
        until: sn_core::Timestamp,
    ) -> Result<(), sqlx::Error> {
        let raw: Vec<i64> = media_ids.iter().map(|id| id.as_i64()).collect();
        let files: Vec<(Vec<u8>, i16)> = sqlx::query_as(
            "SELECT DISTINCT blob_key, blob_ext FROM media_files WHERE media_id = ANY($1) ORDER BY 1, 2",
        )
        .bind(&raw)
        .fetch_all(&mut *conn)
        .await?;
        if files.is_empty() {
            return Ok(());
        }
        let (keys, exts): (Vec<Vec<u8>>, Vec<i16>) = files.into_iter().unzip();
        let locked: Vec<(Vec<u8>, i16)> = sqlx::query_as(
            "SELECT key, ext FROM blobs WHERE (key, ext) IN (SELECT * FROM unnest($1::bytea[], $2::smallint[])) \
             ORDER BY key, ext FOR SHARE",
        )
        .bind(&keys)
        .bind(&exts)
        .fetch_all(&mut *conn)
        .await?;
        if locked.len() != keys.len() {
            tracing::warn!(
                report = %report_id,
                missing = keys.len() - locked.len(),
                "an evidence hold names blobs that were collected already"
            );
            return Err(sqlx::Error::RowNotFound);
        }
        sqlx::query(
            "INSERT INTO evidence_holds (blob_key, blob_ext, report_id, until, instant_id) \
             SELECT k, e, $3, $4, $5 FROM unnest($1::bytea[], $2::smallint[]) AS h(k, e) \
             ON CONFLICT (blob_key, blob_ext, report_id) DO UPDATE SET \
               until = greatest(evidence_holds.until, EXCLUDED.until), \
               instant_id = coalesce(evidence_holds.instant_id, EXCLUDED.instant_id)",
        )
        .bind(&keys)
        .bind(&exts)
        .bind(report_id.as_i64())
        .bind(until)
        .bind(instant.map(Id::as_i64))
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// media.video_enabled, ffmpeg and ffprobe found at start (`-version`), and the sandbox usable or allowed weak.
    ///
    /// Decided on the first call, which runs the two programs and the sandbox probe and so may
    /// block for a few seconds; the server calls it once at start.
    pub fn video_available(&self) -> bool {
        *self.inner.video.get_or_init(|| {
            let cfg = &self.inner.cfg;
            if !cfg.video_enabled {
                return false;
            }
            let runs = |program: &std::path::Path| {
                std::process::Command::new(program)
                    .arg("-version")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            };
            if !runs(&cfg.ffmpeg) || !runs(&cfg.ffprobe) {
                tracing::warn!("ffmpeg or ffprobe did not run; video uploads are refused");
                return false;
            }
            let level = crate::sandbox::level(cfg.allow_weak_sandbox);
            let weak = level != crate::sandbox::SandboxLevel::Full;
            self.inner
                .metrics
                .gauge("sn_media_sandbox_weak", &[])
                .set(i64::from(weak));
            !weak || cfg.allow_weak_sandbox
        })
    }

    pub fn handlers(&self) -> Vec<Arc<dyn JobHandler>> {
        vec![
            Arc::new(jobs::ImageJob::new(self.clone())),
            Arc::new(crate::video_job::VideoJob::new(self.clone())),
            Arc::new(jobs::UploadGc::new(self.clone())),
            Arc::new(jobs::BlobGc::new(self.clone())),
        ]
    }

    pub(crate) async fn files_of(&self, ids: &[i64]) -> Result<Vec<FileRow>, sqlx::Error> {
        sqlx::query_as(FILES_SQL)
            .bind(ids)
            .fetch_all(&self.inner.pool)
            .await
    }

    /// The JSON view of an asset from its row and the file rows of any assets.
    pub(crate) fn view(&self, asset: &AssetRow, files: &[FileRow]) -> MediaView {
        let purpose = UploadPurpose::from_i16(asset.purpose);
        let state = MediaState::from_i16(asset.state).unwrap_or(MediaState::Failed);
        // The photo of an Instant has no address anywhere: its view says it exists and is ready,
        // and carries no rendition, no placeholder and nothing else that shows it.
        let unlisted = purpose == Some(UploadPurpose::InstantImage);
        let mut renditions: Vec<SizedUrl> = files
            .iter()
            .filter(|f| !unlisted && f.media_id == asset.id && f.name.starts_with("img_"))
            .filter_map(|f| {
                let name = blob_name(&f.blob_key, f.blob_ext)?;
                Some(SizedUrl {
                    url: sn_store::media_url(&self.inner.prefix, name),
                    width: dimension(f.width),
                    height: dimension(f.height),
                })
            })
            .collect();
        renditions.sort_by_key(|r| std::cmp::Reverse(r.width));
        let file = |wanted: &str| {
            files
                .iter()
                .find(|f| f.media_id == asset.id && f.name == wanted)
        };
        let poster = file("poster").filter(|_| !unlisted).and_then(|f| {
            Some(SizedUrl {
                url: sn_store::media_url(&self.inner.prefix, blob_name(&f.blob_key, f.blob_ext)?),
                width: dimension(f.width),
                height: dimension(f.height),
            })
        });
        let hls = file("hls/master.m3u8")
            .and_then(|f| blob_name(&f.blob_key, f.blob_ext))
            .map(|name| sn_store::media_url(&self.inner.prefix, name));
        MediaView {
            id: Id::from_i64(asset.id),
            kind: if purpose.is_some_and(UploadPurpose::is_video) {
                "video".to_owned()
            } else {
                "image".to_owned()
            },
            state: state.as_str().to_owned(),
            failure: asset.failure.clone(),
            width: asset.width.map(|w| dimension(Some(w))),
            height: asset.height.map(|h| dimension(Some(h))),
            duration_ms: asset.duration_ms.and_then(|d| u32::try_from(d).ok()),
            thumbhash: asset
                .thumbhash
                .as_ref()
                .filter(|_| !unlisted)
                .map(|t| STANDARD.encode(t)),
            renditions,
            poster,
            hls,
        }
    }

    /// Marks `id` as being written by a `PUT` or completed; None when another request holds it.
    ///
    /// The set's lock is held only while the id is inserted and released before anything else
    /// happens. A `Busy` exists only for a mark this call made: its drop takes the same lock, so
    /// building one that is then thrown away (as `bool::then_some` would, evaluating its argument
    /// first) while the lock is held would block the thread for good.
    pub(crate) fn try_busy(&self, id: Id) -> Option<Busy<'_>> {
        let marked = {
            let mut set = self
                .inner
                .busy
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            set.insert(id.as_i64())
        };
        if marked {
            Some(Busy {
                set: &self.inner.busy,
                id: id.as_i64(),
            })
        } else {
            None
        }
    }
}

/// An upload marked busy until this is dropped.
pub(crate) struct Busy<'a> {
    set: &'a Mutex<HashSet<i64>>,
    id: i64,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// A width or height column as u32; a stored value is positive and small.
fn dimension(v: Option<i32>) -> u32 {
    v.and_then(|v| u32::try_from(v).ok()).unwrap_or(0)
}

pub(crate) fn blob_name(key: &[u8], ext: i16) -> Option<BlobName> {
    Some(BlobName {
        key: BlobKey(key.try_into().ok()?),
        ext: Ext::from_i16(ext)?,
    })
}

/// `Media::release`, and with `only_unattached` the release of `upload.gc`, which skips an asset
/// attached since it was chosen. True when this call released it.
///
/// Locks the asset, then the owner's storage row, then the blob rows in key order.
/// Locks the user's row (FOR NO KEY UPDATE, as a complete does), the first lock of the main lock
/// order. A user row already gone locks
/// nothing, and the purge goes on.
async fn lock_user(conn: &mut PgConnection, user_id: Id) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(user_id.as_i64())
        .fetch_optional(conn)
        .await
        .map(|_| ())
}

pub(crate) async fn release_where(
    conn: &mut PgConnection,
    media_id: Id,
    only_unattached: bool,
) -> Result<bool, sqlx::Error> {
    let row: Option<(i64, i16, i64, bool)> = sqlx::query_as(
        "SELECT owner_id, state, byte_size, attached_at IS NOT NULL FROM media_assets \
         WHERE id = $1 FOR UPDATE",
    )
    .bind(media_id.as_i64())
    .fetch_optional(&mut *conn)
    .await?;
    let Some((owner, state, byte_size, attached)) = row else {
        return Ok(false);
    };
    if state == 4 || (only_unattached && attached) {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE user_storage SET total_bytes = greatest(total_bytes - $2, 0) WHERE user_id = $1",
    )
    .bind(owner)
    .bind(byte_size)
    .execute(&mut *conn)
    .await?;
    let files: Vec<(Vec<u8>, i16, i64)> = sqlx::query_as(
        "SELECT blob_key, blob_ext, count(*) FROM media_files WHERE media_id = $1 \
         GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(media_id.as_i64())
    .fetch_all(&mut *conn)
    .await?;
    for (key, ext, n) in files {
        let Some(name) = blob_name(&key, ext) else {
            continue;
        };
        let n = i32::try_from(n).unwrap_or(i32::MAX);
        blobs::lower(conn, name, n).await?;
    }
    // A released photo of an Instant keeps nothing that identifies it: no placeholder and no hash
    // of the original. Its file rows stay for an evidence hold, as for every asset.
    sqlx::query(
        "UPDATE media_assets SET state = 4, byte_size = 0, updated_at = now(), \
         thumbhash = CASE WHEN purpose = 9 THEN NULL ELSE thumbhash END, \
         content_hash = CASE WHEN purpose = 9 THEN ''::bytea ELSE content_hash END WHERE id = $1",
    )
    .bind(media_id.as_i64())
    .execute(&mut *conn)
    .await?;
    Ok(true)
}
