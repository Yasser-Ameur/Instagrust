//! The device and identity routes of DESIGN 4.4.3 that this crate serves.
//!
//! Every write takes its locks in the order of DESIGN 4.4.3: the user's row `FOR UPDATE` with
//! the caller's session checked live (`Accounts::lock_live_session`, or
//! `Accounts::lock_for_step_up_write` where a step up is needed), then the identities row
//! `FOR UPDATE`, then the user's device rows `FOR UPDATE` in ascending id order, and the audit
//! lock last. So a revocation, a certificate, a rotation and a reset of one user run one after
//! the other, and each sees what the one before it committed.

use std::collections::{BTreeMap, BTreeSet};

use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, RateAction, RateKey, RateLimiter};

use crate::{
    DEVICE_COLUMNS, DeviceChange, Devices, OwnDevice, StoredDevice, b64, certificate_valid, db,
    fixed, not_found, now_ms, own_view, rotation_message, verify, window_valid,
};

const NAME_MAX_CHARS: usize = 64;
const IDENTITY_KEY_BYTES: usize = 32;
const ESCROW_BYTES: usize = 48;
const ESCROW_SALT_BYTES: usize = 16;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Devices: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/me/identity/escrow", get(escrow))
        .route("/me/identity/rotate", post(rotate))
        .route("/me/identity/reset", post(reset))
        .route("/devices", post(register))
        .route("/devices/{device_id}/certificate", put(certify))
        .route("/me/devices", get(own_devices))
        .route("/me/devices/{device_id}", delete(revoke))
        .route("/users/{user_id}/devices", get(user_directory))
        .route(
            "/devices/{device_id}/key-packages",
            post(key_packages::upload),
        )
        .route(
            "/devices/{device_id}/key-packages/count",
            get(key_packages::count),
        )
        .route(
            "/users/{user_id}/key-packages/claim",
            post(key_packages::claim),
        )
        .route(
            "/devices/{device_id}/history",
            put(archive::put_history).get(archive::get_history),
        )
        .route(
            "/devices/{device_id}/link-hello",
            put(link_sas::put_hello)
                .get(link_sas::get_hello)
                .delete(link_sas::delete_hello),
        )
        .route(
            "/devices/{device_id}/link-reveal",
            put(link_sas::put_reveal).get(link_sas::get_reveal),
        )
        .route(
            "/me/backup",
            put(archive::put_backup)
                .get(archive::get_backup)
                .delete(archive::delete_backup),
        )
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

fn bad_signature() -> ApiError {
    invalid("a signature does not verify")
}

fn decode<const N: usize>(field: &str, value: &str) -> Result<[u8; N], ApiError> {
    STANDARD
        .decode(value)
        .ok()
        .and_then(|bytes| fixed::<N>(&bytes))
        .ok_or_else(|| invalid(&format!("{field} must be {N} bytes in base64")))
}

/// A path id; anything that is not one is a device or user that does not exist.
fn path_id(text: &str) -> Result<Id, ApiError> {
    text.parse::<Id>().map_err(|_| not_found())
}

