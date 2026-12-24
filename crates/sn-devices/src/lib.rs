//! Devices and the user's identity key on the server (DESIGN 4.2.12, 4.10.2): device
//! registration and certificates signed by the identity key, revocation, identity rotation and
//! reset, and the directory other users read.
//!
//! The server never creates a certificate. It checks each one it stores under the identity key
//! with the bytes of `certificate_message`, which are those sn-mls signs, and it lists in a
//! directory only devices whose stored certificate still verifies under the current key.

use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use sn_core::{ApiError, ErrorCode, Id, IdGen, Timestamp};

mod gc;
mod keypackages;
mod routes;

pub use keypackages::{KeyPackageHead, parse_key_package_head};
pub use routes::router;

/// The statement `devices.gc` scans expired history transfers with, so a test can read its plan.
#[doc(hidden)]
pub const EXPIRED_HISTORY_SQL: &str = gc::EXPIRED_HISTORY_SQL;

/// A device as its owner sees it (DESIGN 4.4.2 OwnDevice).
#[derive(Clone, Debug, serde::Serialize)]
pub struct OwnDevice {
    pub id: Id,
    pub name: String,
    pub signature_key: String,
    pub certificate: Option<String>,
    pub issued_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub created_at: String,
    /// pending | active | revoked
    pub state: String,
    /// The identity sequence the certificate was issued under; none while pending.
    pub identity_seq: Option<i64>,
}

/// A device as other users see it in a directory: no name.
#[derive(Clone, Debug, serde::Serialize)]
pub struct PublicDevice {
    pub id: Id,
    pub signature_key: String,
    pub certificate: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

/// identity_seq starts at 1 and grows by one per rotation or reset; prev_identity_key and
/// rotation_signature are set after a rotation and cleared by a reset.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Directory {
    pub user_id: Id,
    pub identity_key: String,
    pub identity_seq: i64,
    pub prev_identity_key: Option<String>,
    pub rotation_signature: Option<String>,
    pub rotation_due: bool,
    pub identity_reset_at: Option<String>,
    pub devices: Vec<PublicDevice>,
}

#[derive(Clone, Debug)]
pub struct DeviceRow {
    pub id: Id,
    pub user_id: Id,
    pub signature_key: [u8; 32],
    pub certified: bool,
    pub revoked: bool,
}

/// What chat hears about after a commit (DESIGN 4.2.12). A reset revokes every device of the
/// user and is told as `IdentityReset` alone; a rotation is told as `IdentityRotated` and one
/// `Revoked` per device it revoked.
#[derive(Clone, Debug)]
pub enum DeviceChange {
    Certified { user_id: Id, device_id: Id },
    Revoked { user_id: Id, device_id: Id },
    IdentityRotated { user_id: Id },
    IdentityReset { user_id: Id },
}

/// A certified device and the identity key at its seq: signature key, certificate, issued, expires,
/// identity key.
type CertifiedRow = (Vec<u8>, Vec<u8>, i64, i64, Vec<u8>);
/// A device the directory may list: id, signature key, certificate, issued, expires.
type ListedRow = (i64, Vec<u8>, Vec<u8>, i64, i64);
type Hook = Arc<dyn Fn(DeviceChange) -> sn_core::BoxFut<'static, ()> + Send + Sync>;

