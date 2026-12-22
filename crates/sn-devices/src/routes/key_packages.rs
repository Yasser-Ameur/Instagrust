//! The key package routes of DESIGN 4.10.5: a device uploads its own packages from the session
//! bound to it, its owner reads how many are left, and another user claims one package per
//! active device to add the user to a conversation while the devices are offline.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, RateAction, RateKey, RateLimiter};

use super::{check_rate, conflict, invalid, path_id};
use crate::keypackages::MAX_KEY_PACKAGE_BYTES;
use crate::{Devices, KeyPackageHead, b64, db, directory_on, not_found, owned_active_on};

/// One-time packages one upload carries at most (DESIGN 4.4.3).
const MAX_PER_UPLOAD: usize = 100;
/// One-time packages a device holds at most: twice the 100 a client keeps, so a refill racing
/// another still fits, and a device cannot fill the table.
const MAX_STORED: i64 = crate::MAX_STORED_KEY_PACKAGES;
/// The base64 of the largest package, checked before decoding.
const MAX_PACKAGE_B64: usize = MAX_KEY_PACKAGE_BYTES.div_ceil(3) * 4;
/// How far ahead of the server's clock a package's lifetime may start (a device clock running
/// fast); its end gets no allowance.
const LIFETIME_SKEW_S: u64 = 5 * 60;
/// How long a one-time package's lifetime must still run at upload: a day past the 60 days
/// `devices.gc` keeps it, so a stored one-time package is deleted before it expires.
const ONE_TIME_MIN_LIFETIME_S: u64 = (crate::KEY_PACKAGE_DAYS.unsigned_abs() + 1) * 24 * 60 * 60;
/// MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519, the only suite sn-mls speaks.
const CIPHER_SUITE: u16 = 0x0001;

/// Every package refusal answers this one body, whatever failed: the bytes, the suite, the key,
/// the credential or the lifetime.
fn package_refused() -> ApiError {
    invalid("a key package does not belong to this device")
}

/// Decodes and reads one package without the database: its bytes and head.
fn read_package(text: &str) -> Result<(Vec<u8>, KeyPackageHead), ApiError> {
    if text.len() > MAX_PACKAGE_B64 {
        return Err(package_refused());
    }
    let bytes = STANDARD.decode(text).map_err(|_| package_refused())?;
    let head = crate::parse_key_package_head(&bytes).map_err(|_| package_refused())?;
    Ok((bytes, head))
}

/// The package names the device: the suite, the device's signature key, the credential identity
/// `<user_id>:<device_id>`, and a lifetime that holds now and runs at least until `until`.
fn belongs(
    head: &KeyPackageHead,
    signature_key: &[u8; 32],
    identity: &[u8],
    now_s: u64,
    until: u64,
) -> bool {
    head.cipher_suite == CIPHER_SUITE
        && head.signature_key == signature_key
        && head.identity == identity
        && head.not_before <= now_s.saturating_add(LIFETIME_SKEW_S)
        && now_s.max(until) <= head.not_after
}

// POST /devices/{device_id}/key-packages

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UploadBody {
    key_packages: Vec<String>,
    last_resort: Option<String>,
}