/// 1 to 64 characters, none of them a control character (C0, DEL, C1), a bidirectional
/// embedding, override or isolate control, a line or paragraph separator, or U+FEFF: the rule
/// of `display_name` (DESIGN 4.4.3), since the owner reads the name in the device list.
fn valid_name(name: &str) -> bool {
    let count = name.chars().count();
    (1..=NAME_MAX_CHARS).contains(&count)
        && !name.chars().any(|c| {
            c.is_control()
                || ('\u{202A}'..='\u{202E}').contains(&c)
                || ('\u{2066}'..='\u{2069}').contains(&c)
                || c == '\u{2028}'
                || c == '\u{2029}'
                || c == '\u{FEFF}'
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityUpload {
    identity_key: String,
    escrow: String,
    escrow_salt: String,
}

struct NewIdentity {
    key: [u8; IDENTITY_KEY_BYTES],
    escrow: [u8; ESCROW_BYTES],
    salt: [u8; ESCROW_SALT_BYTES],
}

impl IdentityUpload {
    fn decode(&self) -> Result<NewIdentity, ApiError> {
        let key = decode("new_identity.identity_key", &self.identity_key)?;
        if !full_order_key(&key) {
            return Err(invalid(
                "new_identity.identity_key is not an Ed25519 public key of full order",
            ));
        }
        Ok(NewIdentity {
            key,
            escrow: decode("new_identity.escrow", &self.escrow)?,
            salt: decode("new_identity.escrow_salt", &self.escrow_salt)?,
        })
    }
}

/// The identities row, locked.
struct LockedIdentity {
    key: [u8; 32],
    seq: i64,
    rotation_due: bool,
    /// The key before the last rotation; a reset clears it, and older keys are not kept.
    prev: Option<Vec<u8>>,
}

/// A point of the curve, not of small order, in its canonical encoding: a small order key could
/// never sign, and with it a forged signature can verify under the lax check; an encoding of y
/// at or above p names a point that has another, canonical encoding.
fn full_order_key(key: &[u8; 32]) -> bool {
    ed25519_dalek::VerifyingKey::from_bytes(key)
        .is_ok_and(|k| !k.is_weak() && k.to_edwards().compress().to_bytes() == *key)
}

/// A new identity key must be none of the user's device keys, not the current key, and not the
/// key held before it (the only earlier key the table keeps).
async fn check_new_identity_key(
    conn: &mut sqlx::PgConnection,
    new_key: &[u8; 32],
    identity: &LockedIdentity,
) -> Result<(), ApiError> {
    if *new_key == identity.key || identity.prev.as_deref() == Some(new_key.as_slice()) {
        return Err(invalid("the new identity key is one the identity has held"));
    }
    if key_held_by_a_device(conn, new_key).await? {
        return Err(invalid("the new identity key is a device's signature key"));
    }
    Ok(())
}

/// Whether any device row, of any user and revoked included, holds `key` (the unique index
/// `devices_signature_key` answers it).
async fn key_held_by_a_device(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
) -> Result<bool, ApiError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM devices WHERE signature_key = $1)")
        .bind(key.as_slice())
        .fetch_one(conn)
        .await
        .map_err(db("reading the devices"))
}

/// A registration that met `devices_signature_key`: one answer whoever holds the key.
fn key_in_use(e: sqlx::Error) -> ApiError {
    match &e {
        sqlx::Error::Database(d) if d.constraint() == Some("devices_signature_key") => {
            invalid("signature_key is in use")
        }
        _ => db("registering a device")(e),
    }
}

/// The identity key, seq, rotation_due and the key before the last rotation.
type IdentityLockRow = (Vec<u8>, i64, bool, Option<Vec<u8>>);

async fn lock_identity(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
) -> Result<LockedIdentity, ApiError> {
    let row: Option<IdentityLockRow> = sqlx::query_as(
        "SELECT identity_key, seq, rotation_due, prev_identity_key FROM identities \
         WHERE user_id = $1 FOR UPDATE",
    )
    .bind(user_id.as_i64())
    .fetch_optional(conn)
    .await
    .map_err(db("reading the identity"))?;
    let Some((key, seq, rotation_due, prev)) = row else {
        return Err(ApiError::new(ErrorCode::NotFound, "no identity"));
    };
    let key =
        fixed(&key).ok_or_else(|| ApiError::internal("reading the identity", &"key length"))?;
    Ok(LockedIdentity {
        key,
        seq,
        rotation_due,
        prev,
    })
}

/// The user's devices that are not revoked, locked in ascending id order.
async fn lock_live_devices(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
) -> Result<Vec<StoredDevice>, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = $1 AND revoked_at IS NULL \
         ORDER BY id FOR UPDATE"
    )))
    .bind(user_id.as_i64())
    .fetch_all(conn)
    .await
    .map_err(db("locking the devices"))
}

async fn audit(
    conn: &mut sqlx::PgConnection,
    devices: &Devices,
    user_id: Id,
    action: &'static str,
    device_id: Id,
) -> Result<(), ApiError> {
    sn_db::audit::append(
        conn,
        &devices.inner.ids,
        sn_db::audit::AuditEntry {
            actor_id: Some(user_id),
            action,
            object_type: "user",
            object_id: user_id,
            detail: serde_json::json!({ "device_id": device_id }),
        },
    )
    .await
    .map(|_| ())
    .map_err(db("writing the audit row"))
}