/// The exact bytes an identity key signs for a device: b"sn-device-cert-v2" || user_id be8 ||
/// device_id be8 || signature_key 32 || issued_at_ms be8 || expires_at_ms be8.
pub fn certificate_message(
    user_id: Id,
    device_id: Id,
    signature_key: &[u8; 32],
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> Vec<u8> {
    let mut m = Vec::with_capacity(17 + 8 + 8 + 32 + 8 + 8);
    m.extend_from_slice(b"sn-device-cert-v2");
    m.extend_from_slice(&user_id.as_i64().to_be_bytes());
    m.extend_from_slice(&device_id.as_i64().to_be_bytes());
    m.extend_from_slice(signature_key);
    m.extend_from_slice(&issued_at_ms.to_be_bytes());
    m.extend_from_slice(&expires_at_ms.to_be_bytes());
    m
}

/// The exact bytes the old identity key signs to hand over to a new one:
/// b"sn-identity-rotation-v1" || user_id be8 || new_seq be8 || new_identity_key 32.
pub fn rotation_message(user_id: Id, new_seq: i64, new_identity_key: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(23 + 8 + 8 + 32);
    m.extend_from_slice(b"sn-identity-rotation-v1");
    m.extend_from_slice(&user_id.as_i64().to_be_bytes());
    m.extend_from_slice(&new_seq.to_be_bytes());
    m.extend_from_slice(new_identity_key);
    m
}

/// Strict Ed25519 verification, as sn-mls verifies: false for a key that is not a valid point,
/// a small order key or a non canonical signature.
pub(crate) fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(public) else {
        return false;
    };
    key.verify_strict(message, &Signature::from_bytes(signature))
        .is_ok()
}

/// The longest validity sn-mls signs and accepts, whatever `chat.certificate_days` says.
const MAX_CERTIFICATE_MS: i64 = 14 * DAY_MS;
pub(crate) const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How old a one-time key package gets before `devices.gc` deletes it (DESIGN 4.11).
pub(crate) const KEY_PACKAGE_DAYS: i64 = 60;

/// The media host's path when the wiring has not set `Devices::set_public_media_prefix`.
pub(crate) const DEFAULT_MEDIA_PREFIX: &str = "/m/";
/// One-time packages a device holds at most (DECISIONS Revision 47); bounds a claim's takes.
pub(crate) const MAX_STORED_KEY_PACKAGES: i64 = 200;
/// How far ahead of the server's clock a certificate may be issued (a device clock running
/// fast). Expiry gets no allowance.
pub(crate) const CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// The certificate rules at `now_ms`: a validity of at most the configured days (never above
/// 14), issued no later than now plus the skew allowance, not yet expired, and the signature
/// valid under `identity_key` over `certificate_message`.
#[allow(
    clippy::too_many_arguments,
    reason = "each argument is one field of the signed message or the rule"
)]
pub(crate) fn certificate_valid(
    identity_key: &[u8; 32],
    user_id: Id,
    device_id: Id,
    signature_key: &[u8; 32],
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: &[u8; 64],
    now_ms: i64,
    max_days: u32,
) -> bool {
    window_valid(issued_at_ms, expires_at_ms, now_ms, max_days)
        && verify(
            identity_key,
            &certificate_message(
                user_id,
                device_id,
                signature_key,
                issued_at_ms,
                expires_at_ms,
            ),
            certificate,
        )
}

/// Whether a stored certificate may be served now, to the directory and to `owned_active`.
#[allow(
    clippy::too_many_arguments,
    reason = "each argument is one field of the signed message or the rule"
)]
pub(crate) fn certificate_serves(
    identity_key: &[u8; 32],
    user_id: Id,
    device_id: Id,
    signature_key: &[u8; 32],
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: &[u8; 64],
    now_ms: i64,
) -> bool {
    // sn-mls's rule exactly (identity.rs verify_device_certificate): a span of 0 to 14 days and
    // issued <= now <= expires, both ends included. The upload's allowance for a client clock
    // ahead of the server's is not applied here.
    expires_at_ms
        .checked_sub(issued_at_ms)
        .is_some_and(|span| (0..=MAX_CERTIFICATE_MS).contains(&span))
        && issued_at_ms <= now_ms
        && now_ms <= expires_at_ms
        && verify(
            identity_key,
            &certificate_message(
                user_id,
                device_id,
                signature_key,
                issued_at_ms,
                expires_at_ms,
            ),
            certificate,
        )
}

pub(crate) fn window_valid(
    issued_at_ms: i64,
    expires_at_ms: i64,
    now_ms: i64,
    max_days: u32,
) -> bool {
    let max = (i64::from(max_days) * DAY_MS).min(MAX_CERTIFICATE_MS);
    expires_at_ms
        .checked_sub(issued_at_ms)
        .is_some_and(|span| (0..=max).contains(&span))
        && issued_at_ms <= now_ms.saturating_add(CLOCK_SKEW_MS)
        && now_ms < expires_at_ms
}

