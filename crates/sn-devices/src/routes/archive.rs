//! The history transfer and backup routes of DESIGN 4.4.3 and 4.10.9.
//!
//! The server holds sealed bytes it cannot open: a record names a ciphertext blob the caller
//! uploaded as `history_archive` or `backup` and registers it through `Media::claim_ciphertext`,
//! and gives it back through `Media::release_blob`. Every write takes the user's row first
//! (`Accounts::lock_live_session`), as every writer of the user's devices does, so a revocation,
//! a replace and a fetch of one user run one after the other.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, Timestamp};
use sn_media::UploadPurpose;
use sn_store::{BlobKey, BlobName, Ext};

use super::{RevokeBody, check_rate, conflict, decode, invalid, lock_for_device_write, path_id};
use crate::{Devices, b64, db, fixed, not_found, owned_active_on, rfc3339};

/// Days a history transfer waits for its target before `devices.gc` removes it.
const HISTORY_DAYS: i32 = 7;
/// The only archive layout the server knows how to name.
const FORMAT_VERSION: i32 = 1;
const SALT_BYTES: usize = 16;

/// One body for every blob that is not the caller's own completed upload of the right purpose.
fn missing_blob() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "blob not found")
}

/// `<64 hex>.bin` and nothing else: ciphertext blobs are held under that extension.
fn parse_blob(text: &str) -> Result<BlobName, ApiError> {
    BlobName::parse(text)
        .filter(|name| name.ext == Ext::Bin)
        .ok_or_else(missing_blob)
}

fn blob_of(key: &[u8]) -> Option<BlobName> {
    Some(BlobName {
        key: BlobKey(fixed::<32>(key)?),
        ext: Ext::Bin,
    })
}

fn is_not_found(e: &ApiError) -> bool {
    e.code == ErrorCode::NotFound
}

async fn claim(
    devices: &Devices,
    conn: &mut sqlx::PgConnection,
    owner: Id,
    name: BlobName,
    purpose: UploadPurpose,
) -> Result<i64, ApiError> {
    let size = devices
        .inner
        .media
        .claim_ciphertext(conn, owner, name, purpose)
        .await
        .map_err(|e| if is_not_found(&e) { missing_blob() } else { e })?;
    Ok(i64::try_from(size).unwrap_or(i64::MAX))
}

/// Gives back the registration of a stored blob. A registration `upload.gc` or a purge released
/// already is gone, which leaves nothing to give back.
pub(crate) async fn release(
    media: &sn_media::Media,
    conn: &mut sqlx::PgConnection,
    owner: Id,
    key: &[u8],
) -> Result<(), ApiError> {
    let Some(name) = blob_of(key) else {
        return Ok(());
    };
    match media.release_blob(conn, owner, name).await {
        Err(e) if !is_not_found(&e) => Err(e),
        Err(_) => {
            tracing::warn!(blob = %name.to_api(), "a stored archive had no registration to release");
            Ok(())
        }
        Ok(_) => Ok(()),
    }
}

fn url_of(devices: &Devices, name: BlobName) -> String {
    let prefix = devices
        .inner
        .media_prefix
        .get()
        .map_or(crate::DEFAULT_MEDIA_PREFIX, String::as_str);
    format!("{prefix}{}", name.rel_path())
}

// PUT /devices/{device_id}/history

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoryBody {
    source_device_id: Id,
    blob: String,
}

