//! The relay of the short code comparison of a device link (DESIGN 4.10.9, Revision 77): A's
//! hello with its random value, B's reveal of its own. The server carries two public values and
//! compares nothing. Every write takes the user's row first, as every writer of the user's
//! devices does.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json};

use super::{decode, path_id};
use crate::{Devices, b64, db, not_found, owned_active_on};

/// Minutes a hello and its reveal stay readable. A person compares two screens and enters a
/// password in that time; past it the comparison is stopped and B makes a new code.
const MINUTES: i32 = 5;
/// Hellos a pending device takes in its life, and an account in an hour.
const HELLOS_PER_DEVICE: i32 = 5;
const HELLOS_PER_ACCOUNT_HOUR: i64 = 10;
/// Hellos the source may take back for one pending device in its life.
const REFUNDS_PER_DEVICE: i32 = 3;
const NONCE_BYTES: usize = 16;

fn not_the_source() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "the source is not an active device of this user",
    )
}

/// The caller's device that is not revoked, as its signature key.
async fn live_key(
    tx: &mut sqlx::PgConnection,
    user: Id,
    device: Id,
    pending_only: bool,
) -> Result<Vec<u8>, ApiError> {
    let key: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT signature_key FROM devices WHERE id = $1 AND user_id = $2 \
           AND revoked_at IS NULL AND (certified_at IS NULL OR NOT $3)",
    )
    .bind(device.as_i64())
    .bind(user.as_i64())
    .bind(pending_only)
    .fetch_optional(tx)
    .await
    .map_err(db("reading a device"))?;
    key.ok_or_else(not_found)
}

// PUT /devices/{device_id}/link-hello

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct HelloBody {
    source_device_id: Id,
    nonce_a: String,
    /// The commitment of the code B shows, so a hello made for an earlier code is told apart.
    c: String,
}