pub(crate) fn now_ms() -> i64 {
    let now = time::OffsetDateTime::now_utc();
    i64::try_from(now.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub(crate) fn rfc3339(t: Timestamp) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub(crate) fn fixed<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    <[u8; N]>::try_from(bytes).ok()
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such device")
}

pub(crate) fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

#[derive(Clone)]
pub struct Devices {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) pool: sqlx::PgPool,
    pub(crate) ids: Arc<IdGen>,
    pub(crate) accounts: sn_accounts::Accounts,
    /// Kept for DESIGN 4.2.12's constructor. The key package claim applies `Graph::may_message`'s
    /// rule inside its own gate statement, on the claim's transaction, rather than ask the graph
    /// on a second connection while the transaction holds one (DECISIONS Revision 47).
    #[allow(
        dead_code,
        reason = "the claim reads the relationship in its own statement"
    )]
    pub(crate) graph: sn_graph::Graph,
    /// The history and backup routes claim and release ciphertext blobs through it.
    pub(crate) media: sn_media::Media,
    /// The public prefix of the media host (`http.public_media_prefix`), for the `blob_url` of a
    /// history transfer and a backup; set once by the wiring, `DEFAULT_MEDIA_PREFIX` until then.
    pub(crate) media_prefix: OnceLock<String>,
    pub(crate) hub: sn_hub::Hub,
    pub(crate) max_devices: u32,
    pub(crate) certificate_days: u32,
    pub(crate) hook: OnceLock<Hook>,
    /// `sn_rate_limited_total{action="device"}`.
    pub(crate) limited: sn_core::Counter,
    /// `sn_rate_limited_total{action="key_package_claim"}`.
    pub(crate) claim_limited: sn_core::Counter,
}

/// A device row as stored, for the queries of this crate.
pub(crate) type StoredDevice = (
    i64,               // id
    i64,               // user_id
    String,            // name
    Vec<u8>,           // signature_key
    Option<Vec<u8>>,   // certificate
    Option<i64>,       // identity_seq
    Option<i64>,       // issued_at_ms
    Option<i64>,       // expires_at_ms
    Option<Timestamp>, // certified_at
    Timestamp,         // created_at
    Option<Timestamp>, // revoked_at
);

pub(crate) const DEVICE_COLUMNS: &str = "id, user_id, name, signature_key, certificate, identity_seq, \
     issued_at_ms, expires_at_ms, certified_at, created_at, revoked_at";

pub(crate) fn own_view(row: &StoredDevice) -> OwnDevice {
    let state = if row.10.is_some() {
        "revoked"
    } else if row.8.is_some() {
        "active"
    } else {
        "pending"
    };
    OwnDevice {
        id: Id::from_i64(row.0),
        name: row.2.clone(),
        signature_key: b64(&row.3),
        certificate: row.4.as_deref().map(b64),
        issued_at_ms: row.6,
        expires_at_ms: row.7,
        created_at: rfc3339(row.9),
        state: state.to_owned(),
        identity_seq: row.5,
    }
}