/// Revokes the devices of `ids` (rows locked by the caller) and ends every session bound to one
/// of them. Returns the sessions ended, whose sockets the caller closes after its commit. Writes
/// no audit row: the caller appends `audit_revoked` after its last write (DECISIONS Revision 36).
async fn revoke_rows(
    conn: &mut sqlx::PgConnection,
    devices: &Devices,
    user_id: Id,
    ids: &[Id],
) -> Result<Vec<Id>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<i64> = ids.iter().map(|d| d.as_i64()).collect();
    sqlx::query("UPDATE devices SET revoked_at = now() WHERE id = ANY($1) AND revoked_at IS NULL")
        .bind(&raw)
        .execute(&mut *conn)
        .await
        .map_err(db("revoking devices"))?;
    devices
        .inner
        .accounts
        .end_device_sessions(conn, user_id, ids)
        .await
}

/// One `device.revoked` security event for each device revoked.
async fn audit_revoked(
    conn: &mut sqlx::PgConnection,
    devices: &Devices,
    user_id: Id,
    ids: &[Id],
) -> Result<(), ApiError> {
    for id in ids {
        audit(conn, devices, user_id, "device.revoked", *id).await?;
    }
    Ok(())
}

fn step_up_required(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::StepUpRequired, message)
}

/// The start of a write that acts on one device: the user row and the session (with a password
/// step up checked again when there is one), then whether the session may act on `device_id`:
/// it is the session's own bound device, or the session is stepped up.
async fn lock_for_device_write(
    conn: &mut sqlx::PgConnection,
    devices: &Devices,
    user: &CurrentUser,
    step_up: Option<&sn_accounts::StepUp>,
) -> Result<(bool, Option<Id>), ApiError> {
    let accounts = &devices.inner.accounts;
    let stepped_up = match step_up {
        Some(s) => {
            accounts.lock_for_step_up_write(conn, user, s).await?;
            true
        }
        None => accounts.lock_live_session(conn, user).await?,
    };
    let bound = accounts.bound_device(conn, user).await?;
    Ok((stepped_up, bound))
}

/// Runs `work` in a transaction and commits it when it succeeds; a failure rolls everything
/// back, so a refusal never leaves a write behind.
macro_rules! in_transaction {
    ($devices:expr, |$tx:ident| $work:block) => {{
        let mut $tx = $devices
            .inner
            .pool
            .begin()
            .await
            .map_err(db("starting a transaction"))?;
        let out: Result<_, ApiError> = async { $work }.await;
        match out {
            Ok(value) => {
                $tx.commit().await.map_err(db("committing"))?;
                Ok::<_, ApiError>(value)
            }
            Err(e) => {
                // Dropping the transaction rolls it back as well; this says so at once.
                let _ = $tx.rollback().await;
                Err(e)
            }
        }
    }};
}

// The key package, history and backup routes, declared after `in_transaction!` so they can use it.
pub(crate) mod archive;
mod key_packages;
mod link_sas;

// GET /me/identity/escrow

#[derive(serde::Serialize)]
struct EscrowView {
    /// The session's user, so a client that decides on this answer acts only for the user it
    /// names (DECISIONS Revision 46). It reveals nothing the caller does not know.
    user_id: Id,
    identity_key: String,
    seq: i64,
    escrow: String,
    escrow_salt: String,
}

async fn escrow(
    State(devices): State<Devices>,
    user: CurrentUser,
) -> Result<Json<EscrowView>, ApiError> {
    let row = devices
        .inner
        .accounts
        .identity(user.user_id)
        .await
        .map_err(db("reading the identity"))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no identity"))?;
    Ok(Json(EscrowView {
        user_id: user.user_id,
        identity_key: b64(&row.identity_key),
        seq: row.seq,
        escrow: b64(&row.escrow),
        escrow_salt: b64(&row.escrow_salt),
    }))
}