/// Only an active device with an unexpired certificate uploads, from the session bound to it
/// (DECISIONS Revision 43): 404 otherwise. Every package must name the device, or nothing is
/// stored. The last-resort package replaces the one stored.
pub(super) async fn upload(
    State(devices): State<Devices>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(device_id): Path<String>,
    Json(body): Json<UploadBody>,
) -> Result<StatusCode, ApiError> {
    let device_id = path_id(&device_id)?;
    if body.key_packages.len() > MAX_PER_UPLOAD {
        return Err(invalid("key_packages holds at most 100 packages"));
    }
    if body.key_packages.is_empty() && body.last_resort.is_none() {
        return Err(invalid("there is no key package to store"));
    }
    let one_time = body
        .key_packages
        .iter()
        .map(|p| read_package(p))
        .collect::<Result<Vec<_>, _>>()?;
    let last_resort = body.last_resort.as_deref().map(read_package).transpose()?;
    check_rate(&devices, &limiter, &user)?;
    let identity = format!("{}:{}", user.user_id, device_id).into_bytes();
    let now_s = u64::try_from(crate::now_ms() / 1000).unwrap_or(0);
    let accounts = devices.inner.accounts.clone();
    in_transaction!(devices, |tx| {
        // The user's row first (Revision 28): every write to the user's devices takes it, so
        // the stored count below holds until the commit.
        accounts.lock_live_session(&mut tx, &user).await?;
        if accounts.bound_device(&mut tx, &user).await? != Some(device_id) {
            return Err(not_found());
        }
        let device = owned_active_on(&mut tx, user.user_id, device_id).await?;
        let one_time_until = now_s.saturating_add(ONE_TIME_MIN_LIFETIME_S);
        let heads = (one_time.iter().map(|(_, h)| (h, one_time_until)))
            .chain(last_resort.iter().map(|(_, h)| (h, now_s)));
        for (head, until) in heads {
            if !belongs(head, &device.signature_key, &identity, now_s, until) {
                return Err(package_refused());
            }
        }
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM key_packages WHERE device_id = $1 AND NOT last_resort",
        )
        .bind(device_id.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(db("counting key packages"))?;
        let adding = i64::try_from(one_time.len()).unwrap_or(i64::MAX);
        if stored.saturating_add(adding) > MAX_STORED {
            return Err(conflict("the device holds its most one-time key packages")
                .with_extra(serde_json::json!({ "limit": "key_packages", "stored": stored })));
        }
        if !one_time.is_empty() {
            let ids = (0..one_time.len())
                .map(|_| devices.inner.ids.next_id().map(Id::as_i64))
                .collect::<Result<Vec<i64>, _>>()
                .map_err(ApiError::from)?;
            let bytes: Vec<&[u8]> = one_time.iter().map(|(b, _)| b.as_slice()).collect();
            sqlx::query(
                "INSERT INTO key_packages (id, device_id, key_package, last_resort) \
                 SELECT id, $2, key_package, false FROM unnest($1::bigint[], $3::bytea[]) \
                 AS t(id, key_package)",
            )
            .bind(&ids)
            .bind(device_id.as_i64())
            .bind(&bytes)
            .execute(&mut *tx)
            .await
            .map_err(db("storing key packages"))?;
        }
        if let Some((bytes, _)) = &last_resort {
            let id = devices.inner.ids.next_id().map_err(ApiError::from)?;
            sqlx::query(
                "INSERT INTO key_packages (id, device_id, key_package, last_resort) \
                 VALUES ($1, $2, $3, true) ON CONFLICT (device_id) WHERE last_resort \
                 DO UPDATE SET key_package = EXCLUDED.key_package, created_at = now()",
            )
            .bind(id.as_i64())
            .bind(device_id.as_i64())
            .bind(bytes.as_slice())
            .execute(&mut *tx)
            .await
            .map_err(db("storing the last-resort key package"))?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

// GET /devices/{device_id}/key-packages/count

#[derive(serde::Serialize)]
pub(super) struct CountView {
    one_time: i64,
    has_last_resort: bool,
}

/// The owner's count of an active device's packages; any session of the user may read it.
pub(super) async fn count(
    State(devices): State<Devices>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(device_id): Path<String>,
) -> Result<Json<CountView>, ApiError> {
    let device_id = path_id(&device_id)?;
    check_rate(&devices, &limiter, &user)?;
    devices.owned_active(user.user_id, device_id).await?;
    let (one_time, has_last_resort): (i64, bool) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE NOT last_resort), coalesce(bool_or(last_resort), false) \
         FROM key_packages WHERE device_id = $1",
    )
    .bind(device_id.as_i64())
    .fetch_one(&devices.inner.pool)
    .await
    .map_err(db("counting key packages"))?;
    Ok(Json(CountView {
        one_time,
        has_last_resort,
    }))
}

// POST /users/{user_id}/key-packages/claim

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClaimBody {}

#[derive(serde::Serialize)]
pub(super) struct ClaimedPackage {
    device_id: Id,
    key_package: String,
}

#[derive(serde::Serialize)]
pub(super) struct ClaimView {
    directory: crate::Directory,
    packages: Vec<ClaimedPackage>,
}

/// Whether the claim may go on, read in one statement whose every read is made for every claim:
/// the target active, the caller active, a block either way, a follow either way, the target a
/// minor, the caller new or restricted (the inputs of `Graph::may_message`, whose rule
/// `gate_admits` applies; `claim_gate_matches_may_message` compares the two), and whether the
/// target has a device the directory may list: certified, not revoked, at the current identity
/// seq of an identity that exists, unexpired at $3 (ms). So an unknown, inactive, blocking,
/// blocked or refused target, and one with no identity or no device, costs the same statement and
/// answers the same 404 (THREAT-MODEL T61, as the directory, DECISIONS Revision 43).
const CLAIM_GATE_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM users WHERE id = $2 AND state = 0), \
     EXISTS (SELECT 1 FROM users WHERE id = $1 AND state = 0), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1), \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2), \
     EXISTS (SELECT 1 FROM follows WHERE follower_id = $2 AND followee_id = $1), \
     EXISTS (SELECT 1 FROM users WHERE id = $2 \
             AND adult_from > (now() AT TIME ZONE 'UTC')::date), \
     EXISTS (SELECT 1 FROM users WHERE id = $1 \
             AND (restricted OR created_at > now() - interval '24 hours')), \
     EXISTS (SELECT 1 FROM devices d JOIN identities i \
               ON i.user_id = d.user_id AND i.seq = d.identity_seq \
             WHERE d.user_id = $2 AND d.revoked_at IS NULL AND d.certified_at IS NOT NULL \
               AND d.expires_at_ms >= $3)";