impl Devices {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature is DESIGN 4.2.12's, copied literally"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        graph: sn_graph::Graph,
        media: sn_media::Media,
        hub: sn_hub::Hub,
        cfg: &sn_core::ChatConfig,
        metrics: sn_core::Metrics,
    ) -> Devices {
        Devices {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                graph,
                media,
                media_prefix: OnceLock::new(),
                hub,
                max_devices: cfg.max_devices_per_user,
                certificate_days: cfg.certificate_days,
                hook: OnceLock::new(),
                limited: metrics.counter("sn_rate_limited_total", &[("action", "device")]),
                claim_limited: metrics
                    .counter("sn_rate_limited_total", &[("action", "key_package_claim")]),
            }),
        }
    }

    pub async fn device(&self, device_id: Id) -> Result<Option<DeviceRow>, sqlx::Error> {
        let row: Option<(i64, i64, Vec<u8>, bool, bool)> = sqlx::query_as(
            "SELECT id, user_id, signature_key, certified_at IS NOT NULL, revoked_at IS NOT NULL \
             FROM devices WHERE id = $1",
        )
        .bind(device_id.as_i64())
        .fetch_optional(&self.inner.pool)
        .await?;
        row.map(device_row).transpose()
    }

    /// Ok only when the device exists, belongs to the user, is certified and not revoked, and its
    /// certificate is unexpired, under the current identity seq and verifies under the current
    /// key now (DESIGN 4.10.2: only such a device connects with its id or uploads key packages);
    /// else NotFound.
    pub async fn owned_active(&self, user_id: Id, device_id: Id) -> Result<DeviceRow, ApiError> {
        let mut conn = self
            .inner
            .pool
            .acquire()
            .await
            .map_err(db("reading a device"))?;
        owned_active_on(&mut conn, user_id, device_id).await
    }

    /// The user's identity and the devices other users may add: certified under the current
    /// identity seq, not revoked, not expired, and whose stored certificate verifies under the
    /// current key now. A row that fails the check is left out and logged. None for a user
    /// without an identity. It does not check who may see the user; the route does.
    pub async fn directory(&self, user_id: Id) -> Result<Option<Directory>, sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let directory = directory_on(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok(directory)
    }

    /// Takes one one-time key package of the device, the oldest not held by another claim
    /// (`FOR UPDATE SKIP LOCKED`), deleting it in the caller's transaction; when none is left, the
    /// last-resort one, which is kept. None when the device has neither, or is not live: the
    /// statement that takes the package also requires the device certified, not revoked, at its
    /// user's current identity seq and with its certificate unexpired, so that one statement's
    /// snapshot decides. No device row is locked, so a revocation never waits for a claim.
    pub async fn take_key_package(
        &self,
        conn: &mut sqlx::PgConnection,
        device_id: Id,
    ) -> Result<Option<Vec<u8>>, sqlx::Error> {
        let now = now_ms();
        // Each pass deletes one row, so the loop ends within the device's stored packages.
        for _ in 0..=MAX_STORED_KEY_PACKAGES {
            let one_time: Option<Vec<u8>> = sqlx::query_scalar(TAKE_ONE_TIME_SQL)
                .bind(device_id.as_i64())
                .bind(now)
                .fetch_optional(&mut *conn)
                .await?;
            match one_time {
                Some(bytes) if unexpired(&bytes, now) => return Ok(Some(bytes)),
                Some(_) => {} // expired or unreadable: deleted by the take, try the next
                None => break,
            }
        }
        let last: Option<Vec<u8>> = sqlx::query_scalar(LAST_RESORT_SQL)
            .bind(device_id.as_i64())
            .bind(now)
            .fetch_optional(conn)
            .await?;
        Ok(last.filter(|bytes| unexpired(bytes, now)))
    }

    /// Sets the public prefix of the media host, `http.public_media_prefix`, that the `blob_url`
    /// of a history transfer and a backup starts with. Set once; a second call is ignored. Until
    /// it is set the URL is the path the media host serves, `/m/` and the blob's relative path.
    pub fn set_public_media_prefix(&self, prefix: &str) {
        let _ = self.inner.media_prefix.set(prefix.to_owned());
    }

    /// Subscribes chat to device lifecycle: revocation, new certified devices and identity
    /// changes (sn-api wires it to sn-chat). Set once; a second call is ignored. The hook runs on
    /// a task of its own after the commit, so a dropped request does not skip it.
    pub fn set_on_device_change(
        &self,
        hook: Arc<dyn Fn(DeviceChange) -> sn_core::BoxFut<'static, ()> + Send + Sync>,
    ) {
        if self.inner.hook.set(hook).is_err() {
            tracing::warn!("the device change hook was set already; the new one is ignored");
        }
    }

    pub(crate) fn changed(&self, changes: Vec<DeviceChange>) {
        let Some(hook) = self.inner.hook.get() else {
            return;
        };
        for change in changes {
            tokio::spawn(hook(change));
        }
    }

    /// Closes at once with 4003 every socket that named one of these devices.
    /// Closes the sockets of sessions ended in a commit (DESIGN 4.10.1: 4002).
    pub(crate) fn close_sessions(&self, sessions: &[Id]) {
        for session in sessions {
            self.inner.hub.close_session(*session);
        }
    }

    pub(crate) fn close_sockets(&self, devices: &[Id]) {
        for device in devices {
            self.inner
                .hub
                .close_device(*device, sn_hub::CloseCode::FORBIDDEN_DEVICE);
        }
    }

    /// Step 1 of the purge (DESIGN 6.2): the user's devices with their key packages, history
    /// transfers and backup, and the identity, in one transaction that takes the user's row
    /// first and no other users row (DECISIONS Revision 28, 36). An unknown or already purged
    /// user is Ok and writes nothing. Sockets that named a device are closed after the commit.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let exists: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
                .bind(user_id.as_i64())
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            return Ok(());
        }
        sqlx::query("SELECT 1 FROM identities WHERE user_id = $1 FOR UPDATE")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM backups WHERE user_id = $1")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
        let devices: Vec<i64> = sqlx::query_scalar(
            "WITH gone AS (DELETE FROM devices WHERE id = ANY(ARRAY( \
               SELECT id FROM devices WHERE user_id = $1 ORDER BY id FOR UPDATE)) \
               RETURNING id, revoked_at) \
             SELECT id FROM gone WHERE revoked_at IS NULL ORDER BY id",
        )
        .bind(user_id.as_i64())
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM identities WHERE user_id = $1")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let devices: Vec<Id> = devices.into_iter().map(Id::from_i64).collect();
        self.close_sockets(&devices);
        Ok(())
    }

    /// The user's devices for an export: ids, names, states and dates, never a key or a
    /// certificate: `{"devices":[{"id","name","state","created_at","certified_at","revoked_at"}]}`.
    pub async fn export_user(&self, user_id: Id) -> Result<serde_json::Value, sqlx::Error> {
        let rows: Vec<StoredDevice> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = $1 ORDER BY id"
        )))
        .bind(user_id.as_i64())
        .fetch_all(&self.inner.pool)
        .await?;
        let devices: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                let view = own_view(row);
                serde_json::json!({
                    "id": view.id,
                    "name": view.name,
                    "state": view.state,
                    "created_at": view.created_at,
                    "certified_at": row.8.map(rfc3339),
                    "revoked_at": row.10.map(rfc3339),
                })
            })
            .collect();
        Ok(serde_json::json!({ "devices": devices }))
    }

    /// devices.gc: pending devices not certified within 24 hours.
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        gc::handlers(&self.inner.pool, &self.inner.media)
    }
}