/// An active device of the caller sends the archive to another active device of the caller.
/// The target that is not the caller's, uncertified, revoked or expired is a 404 that reads
/// like an id that never existed; a source that is not the caller's active device, or that is not
/// the device this session is bound to, is a 403 with one body. A second PUT to the target
/// replaces the first and releases its blob.
pub(super) async fn put_history(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(body): Json<HistoryBody>,
) -> Result<StatusCode, ApiError> {
    let target = path_id(&target)?;
    let name = parse_blob(&body.blob)?;
    let accounts = devices.inner.accounts.clone();
    in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        owned_active_on(&mut tx, user.user_id, target).await?;
        let not_the_source = || {
            ApiError::new(
                ErrorCode::Forbidden,
                "the source is not an active device of this user",
            )
        };
        // A device does not send its history to itself.
        if body.source_device_id == target {
            return Err(not_the_source());
        }
        owned_active_on(&mut tx, user.user_id, body.source_device_id)
            .await
            .map_err(|e| {
                if is_not_found(&e) {
                    not_the_source()
                } else {
                    e
                }
            })?;
        // Only the session that registered the source device writes the record, so a session of
        // the same user that is bound to another device, or to none, cannot replace it or send
        // one. It answers as for a source that is not the user's, with the same body, and nothing
        // is claimed.
        if accounts.bound_device(&mut tx, &user).await? != Some(body.source_device_id) {
            return Err(not_the_source());
        }
        let old: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT blob_key FROM history_transfers WHERE target_device_id = $1 FOR UPDATE",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a history transfer"))?;
        if old.as_deref() == Some(name.key.0.as_slice()) {
            // The same upload again: a retry after an answer was lost.
            return Ok(());
        }
        let size = claim(
            &devices,
            &mut tx,
            user.user_id,
            name,
            UploadPurpose::HistoryArchive,
        )
        .await?;
        sqlx::query(
            "INSERT INTO history_transfers \
               (target_device_id, source_device_id, blob_key, byte_size, expires_at) \
             VALUES ($1, $2, $3, $4, now() + make_interval(days => $5)) \
             ON CONFLICT (target_device_id) DO UPDATE SET \
               source_device_id = EXCLUDED.source_device_id, blob_key = EXCLUDED.blob_key, \
               byte_size = EXCLUDED.byte_size, created_at = now(), expires_at = EXCLUDED.expires_at",
        )
        .bind(target.as_i64())
        .bind(body.source_device_id.as_i64())
        .bind(name.key.0.to_vec())
        .bind(size)
        .bind(HISTORY_DAYS)
        .execute(&mut *tx)
        .await
        .map_err(db("storing a history transfer"))?;
        if let Some(old) = old {
            release(&devices.inner.media, &mut tx, user.user_id, &old).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

// GET /devices/{device_id}/history

#[derive(Serialize)]
pub(super) struct HistoryView {
    blob_url: String,
    byte_size: i64,
    source_device_id: Id,
}

/// The target's own record, once, to the session bound to the target: the fetch deletes it and
/// gives its blob back in one transaction, so two fetches never both get it. The file stays on
/// the media host until `blob.gc` removes it an hour after its last reference went. Nothing, a
/// record past its 7 days, a device that is not the caller's active one and a session that is
/// not the one bound to the target answer alike, and the last leaves the record where it is.
pub(super) async fn get_history(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<Json<HistoryView>, ApiError> {
    let target = path_id(&target)?;
    let accounts = devices.inner.accounts.clone();
    let view = in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        owned_active_on(&mut tx, user.user_id, target).await?;
        // Only the session that registered the device reads its record. Any other session of the
        // user answers as for an unknown device and the record stays (Revision 65).
        if accounts.bound_device(&mut tx, &user).await? != Some(target) {
            return Err(not_found());
        }
        let row: Option<(i64, Vec<u8>, i64)> = sqlx::query_as(
            "DELETE FROM history_transfers WHERE target_device_id = $1 AND expires_at > now() \
             RETURNING source_device_id, blob_key, byte_size",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("taking a history transfer"))?;
        let Some((source, key, byte_size)) = row else {
            return Err(not_found());
        };
        let name = blob_of(&key).ok_or_else(not_found)?;
        release(&devices.inner.media, &mut tx, user.user_id, &key).await?;
        Ok(HistoryView {
            blob_url: url_of(&devices, name),
            byte_size,
            source_device_id: Id::from_i64(source),
        })
    })?;
    Ok(Json(view))
}

// PUT /me/backup

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackupBody {
    device_id: Id,
    blob: String,
    kdf_salt: String,
    format_version: i32,
    /// The version of the record this client last read: 0 for none.
    expected_version: i64,
}

#[derive(Serialize)]
pub(super) struct VersionView {
    version: i64,
}

/// A salt that carries the marker `sbk1` and an identity sequence below the account's, or no
/// marker once the account has changed its identity, was sealed under a key that is gone.
fn salt_is_current(salt: &[u8; SALT_BYTES], current: i64) -> bool {
    match salt.get(8..12) {
        Some(b"sbk1") => {
            let mut seq = [0u8; 4];
            seq.copy_from_slice(&salt[12..16]);
            i64::from(u32::from_be_bytes(seq)) >= current
        }
        _ => current <= 1,
    }
}