type GateRow = (bool, bool, bool, bool, bool, bool, bool, bool, bool);

/// The rule of `Graph::may_message` (DESIGN 4.10.8) on the claim's row, Denied as false, and a
/// device to list. A claim of one's own user (for one's other devices) needs only the user
/// active with a device.
fn gate_admits(row: GateRow, own: bool) -> bool {
    let (target_active, caller_active, blocks, blocked, follows, followed, minor, limited, listed) =
        row;
    if own {
        return target_active && listed;
    }
    listed
        && target_active
        && caller_active
        && !blocks
        && !blocked
        && !(minor && !followed)
        && ((follows && followed) || !limited)
}

/// One package per device the target's directory lists, each taken with
/// `Devices::take_key_package`, whose statement checks the device is still live. The gate, the
/// directory read and the takes run in one transaction, the gate first, and lock no device row,
/// so a revocation, rotation or reset never waits for a claim, and a claim that starts after one
/// answered sees it. Every refusal ends at the gate: BEGIN, the gate, ROLLBACK. A claim of one's
/// own user leaves out the session's own device.
pub(super) async fn claim(
    State(devices): State<Devices>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(_body): Json<ClaimBody>,
) -> Result<Json<ClaimView>, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "no such user");
    let target = target.parse::<Id>().map_err(|_| missing())?;
    // The caller's rule, then the pair's (caller, target), before any lookup, so every refusal
    // class spends both alike; the pair's bounds how fast one account empties one user's stock.
    for key in [
        RateKey::User(user.user_id),
        RateKey::Pair(user.user_id, target),
    ] {
        limiter
            .check(RateAction::KeyPackageClaim, &key)
            .map_err(|e| {
                devices.inner.claim_limited.inc();
                e.with_extra(serde_json::json!({ "limit": "rate" }))
            })?;
    }
    let own = target == user.user_id;
    let accounts = devices.inner.accounts.clone();
    let (directory, packages) = in_transaction!(devices, |tx| {
        let gate: GateRow = sqlx::query_as(CLAIM_GATE_SQL)
            .bind(user.user_id.as_i64())
            .bind(target.as_i64())
            .bind(crate::now_ms())
            .fetch_one(&mut *tx)
            .await
            .map_err(db("reading a user"))?;
        if !gate_admits(gate, own) {
            return Err(missing());
        }
        let directory = directory_on(&mut tx, target)
            .await
            .map_err(db("reading a directory"))?
            .ok_or_else(missing)?;
        let skip = if own {
            accounts.bound_device(&mut tx, &user).await?
        } else {
            None
        };
        let mut packages = Vec::with_capacity(directory.devices.len());
        for device in directory.devices.iter().filter(|d| Some(d.id) != skip) {
            let taken = devices
                .take_key_package(&mut tx, device.id)
                .await
                .map_err(db("taking a key package"))?;
            if let Some(bytes) = taken {
                packages.push(ClaimedPackage {
                    device_id: device.id,
                    key_package: b64(&bytes),
                });
            }
        }
        Ok((directory, packages))
    })?;
    Ok(Json(ClaimView {
        directory,
        packages,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every combination of the gate's inputs: the gate admits exactly what `may_message`'s
    /// rule does not deny, for a target with a device to list, so the statement's refusals are
    /// the graph's and the missing directory's.
    #[test]
    fn gate_is_may_message_rule() {
        for bits in 0u16..512 {
            let b = |i: u16| bits & (1 << i) != 0;
            let row = (b(0), b(1), b(2), b(3), b(4), b(5), b(6), b(7), b(8));
            let (t_active, f_active, blocks, blocked, follows, followed, minor, limited, listed) =
                row;
            // sn-graph's may_message, transcribed (crates/sn-graph/src/lib.rs).
            let active = t_active && f_active;
            let denied = if !active || blocks || blocked || (minor && !followed) {
                true
            } else if follows && followed {
                false
            } else {
                limited
            };
            assert_eq!(gate_admits(row, false), !denied && listed, "{row:?}");
            assert_eq!(gate_admits(row, true), t_active && listed, "{row:?}");
        }
    }
}