/// Device $1 may be served at $2 (ms): certified, not revoked, at its user's current identity
/// seq, with a certificate not yet expired. An uncorrelated subquery, so the `FOR UPDATE` beside
/// it locks only the key package row.
macro_rules! live_device {
    () => {
        "EXISTS (SELECT 1 FROM devices d JOIN identities i \
           ON i.user_id = d.user_id AND i.seq = d.identity_seq \
           WHERE d.id = $1 AND d.revoked_at IS NULL AND d.certified_at IS NOT NULL \
             AND d.expires_at_ms >= $2)"
    };
}

/// Whether a stored package's lifetime still holds at `now_ms`; an unreadable one does not. The
/// upload checked it, so this guards rows written before a clock change or behind the server.
fn unexpired(package: &[u8], now_ms: i64) -> bool {
    let now_s = u64::try_from(now_ms / 1000).unwrap_or(0);
    parse_key_package_head(package).is_ok_and(|head| now_s <= head.not_after)
}

/// The oldest one-time package of a live device not held by another claim, deleted.
const TAKE_ONE_TIME_SQL: &str = concat!(
    "WITH one AS (SELECT id FROM key_packages \
       WHERE device_id = $1 AND NOT last_resort AND ",
    live_device!(),
    " ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED) \
     DELETE FROM key_packages k USING one WHERE k.id = one.id RETURNING k.key_package"
);

/// The last-resort package of a live device, kept.
const LAST_RESORT_SQL: &str = concat!(
    "SELECT key_package FROM key_packages WHERE device_id = $1 AND last_resort AND ",
    live_device!()
);