/// Only the device that holds the role replaces the backup: the first PUT names it, a PUT that
/// names another device answers 409 until a DELETE frees the role, and a revoked device that
/// holds it keeps the role (nothing is written) until then. Each replace releases the blob it
/// replaces.
pub(super) async fn put_backup(
    State(devices): State<Devices>,
    user: CurrentUser,
    Json(body): Json<BackupBody>,
) -> Result<Json<VersionView>, ApiError> {
    // The upload the body names is known once the blob parses. A body refused after that point
    // hands the upload back like any other refusal (only one of the calling session is released).
    let name = parse_blob(&body.blob)?;
    let checked: Result<[u8; SALT_BYTES], ApiError> = if body.format_version != FORMAT_VERSION {
        Err(invalid("format_version must be 1"))
    } else if body.expected_version < 0 {
        Err(invalid("expected_version must not be negative"))
    } else {
        decode("kdf_salt", &body.kdf_salt)
    };
    let accounts = devices.inner.accounts.clone();
    let version = in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        let salt = match checked {
            Ok(salt) => salt,
            Err(err) => return refused(&devices, &mut tx, &user, name, err).await,
        };
        owned_active_on(&mut tx, user.user_id, body.device_id).await?;
        // Only the session of the backup device writes: a stolen session of the user cannot put a
        // record of its own or an old one back (Revision 77).
        if accounts.bound_device(&mut tx, &user).await? != Some(body.device_id) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "the session is not the one of this device",
            ));
        }
        let held: Option<HeldBackup> = sqlx::query_as(
            "SELECT device_id, blob_key, kdf_salt, format_version, version FROM backups \
             WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user.user_id.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading the backup"))?;
        if let Some((device, key, held_salt, format, held_version)) = &held {
            if *device != body.device_id.as_i64() {
                return refused(
                    &devices,
                    &mut tx,
                    &user,
                    name,
                    conflict("another device holds the backup role"),
                )
                .await;
            }
            if key.as_slice() == name.key.0.as_slice()
                && held_salt.as_slice() == salt.as_slice()
                && *format == body.format_version
            {
                // The same upload again: a retry after an answer was lost.
                return Ok(Ok(VersionView {
                    version: *held_version,
                }));
            }
        }
        let held_version = held.as_ref().map_or(0, |h| h.4);
        if body.expected_version != held_version {
            let err = conflict("the backup changed since this client read it").with_extra(
                serde_json::json!({
                    "reason": "version",
                    "version": held_version,
                }),
            );
            return refused(&devices, &mut tx, &user, name, err).await;
        }
        let current: i64 = sqlx::query_scalar("SELECT seq FROM identities WHERE user_id = $1")
            .bind(user.user_id.as_i64())
            .fetch_one(&mut *tx)
            .await
            .map_err(db("reading the identity sequence"))?;
        if !salt_is_current(&salt, current) {
            let err = conflict("the backup was sealed under an earlier identity").with_extra(
                serde_json::json!({
                    "reason": "old_identity",
                    "identity_seq": current,
                }),
            );
            return refused(&devices, &mut tx, &user, name, err).await;
        }
        let size = claim(&devices, &mut tx, user.user_id, name, UploadPurpose::Backup).await?;
        sqlx::query(
            "INSERT INTO backups (user_id, device_id, blob_key, byte_size, kdf_salt, format_version, version) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (user_id) DO UPDATE SET device_id = EXCLUDED.device_id, \
               blob_key = EXCLUDED.blob_key, byte_size = EXCLUDED.byte_size, \
               kdf_salt = EXCLUDED.kdf_salt, format_version = EXCLUDED.format_version, \
               version = EXCLUDED.version, updated_at = now()",
        )
        .bind(user.user_id.as_i64())
        .bind(body.device_id.as_i64())
        .bind(name.key.0.to_vec())
        .bind(size)
        .bind(salt.as_slice())
        .bind(body.format_version)
        .bind(held_version + 1)
        .execute(&mut *tx)
        .await
        .map_err(db("storing the backup"))?;
        if let Some((_, old, _, _, _)) = held {
            release(&devices.inner.media, &mut tx, user.user_id, &old).await?;
        }
        Ok(Ok(VersionView {
            version: held_version + 1,
        }))
    })?;
    Ok(Json(version?))
}