/// From the session bound to an active device of the caller, naming a pending device of the
/// caller as the target. A later hello replaces the earlier one. Once B revealed, only the source
/// of the stored hello may replace it (a closed tab, a second window: B then sees the row change
/// and shows a new code); a hello from any other device is refused (409) until the row expires or
/// B made a new code, so no other certified device can wipe the value B revealed. A pending
/// device takes five hellos in its life and an account ten an hour (429), unless the source gives
/// one back by choosing another code (DELETE), so a stolen session cannot keep a link waiting for
/// ever and an honest retry does not use the device up.
pub(in crate::routes) async fn put_hello(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(body): Json<HelloBody>,
) -> Result<StatusCode, ApiError> {
    let target = path_id(&target)?;
    let nonce: [u8; NONCE_BYTES] = decode("nonce_a", &body.nonce_a)?;
    let commitment: [u8; NONCE_BYTES] = decode("c", &body.c)?;
    let accounts = devices.inner.accounts.clone();
    in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        live_key(&mut tx, user.user_id, target, true).await?;
        if body.source_device_id == target
            || owned_active_on(&mut tx, user.user_id, body.source_device_id)
                .await
                .is_err()
            || accounts.bound_device(&mut tx, &user).await? != Some(body.source_device_id)
        {
            return Err(not_the_source());
        }
        let stored: Option<(bool, i64)> = sqlx::query_as(
            "SELECT nonce_b IS NOT NULL, source_device_id FROM link_sas \
             WHERE target_device_id = $1 AND expires_at > now() FOR UPDATE",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a link hello"))?;
        if matches!(stored, Some((true, source)) if source != body.source_device_id.as_i64()) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "a value was already revealed for this code",
            ));
        }
        let (device_hellos, account_hellos, wait): (i32, i64, Option<i64>) = sqlx::query_as(
            "SELECT (SELECT link_hellos FROM devices WHERE id = $1), \
                    (SELECT count(*) FROM link_hello_log \
                     WHERE user_id = $2 AND at > now() - interval '1 hour'), \
                    (SELECT ceil(extract(epoch FROM min(at) + interval '1 hour' - now()))::bigint \
                     FROM link_hello_log WHERE user_id = $2 AND at > now() - interval '1 hour')",
        )
        .bind(target.as_i64())
        .bind(user.user_id.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(db("counting link hellos"))?;
        // The account's limit is checked first and has its own reason: only waiting ends it, and
        // removing the new device (which costs a key change) would not, so a device that is at its
        // own limit too is told to wait. The wait is the time until the oldest counted hello leaves
        // the hour.
        if account_hellos >= HELLOS_PER_ACCOUNT_HOUR {
            let mut err = ApiError::new(ErrorCode::RateLimited, "too many link comparisons")
                .with_extra(serde_json::json!({ "reason": "link_hellos_account" }));
            err.retry_after_s = Some(u32::try_from(wait.unwrap_or(1).max(1)).unwrap_or(3600));
            return Err(err);
        }
        if device_hellos >= HELLOS_PER_DEVICE {
            // Only a new device lifts this limit, so no wait is named.
            return Err(
                ApiError::new(ErrorCode::RateLimited, "too many link comparisons")
                    .without_retry_after()
                    .with_extra(serde_json::json!({ "reason": "link_hellos" })),
            );
        }
        sqlx::query("UPDATE devices SET link_hellos = link_hellos + 1 WHERE id = $1")
            .bind(target.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("counting a link hello"))?;
        sqlx::query("INSERT INTO link_hello_log (user_id) VALUES ($1)")
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("logging a link hello"))?;
        sqlx::query(
            "INSERT INTO link_sas \
               (target_device_id, source_device_id, nonce_a, commitment, nonce_b, expires_at) \
             VALUES ($1, $2, $3, $5, NULL, now() + make_interval(mins => $4)) \
             ON CONFLICT (target_device_id) DO UPDATE SET \
               source_device_id = EXCLUDED.source_device_id, nonce_a = EXCLUDED.nonce_a, \
               commitment = EXCLUDED.commitment, nonce_b = NULL, expires_at = EXCLUDED.expires_at",
        )
        .bind(target.as_i64())
        .bind(body.source_device_id.as_i64())
        .bind(nonce.as_slice())
        .bind(MINUTES)
        .bind(commitment.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(db("storing a link hello"))?;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

// DELETE /devices/{device_id}/link-hello

/// From the session bound to the target: B makes a new code, which clears the hello and its
/// reveal, and nothing is given back. From the session bound to the source of the stored hello: A
/// chooses another code, which clears the row and, while the row is live and holds no reveal, gives
/// the hello back (at most three times for the device), in the device's count and in the account's
/// hour. Nothing to clear is the same answer for B; for any other session, and
/// for A with no row of its own, it answers as for an unknown device.
pub(in crate::routes) async fn delete_hello(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<StatusCode, ApiError> {
    let target = path_id(&target)?;
    let accounts = devices.inner.accounts.clone();
    in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        live_key(&mut tx, user.user_id, target, false).await?;
        let bound = accounts.bound_device(&mut tx, &user).await?;
        if bound == Some(target) {
            sqlx::query("DELETE FROM link_sas WHERE target_device_id = $1")
                .bind(target.as_i64())
                .execute(&mut *tx)
                .await
                .map_err(db("clearing a link hello"))?;
            return Ok(());
        }
        let row: Option<(i64, bool)> = sqlx::query_as(
            "SELECT source_device_id, expires_at > now() AND nonce_b IS NULL FROM link_sas \
             WHERE target_device_id = $1 FOR UPDATE",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a link hello"))?;
        let Some((source, refundable)) = row else {
            return Err(not_found());
        };
        if bound.map(Id::as_i64) != Some(source) {
            return Err(not_found());
        }
        sqlx::query("DELETE FROM link_sas WHERE target_device_id = $1")
            .bind(target.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("clearing a link hello"))?;
        // A hello is given back only while its row is live and holds no reveal, and at most
        // three times for a pending device: a session that is not the person's cannot spend the
        // limits again and again, nor undo the count of a comparison that went as far as digits.
        if !refundable {
            return Ok(());
        }
        let given = sqlx::query(
            "UPDATE devices SET link_hellos = greatest(link_hellos - 1, 0), \
               link_refunds = link_refunds + 1 \
             WHERE id = $1 AND link_refunds < $2",
        )
        .bind(target.as_i64())
        .bind(REFUNDS_PER_DEVICE)
        .execute(&mut *tx)
        .await
        .map_err(db("giving back a link hello"))?
        .rows_affected();
        if given == 0 {
            return Ok(());
        }
        sqlx::query(
            "DELETE FROM link_hello_log WHERE ctid = ( \
               SELECT ctid FROM link_hello_log WHERE user_id = $1 ORDER BY at DESC LIMIT 1)",
        )
        .bind(user.user_id.as_i64())
        .execute(&mut *tx)
        .await
        .map_err(db("giving back a link hello"))?;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

// GET /devices/{device_id}/link-hello

/// source device, its signature key, `nonce_a`, the commitment of the code it was made for.
type StoredHello = (i64, Vec<u8>, Vec<u8>, Vec<u8>);

#[derive(Serialize)]
pub(in crate::routes) struct HelloView {
    source_device_id: Id,
    source_signature_key: String,
    nonce_a: String,
    c: String,
}

/// To the session bound to the target; anyone else, and nothing stored, answer alike.
pub(in crate::routes) async fn get_hello(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<Json<HelloView>, ApiError> {
    let target = path_id(&target)?;
    let accounts = devices.inner.accounts.clone();
    let view = in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        live_key(&mut tx, user.user_id, target, false).await?;
        if accounts.bound_device(&mut tx, &user).await? != Some(target) {
            return Err(not_found());
        }
        let row: Option<StoredHello> = sqlx::query_as(
            "SELECT s.source_device_id, d.signature_key, s.nonce_a, s.commitment FROM link_sas s \
             JOIN devices d ON d.id = s.source_device_id \
             WHERE s.target_device_id = $1 AND s.expires_at > now() AND d.revoked_at IS NULL",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a link hello"))?;
        let (source, key, nonce, commitment) = row.ok_or_else(not_found)?;
        Ok(HelloView {
            source_device_id: Id::from_i64(source),
            source_signature_key: b64(&key),
            nonce_a: b64(&nonce),
            c: b64(&commitment),
        })
    })?;
    Ok(Json(view))
}

// PUT /devices/{device_id}/link-reveal

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct RevealBody {
    nonce_b: String,
    /// The `nonce_a` of the hello B computed its digits from: a reveal for a hello that was
    /// replaced meanwhile is refused, or the source would compute different digits from B's.
    nonce_a: String,
}

/// From the session bound to the target, after a hello, naming the hello it answers: the first
/// value is kept, the same value again is a retry, another is a conflict, and so is a reveal for
/// a hello that is no longer the stored one.
pub(in crate::routes) async fn put_reveal(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(body): Json<RevealBody>,
) -> Result<StatusCode, ApiError> {
    let target = path_id(&target)?;
    let nonce: [u8; NONCE_BYTES] = decode("nonce_b", &body.nonce_b)?;
    let answers: [u8; NONCE_BYTES] = decode("nonce_a", &body.nonce_a)?;
    let accounts = devices.inner.accounts.clone();
    in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        live_key(&mut tx, user.user_id, target, false).await?;
        if accounts.bound_device(&mut tx, &user).await? != Some(target) {
            return Err(not_found());
        }
        let row: Option<(Vec<u8>, Option<Vec<u8>>)> = sqlx::query_as(
            "SELECT nonce_a, nonce_b FROM link_sas \
             WHERE target_device_id = $1 AND expires_at > now() FOR UPDATE",
        )
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a link hello"))?;
        let row = match row {
            Some((held_a, held_b)) if held_a.as_slice() == answers.as_slice() => Some(held_b),
            Some(_) => {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "the hello changed since it was read",
                ));
            }
            None => None,
        };
        match row {
            None => return Err(not_found()),
            Some(Some(held)) if held.as_slice() == nonce.as_slice() => return Ok(()),
            Some(Some(_)) => {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "a value was already revealed",
                ));
            }
            Some(None) => {}
        }
        sqlx::query("UPDATE link_sas SET nonce_b = $2 WHERE target_device_id = $1")
            .bind(target.as_i64())
            .bind(nonce.as_slice())
            .execute(&mut *tx)
            .await
            .map_err(db("storing a link reveal"))?;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

// GET /devices/{device_id}/link-reveal

#[derive(Serialize)]
pub(in crate::routes) struct RevealView {
    /// The hello the row holds, so the source sees at once when another window replaced its own.
    nonce_a: String,
    /// Null while B has not revealed.
    nonce_b: Option<String>,
}

/// To the session bound to the source of the hello: 200 while the hello stands, with the value
/// once B revealed it and null before; 404 when there is no hello of this session (B made a new
/// code, the row expired or another device replaced it), which the source reads as an ended
/// comparison.
pub(in crate::routes) async fn get_reveal(
    State(devices): State<Devices>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<Json<RevealView>, ApiError> {
    let target = path_id(&target)?;
    let accounts = devices.inner.accounts.clone();
    let view = in_transaction!(devices, |tx| {
        accounts.lock_live_session(&mut tx, &user).await?;
        let bound = accounts.bound_device(&mut tx, &user).await?;
        let row: Option<(i64, Vec<u8>, Option<Vec<u8>>)> = sqlx::query_as(
            "SELECT s.source_device_id, s.nonce_a, s.nonce_b FROM link_sas s \
             JOIN devices t ON t.id = s.target_device_id \
             WHERE s.target_device_id = $1 AND t.user_id = $2 AND s.expires_at > now()",
        )
        .bind(target.as_i64())
        .bind(user.user_id.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a link reveal"))?;
        match row {
            Some((source, nonce_a, nonce_b)) if bound == Some(Id::from_i64(source)) => {
                Ok(RevealView {
                    nonce_a: b64(&nonce_a),
                    nonce_b: nonce_b.map(|n| b64(&n)),
                })
            }
            _ => Err(not_found()),
        }
    })?;
    Ok(Json(view))
}