/// `Devices::owned_active` on the caller's connection, so a route checks the device under the
/// locks its transaction holds.
pub(crate) async fn owned_active_on(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
    device_id: Id,
) -> Result<DeviceRow, ApiError> {
    let now = now_ms();
    let row: Option<CertifiedRow> = sqlx::query_as(
        "SELECT d.signature_key, d.certificate, d.issued_at_ms, d.expires_at_ms, i.identity_key \
         FROM devices d JOIN identities i ON i.user_id = d.user_id AND i.seq = d.identity_seq \
         WHERE d.id = $1 AND d.user_id = $2 AND d.certified_at IS NOT NULL \
           AND d.revoked_at IS NULL AND d.expires_at_ms >= $3",
    )
    .bind(device_id.as_i64())
    .bind(user_id.as_i64())
    .bind(now)
    .fetch_optional(conn)
    .await
    .map_err(db("reading a device"))?;
    let Some((signature_key, certificate, issued, expires, identity_key)) = row else {
        return Err(not_found());
    };
    let (Some(signature_key), Some(certificate), Some(identity_key)) = (
        fixed::<32>(&signature_key),
        fixed::<64>(&certificate),
        fixed::<32>(&identity_key),
    ) else {
        return Err(not_found());
    };
    if !certificate_serves(
        &identity_key,
        user_id,
        device_id,
        &signature_key,
        issued,
        expires,
        &certificate,
        now,
    ) {
        return Err(not_found());
    }
    Ok(DeviceRow {
        id: device_id,
        user_id,
        signature_key,
        certified: true,
        revoked: false,
    })
}

/// The reads of `Devices::directory` on the caller's connection: the identity, then the devices
/// it may list, each checked by the serving rule.
pub(crate) async fn directory_on(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
) -> Result<Option<Directory>, sqlx::Error> {
    type IdentityRead = (
        Vec<u8>,
        i64,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        bool,
        Option<Timestamp>,
    );
    let identity: Option<IdentityRead> = sqlx::query_as(
        "SELECT identity_key, seq, prev_identity_key, rotation_signature, rotation_due, reset_at \
         FROM identities WHERE user_id = $1",
    )
    .bind(user_id.as_i64())
    .fetch_optional(&mut *conn)
    .await?;
    let Some((key, seq, prev, signature, rotation_due, reset_at)) = identity else {
        return Ok(None);
    };
    let now = now_ms();
    let rows: Vec<ListedRow> = sqlx::query_as(
        "SELECT id, signature_key, certificate, issued_at_ms, expires_at_ms FROM devices \
         WHERE user_id = $1 AND revoked_at IS NULL AND certified_at IS NOT NULL \
           AND identity_seq = $2 AND certificate IS NOT NULL AND issued_at_ms IS NOT NULL \
           AND expires_at_ms >= $3 \
         ORDER BY id",
    )
    .bind(user_id.as_i64())
    .bind(seq)
    .bind(now)
    .fetch_all(&mut *conn)
    .await?;
    let identity_key: [u8; 32] = fixed(&key).ok_or(sqlx::Error::RowNotFound)?;
    let mut devices = Vec::with_capacity(rows.len());
    for (id, signature_key, certificate, issued, expires) in rows {
        let device_id = Id::from_i64(id);
        let checked = match (fixed::<32>(&signature_key), fixed::<64>(&certificate)) {
            (Some(sk), Some(cert)) => certificate_serves(
                &identity_key,
                user_id,
                device_id,
                &sk,
                issued,
                expires,
                &cert,
                now,
            ),
            _ => false,
        };
        if !checked {
            tracing::warn!(
                user_id = %user_id,
                device_id = %device_id,
                "a stored device certificate does not verify; left out of the directory"
            );
            continue;
        }
        devices.push(PublicDevice {
            id: device_id,
            signature_key: b64(&signature_key),
            certificate: b64(&certificate),
            issued_at_ms: issued,
            expires_at_ms: expires,
        });
    }
    Ok(Some(Directory {
        user_id,
        identity_key: b64(&identity_key),
        identity_seq: seq,
        prev_identity_key: prev.as_deref().map(b64),
        rotation_signature: signature.as_deref().map(b64),
        rotation_due,
        identity_reset_at: reset_at.map(rfc3339),
        devices,
    }))
}