// POST /devices

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterBody {
    name: String,
    signature_key: String,
}

/// The `device` rule of DESIGN 4.12, spent by a registration or a revocation after its input is
/// checked and before any database work.
fn check_rate(
    devices: &Devices,
    limiter: &RateLimiter,
    user: &CurrentUser,
) -> Result<(), ApiError> {
    limiter
        .check(RateAction::Device, &RateKey::User(user.user_id))
        .map_err(|e| {
            devices.inner.limited.inc();
            e.with_extra(serde_json::json!({ "limit": "rate" }))
        })
}

async fn register(
    State(devices): State<Devices>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<RegisterBody>,
) -> Result<(StatusCode, Json<OwnDevice>), ApiError> {
    if !valid_name(&body.name) {
        return Err(invalid(
            "name must be 1 to 64 characters with no control or formatting characters",
        ));
    }
    let signature_key: [u8; 32] = decode("signature_key", &body.signature_key)?;
    if !full_order_key(&signature_key) {
        return Err(invalid(
            "signature_key is not an Ed25519 public key of full order",
        ));
    }
    check_rate(&devices, &limiter, &user)?;
    let accounts = devices.inner.accounts.clone();
    let row: StoredDevice = in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        let identity = lock_identity(&mut tx, user.user_id).await?;
        if identity.key == signature_key
            || identity.prev.as_deref() == Some(signature_key.as_slice())
        {
            return Err(invalid("signature_key is an identity key"));
        }
        let live = lock_live_devices(&mut tx, user.user_id).await?;
        // One device per session: the session that registered a device stays bound to it.
        if let Some(bound) = accounts.bound_device(&mut tx, &user).await? {
            return Err(conflict("this session has registered a device already")
                .with_extra(serde_json::json!({ "device_id": bound })));
        }
        if live.len() >= usize::try_from(devices.inner.max_devices).unwrap_or(usize::MAX) {
            return Err(
                conflict("this account has its most devices pending or active")
                    .with_extra(serde_json::json!({ "limit": "devices" })),
            );
        }
        let id = devices.inner.ids.next_id().map_err(ApiError::from)?;
        let row: StoredDevice = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO devices (id, user_id, name, signature_key) VALUES ($1, $2, $3, $4) \
             RETURNING {DEVICE_COLUMNS}"
        )))
        .bind(id.as_i64())
        .bind(user.user_id.as_i64())
        .bind(&body.name)
        .bind(signature_key.as_slice())
        .fetch_one(&mut *tx)
        .await
        .map_err(key_in_use)?;
        accounts.bind_device(&mut tx, &user, Some(id)).await?;
        audit(&mut tx, &devices, user.user_id, "device.registered", id).await?;
        Ok(row)
    })?;
    Ok((StatusCode::CREATED, Json(own_view(&row))))
}

// PUT /devices/{device_id}/certificate

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertificateBody {
    identity_seq: i64,
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: String,
    /// A step up for certifying a device other than the session's own: the password, or null
    /// after a passkey step up on this session.
    #[serde(default)]
    password: Option<String>,
}