/// A refused PUT hands its upload back at once: it is registered and released in the one
/// transaction, which commits, so its bytes leave the quota and no orphan waits for `upload.gc`.
/// The refusal itself is the answer. Only the upload named in the PUT, and only the row the
/// calling session made (a session is bound to one device): the pending upload of another device
/// is not this one's to release, also when it holds the same bytes. An upload that is not
/// claimable (the held blob sent again under another salt, or one that is not the caller's) is
/// left as it is.
async fn refused(
    devices: &Devices,
    conn: &mut sqlx::PgConnection,
    user: &CurrentUser,
    name: BlobName,
    err: ApiError,
) -> Result<Result<VersionView, ApiError>, ApiError> {
    devices
        .inner
        .media
        .refuse_ciphertext(
            conn,
            user.user_id,
            name,
            UploadPurpose::Backup,
            user.session_id,
        )
        .await?;
    Ok(Err(err))
}

// GET /me/backup

/// device_id, blob_key, byte_size, kdf_salt, format_version, version, updated_at.
type StoredBackup = (i64, Vec<u8>, i64, Vec<u8>, i32, i64, Timestamp);

#[derive(Serialize)]
pub(super) struct BackupView {
    device_id: Id,
    blob_url: String,
    byte_size: i64,
    kdf_salt: String,
    format_version: i32,
    version: i64,
    updated_at: String,
}

/// Any session of the user reads it, whatever became of the device that wrote it: a restore
/// from a new device needs the backup of a lost one.
pub(super) async fn get_backup(
    State(devices): State<Devices>,
    user: CurrentUser,
) -> Result<Json<BackupView>, ApiError> {
    let row: Option<StoredBackup> = sqlx::query_as(
        "SELECT device_id, blob_key, byte_size, kdf_salt, format_version, version, updated_at \
         FROM backups WHERE user_id = $1",
    )
    .bind(user.user_id.as_i64())
    .fetch_optional(&devices.inner.pool)
    .await
    .map_err(db("reading the backup"))?;
    let Some((device, key, byte_size, salt, format_version, version, updated_at)) = row else {
        return Err(ApiError::new(ErrorCode::NotFound, "no backup"));
    };
    let name = blob_of(&key).ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no backup"))?;
    Ok(Json(BackupView {
        device_id: Id::from_i64(device),
        blob_url: url_of(&devices, name),
        byte_size,
        kdf_salt: b64(&salt),
        format_version,
        version,
        updated_at: rfc3339(updated_at),
    }))
}

// DELETE /me/backup

/// Frees the role and gives the blob back; nothing to delete is the same answer. It comes from
/// the session bound to a certified, active device and needs a fresh step up (the password in the
/// body, or a passkey step up on the session), so a stolen session cannot destroy the backup.
/// The columns of the stored record a PUT compares with: device, blob key, salt, format, version.
type HeldBackup = (i64, Vec<u8>, Vec<u8>, i32, i64);

pub(super) async fn delete_backup(
    State(devices): State<Devices>,
    State(limiter): State<sn_core::RateLimiter>,
    user: CurrentUser,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let password = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<RevokeBody>(&body)
            .map_err(|_| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    "the body, when there is one, is {\"password\": string or null}",
                )
            })?
            .password
    };
    check_rate(&devices, &limiter, &user)?;
    let step_up = match password.as_deref() {
        Some(password) => Some(
            devices
                .inner
                .accounts
                .step_up_checked(&user, Some(password))
                .await?,
        ),
        None => None,
    };
    in_transaction!(devices, |tx| {
        let (stepped_up, bound) =
            lock_for_device_write(&mut tx, &devices, &user, step_up.as_ref()).await?;
        if !stepped_up {
            return Err(ApiError::new(
                ErrorCode::StepUpRequired,
                "removing the backup needs a step up",
            ));
        }
        let certified = match bound {
            Some(device) => owned_active_on(&mut tx, user.user_id, device).await.is_ok(),
            None => false,
        };
        if !certified {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "the session is not the one of a certified device",
            ));
        }
        let old: Option<Vec<u8>> =
            sqlx::query_scalar("DELETE FROM backups WHERE user_id = $1 RETURNING blob_key")
                .bind(user.user_id.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("deleting the backup"))?;
        if let Some(old) = old {
            release(&devices.inner.media, &mut tx, user.user_id, &old).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}