fn device_row(row: (i64, i64, Vec<u8>, bool, bool)) -> Result<DeviceRow, sqlx::Error> {
    Ok(DeviceRow {
        id: Id::from_i64(row.0),
        user_id: Id::from_i64(row.1),
        signature_key: fixed(&row.2).ok_or(sqlx::Error::RowNotFound)?,
        certified: row.3,
        revoked: row.4,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "unit tests fail loudly"
)]
mod tests {
    use super::*;

    /// Strict verification: a small order public key with the signature that every message
    /// satisfies under it, and a valid signature with S made non canonical (S + L), are refused,
    /// though the lax check of the same library accepts the first.
    #[test]
    fn verification_is_strict() {
        let message = b"sn-device-cert-v2 vector";
        let mut identity_point = [0u8; 32];
        identity_point[0] = 1;
        let mut trivial = [0u8; 64];
        trivial[0] = 1;
        let lax = VerifyingKey::from_bytes(&identity_point)
            .unwrap()
            .verify_strict(message, &Signature::from_bytes(&trivial));
        assert!(lax.is_err());
        assert!(
            ed25519_dalek::Verifier::verify(
                &VerifyingKey::from_bytes(&identity_point).unwrap(),
                message,
                &Signature::from_bytes(&trivial)
            )
            .is_ok(),
            "the vector must be one the lax check accepts"
        );
        assert!(!verify(&identity_point, message, &trivial));

        let signer = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let public = signer.verifying_key().to_bytes();
        let good = ed25519_dalek::Signer::sign(&signer, message).to_bytes();
        assert!(verify(&public, message, &good));
        // L = 2^252 + 27742317777372353535851937790883648493, little endian.
        const L: [u8; 32] = [
            0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9,
            0xde, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
        ];
        let mut high = good;
        let mut carry = 0u16;
        for (i, l) in L.iter().enumerate() {
            let sum = u16::from(high[32 + i]) + u16::from(*l) + carry;
            high[32 + i] = (sum & 0xff) as u8;
            carry = sum >> 8;
        }
        if carry == 0 {
            assert!(!verify(&public, message, &high), "S + L must be refused");
        }
    }

    /// The serving rule is sn-mls's acceptance rule at every edge: before the issue instant, at
    /// it, inside, at the expiry instant, after it, and for spans of 14 days and one more ms.
    #[test]
    fn serving_matches_sn_mls_at_every_edge() {
        let pair: serde_json::Value =
            serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
        let seed = STANDARD.decode(pair["seed"].as_str().unwrap()).unwrap();
        let key: [u8; 32] = STANDARD
            .decode(pair["public"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let device_key = [9u8; 32];
        let (user, device) = (Id::from_i64(1_000_001), Id::from_i64(2_000_002));
        let issued = 1_800_000_000_000_i64;
        for span in [0, DAY_MS, 14 * DAY_MS, 14 * DAY_MS + 1] {
            let expires = issued + span;
            // sn-mls refuses to sign a span it would not accept; sign the bytes directly then.
            let message = certificate_message(user, device, &device_key, issued, expires);
            let signer = ed25519_dalek::SigningKey::from_bytes(&seed.clone().try_into().unwrap());
            let cert = ed25519_dalek::Signer::sign(&signer, &message).to_bytes();
            for now in [
                issued - 1,
                issued,
                issued + 1,
                expires - 1,
                expires,
                expires + 1,
            ] {
                let theirs = sn_mls::verify_device_certificate(
                    &key,
                    &user.to_string(),
                    &device.to_string(),
                    &device_key,
                    issued,
                    expires,
                    &cert,
                    now,
                );
                let ours = certificate_serves(
                    &key,
                    user,
                    device,
                    &device_key,
                    issued,
                    expires,
                    &cert,
                    now,
                );
                assert_eq!(ours, theirs, "span {span}, now - issued {}", now - issued);
            }
        }
    }
}