async fn certify(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(device_id): Path<String>,
    Json(body): Json<CertificateBody>,
) -> Result<Json<OwnDevice>, ApiError> {
    let device_id = path_id(&device_id)?;
    let certificate: [u8; 64] = decode("certificate", &body.certificate)?;
    let days = devices.inner.certificate_days;
    if !window_valid(body.issued_at_ms, body.expires_at_ms, now_ms(), days) {
        return Err(invalid(
            "the certificate must be valid now, for at most the certificate days",
        ));
    }
    let step_up = match body.password.as_deref() {
        Some(password) => Some(
            devices
                .inner
                .accounts
                .step_up_checked(&user, Some(password))
                .await?,
        ),
        None => None,
    };
    let (row, first) = in_transaction!(devices, |tx| {
        let (stepped_up, bound) =
            lock_for_device_write(&mut tx, &devices, &user, step_up.as_ref()).await?;
        let identity = lock_identity(&mut tx, user.user_id).await?;
        let live = lock_live_devices(&mut tx, user.user_id).await?;
        let device = live
            .iter()
            .find(|d| d.0 == device_id.as_i64())
            .ok_or_else(not_found)?;
        if bound != Some(device_id) && !stepped_up {
            return Err(step_up_required(
                "certifying a device other than this session's own needs a step up",
            ));
        }
        // A device first certified by another device needs the comparison of the two screens
        // (DESIGN 4.10.9, Revision 77): a row of this device from the
        // bound device of this session, with the reveal stored and not expired. The exceptions are
        // the device certifying itself from its own session, where the holder of the seed is the
        // device, and a renewal of a device that is certified already.
        let first = device.8.is_none();
        if first && bound != Some(device_id) {
            let compared: bool = match bound {
                Some(source) => sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM link_sas l \
                       JOIN devices s ON s.id = l.source_device_id \
                     WHERE l.target_device_id = $1 AND l.source_device_id = $2 \
                       AND l.nonce_b IS NOT NULL AND l.expires_at > now() \
                       AND s.revoked_at IS NULL AND s.certified_at IS NOT NULL)",
                )
                .bind(device_id.as_i64())
                .bind(source.as_i64())
                .fetch_one(&mut *tx)
                .await
                .map_err(db("reading a link comparison"))?,
                None => false,
            };
            if !compared {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "a new device is certified only after the comparison of the two screens",
                ));
            }
        }
        if body.identity_seq != identity.seq {
            return Err(conflict("identity_seq is not the current one")
                .with_extra(serde_json::json!({ "identity_seq": identity.seq })));
        }
        if identity.rotation_due {
            return Err(conflict("the identity must rotate first")
                .with_extra(serde_json::json!({ "rotation_due": true })));
        }
        let signature_key: [u8; 32] = fixed(&device.3)
            .ok_or_else(|| ApiError::internal("reading a device", &"key length"))?;
        if !certificate_valid(
            &identity.key,
            user.user_id,
            device_id,
            &signature_key,
            body.issued_at_ms,
            body.expires_at_ms,
            &certificate,
            now_ms(),
            days,
        ) {
            return Err(bad_signature());
        }
        // A renewal must be newer than what is stored under this key, so a certificate seen
        // before cannot be sent again to cut a renewal short.
        if device.5 == Some(identity.seq)
            && device.6.is_some_and(|stored| body.issued_at_ms <= stored)
        {
            return Err(conflict(
                "a certificate issued as late or later is stored already",
            ));
        }
        let row: StoredDevice = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE devices SET certificate = $2, identity_seq = $3, issued_at_ms = $4, \
             expires_at_ms = $5, certified_at = coalesce(certified_at, now()) \
             WHERE id = $1 RETURNING {DEVICE_COLUMNS}"
        )))
        .bind(device_id.as_i64())
        .bind(certificate.as_slice())
        .bind(identity.seq)
        .bind(body.issued_at_ms)
        .bind(body.expires_at_ms)
        .fetch_one(&mut *tx)
        .await
        .map_err(db("storing a certificate"))?;
        if first {
            audit(
                &mut tx,
                &devices,
                user.user_id,
                "device.certified",
                device_id,
            )
            .await?;
        }
        Ok((row, first))
    })?;
    if first {
        devices.changed(vec![DeviceChange::Certified {
            user_id: user.user_id,
            device_id,
        }]);
    }
    Ok(Json(own_view(&row)))
}

// GET /me/devices

async fn own_devices(
    State(devices): State<Devices>,
    user: CurrentUser,
) -> Result<Json<Vec<OwnDevice>>, ApiError> {
    let rows: Vec<StoredDevice> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = $1 ORDER BY id"
    )))
    .bind(user.user_id.as_i64())
    .fetch_all(&devices.inner.pool)
    .await
    .map_err(db("listing devices"))?;
    Ok(Json(rows.iter().map(own_view).collect()))
}

// DELETE /me/devices/{device_id}

/// The optional body of a revocation: the step up for revoking a device other than the
/// session's own, the password or null after a passkey step up.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeBody {
    password: Option<String>,
}

async fn revoke(
    State(devices): State<Devices>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(device_id): Path<String>,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let device_id = path_id(&device_id)?;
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
    let revoked = in_transaction!(devices, |tx| {
        let (stepped_up, bound) =
            lock_for_device_write(&mut tx, &devices, &user, step_up.as_ref()).await?;
        lock_identity(&mut tx, user.user_id).await?;
        let live = lock_live_devices(&mut tx, user.user_id).await?;
        if !live.iter().any(|d| d.0 == device_id.as_i64()) {
            // Revoked already (204, nothing changes) or not the caller's device (404).
            let owned: Option<i32> =
                sqlx::query_scalar("SELECT 1 FROM devices WHERE id = $1 AND user_id = $2")
                    .bind(device_id.as_i64())
                    .bind(user.user_id.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db("reading a device"))?;
            return owned.map(|_| None).ok_or_else(not_found);
        }
        // A cookie alone revokes only the session's own device (DECISIONS Revision 43).
        if bound != Some(device_id) && !stepped_up {
            return Err(step_up_required(
                "revoking a device other than this session's own needs a step up",
            ));
        }
        // Revocation and rotation due are one transaction (DESIGN 4.10.2).
        sqlx::query("UPDATE identities SET rotation_due = true WHERE user_id = $1")
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("setting rotation due"))?;
        let ended = revoke_rows(&mut tx, &devices, user.user_id, &[device_id]).await?;
        audit_revoked(&mut tx, &devices, user.user_id, &[device_id]).await?;
        Ok(Some(ended))
    })?;
    if let Some(ended) = revoked {
        // The device's own close code first: its bound session's socket is one of its sockets.
        devices.close_sockets(&[device_id]);
        devices.close_sessions(&ended);
        devices.changed(vec![DeviceChange::Revoked {
            user_id: user.user_id,
            device_id,
        }]);
    }
    Ok(StatusCode::NO_CONTENT)
}

// GET /users/{user_id}/devices

/// Whether the target is an active user, whether the viewer blocks it, and whether it blocks the
/// viewer. Each EXISTS is its own output column, so all three are read for every request.
const VISIBLE_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM users WHERE id = $2 AND state = 0), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1)";

async fn user_directory(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<Json<crate::Directory>, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "no such user");
    let target = target.parse::<Id>().map_err(|_| missing())?;
    // Unknown, not active, or in a block either way: one answer (THREAT-MODEL T7), decided by
    // one statement that every request runs, each of its three reads always made, so the work
    // done does not tell a block from a missing user either (DECISIONS Revision 43).
    let (active, blocks, blocked): (bool, bool, bool) = sqlx::query_as(VISIBLE_SQL)
        .bind(user.user_id.as_i64())
        .bind(target.as_i64())
        .fetch_one(&devices.inner.pool)
        .await
        .map_err(db("reading a user"))?;
    if !active || (target != user.user_id && (blocks || blocked)) {
        return Err(missing());
    }
    devices
        .directory(target)
        .await
        .map_err(db("reading a directory"))?
        .map(Json)
        .ok_or_else(missing)
}

// POST /me/identity/rotate

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RotateBody {
    new_identity: IdentityUpload,
    new_seq: i64,
    rotation_signature: String,
    certificates: Vec<CertificateItem>,
    /// The step up: the password, or null after a passkey step up on this session.
    #[serde(default)]
    password: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertificateItem {
    device_id: Id,
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: String,
}

struct CheckedCertificate {
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: [u8; 64],
}

async fn rotate(
    State(devices): State<Devices>,
    user: CurrentUser,
    Json(body): Json<RotateBody>,
) -> Result<StatusCode, ApiError> {
    // Everything that needs no database first, so a malformed body spends no step up budget.
    let new = body.new_identity.decode()?;
    let signature: [u8; 64] = decode("rotation_signature", &body.rotation_signature)?;
    let days = devices.inner.certificate_days;
    let max = usize::try_from(devices.inner.max_devices).unwrap_or(usize::MAX);
    if body.certificates.is_empty() || body.certificates.len() > max {
        return Err(invalid(
            "certificates must name 1 to the most devices of a user",
        ));
    }
    let mut certificates: BTreeMap<Id, CheckedCertificate> = BTreeMap::new();
    for item in &body.certificates {
        if !window_valid(item.issued_at_ms, item.expires_at_ms, now_ms(), days) {
            return Err(invalid(
                "each certificate must be valid now, for at most the certificate days",
            ));
        }
        let checked = CheckedCertificate {
            issued_at_ms: item.issued_at_ms,
            expires_at_ms: item.expires_at_ms,
            certificate: decode("certificates.certificate", &item.certificate)?,
        };
        if certificates.insert(item.device_id, checked).is_some() {
            return Err(invalid("certificates name a device twice"));
        }
    }
    let accounts = devices.inner.accounts.clone();
    let step_up = accounts
        .step_up_checked(&user, body.password.as_deref())
        .await?;
    let revoked = in_transaction!(devices, |tx| {
        accounts
            .lock_for_step_up_write(&mut tx, &user, &step_up)
            .await?;
        // The rotating device is the session's own bound device, which must be active: a
        // session of a revoked device, or of none, cannot rotate.
        let bound = accounts.bound_device(&mut tx, &user).await?;
        let identity = lock_identity(&mut tx, user.user_id).await?;
        let live = lock_live_devices(&mut tx, user.user_id).await?;
        let active: Vec<&StoredDevice> = live.iter().filter(|d| d.8.is_some()).collect();
        let Some(caller) = bound.filter(|b| active.iter().any(|d| d.0 == b.as_i64())) else {
            return Err(not_found());
        };
        if !certificates.contains_key(&caller) {
            return Err(invalid("certificates must include the rotating device"));
        }
        if identity.seq.checked_add(1) != Some(body.new_seq) {
            return Err(conflict("new_seq must be the current identity seq + 1")
                .with_extra(serde_json::json!({ "identity_seq": identity.seq })));
        }
        check_new_identity_key(&mut tx, &new.key, &identity).await?;
        if !verify(
            &identity.key,
            &rotation_message(user.user_id, body.new_seq, &new.key),
            &signature,
        ) {
            return Err(bad_signature());
        }
        let now = now_ms();
        for (device_id, cert) in &certificates {
            let device = active
                .iter()
                .find(|d| d.0 == device_id.as_i64())
                .ok_or_else(|| invalid("a certificate names a device that is not active"))?;
            let signature_key: [u8; 32] = fixed(&device.3)
                .ok_or_else(|| ApiError::internal("reading a device", &"key length"))?;
            if !certificate_valid(
                &new.key,
                user.user_id,
                *device_id,
                &signature_key,
                cert.issued_at_ms,
                cert.expires_at_ms,
                &cert.certificate,
                now,
                days,
            ) {
                return Err(bad_signature());
            }
        }
        for (device_id, cert) in &certificates {
            sqlx::query(
                "UPDATE devices SET certificate = $2, identity_seq = $3, issued_at_ms = $4, \
                 expires_at_ms = $5 WHERE id = $1",
            )
            .bind(device_id.as_i64())
            .bind(cert.certificate.as_slice())
            .bind(body.new_seq)
            .bind(cert.issued_at_ms)
            .bind(cert.expires_at_ms)
            .execute(&mut *tx)
            .await
            .map_err(db("storing a certificate"))?;
        }
        let kept: BTreeSet<i64> = certificates.keys().map(|d| d.as_i64()).collect();
        let dropped: Vec<Id> = active
            .iter()
            .filter(|d| !kept.contains(&d.0))
            .map(|d| Id::from_i64(d.0))
            .collect();
        let ended = revoke_rows(&mut tx, &devices, user.user_id, &dropped).await?;
        // The identity write and its audit row, then the device audit rows: every write comes
        // before the first audit row (DECISIONS Revision 36).
        accounts
            .replace_identity(
                &mut tx,
                user.user_id,
                &new.key,
                &new.escrow,
                &new.salt,
                Some((&signature, body.new_seq)),
            )
            .await
            .map_err(db("replacing the identity"))?;
        audit_revoked(&mut tx, &devices, user.user_id, &dropped).await?;
        Ok((dropped, ended))
    })?;
    let (revoked, ended) = revoked;
    devices.close_sockets(&revoked);
    devices.close_sessions(&ended);
    let mut changes = vec![DeviceChange::IdentityRotated {
        user_id: user.user_id,
    }];
    changes.extend(revoked.into_iter().map(|device_id| DeviceChange::Revoked {
        user_id: user.user_id,
        device_id,
    }));
    devices.changed(changes);
    Ok(StatusCode::NO_CONTENT)
}

// POST /me/identity/reset

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetBody {
    new_identity: IdentityUpload,
    password: Option<String>,
    recovery_code: Option<String>,
    /// The identity seq the client read: a reset lands only on the identity it was aimed at, so
    /// a late copy of one that already committed answers 409 as a rotation does (DECISIONS
    /// Revision 46).
    expected_seq: i64,
    /// The user the client made the reset for. Another user's id answers the 404 of a missing
    /// identity, which names no other account.
    user_id: Id,
}

/// The refusals of a reset aimed elsewhere: another user, or a seq the identity is not at.
fn reset_aimed_elsewhere(body: &ResetBody, user: Id, seq: Option<i64>) -> Result<(), ApiError> {
    if body.user_id != user {
        return Err(ApiError::new(ErrorCode::NotFound, "no identity"));
    }
    match seq {
        Some(seq) if seq != body.expected_seq => {
            Err(conflict("expected_seq must be the current identity seq")
                .with_extra(serde_json::json!({ "identity_seq": seq })))
        }
        _ => Ok(()),
    }
}

async fn reset(
    State(devices): State<Devices>,
    user: CurrentUser,
    Json(body): Json<ResetBody>,
) -> Result<StatusCode, ApiError> {
    // The body is checked before the reset rule, which spends a recovery code.
    let new = body.new_identity.decode()?;
    let accounts = devices.inner.accounts.clone();
    let current = accounts
        .identity(user.user_id)
        .await
        .map_err(db("reading the identity"))?;
    reset_aimed_elsewhere(&body, user.user_id, current.as_ref().map(|c| c.seq))?;
    if current.is_some_and(|c| c.identity_key == new.key || c.prev_identity_key == Some(new.key)) {
        return Err(invalid("the new identity key is one the identity has held"));
    }
    let held = {
        let mut conn = devices
            .inner
            .pool
            .acquire()
            .await
            .map_err(db("reading the devices"))?;
        key_held_by_a_device(&mut conn, &new.key).await?
    };
    if held {
        return Err(invalid("the new identity key is a device's signature key"));
    }
    let step_up = accounts
        .step_up_for_reset_checked(
            &user,
            body.password.as_deref(),
            body.recovery_code.as_deref(),
        )
        .await?;
    let revoked = in_transaction!(devices, |tx| {
        accounts
            .lock_for_step_up_write(&mut tx, &user, &step_up)
            .await?;
        let identity = lock_identity(&mut tx, user.user_id).await?;
        reset_aimed_elsewhere(&body, user.user_id, Some(identity.seq))?;
        let live = lock_live_devices(&mut tx, user.user_id).await?;
        check_new_identity_key(&mut tx, &new.key, &identity).await?;
        let ids: Vec<Id> = live.iter().map(|d| Id::from_i64(d.0)).collect();
        // The resetting session proved the reset rule: it is kept, unbound, so it can register
        // a device under the new identity. Every other session bound to a device ends.
        accounts.bind_device(&mut tx, &user, None).await?;
        let ended = revoke_rows(&mut tx, &devices, user.user_id, &ids).await?;
        accounts
            .replace_identity(
                &mut tx,
                user.user_id,
                &new.key,
                &new.escrow,
                &new.salt,
                None,
            )
            .await
            .map_err(db("resetting the identity"))?;
        audit_revoked(&mut tx, &devices, user.user_id, &ids).await?;
        Ok((ids, ended))
    })?;
    let (revoked, ended) = revoked;
    devices.close_sockets(&revoked);
    devices.close_sessions(&ended);
    devices.changed(vec![DeviceChange::IdentityReset {
        user_id: user.user_id,
    }]);
    Ok(StatusCode::NO_CONTENT)
}
