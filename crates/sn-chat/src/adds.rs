//! What a device reads and does to join a group: the welcomes waiting for it, the pending adds it
//! may claim, the claim itself and the rejoin (DESIGN 4.10.4, 4.10.5, ADR-55).
//!
//! Every route here answers a conversation or device that is not the caller's as one that does not
//! exist, with the one body of `messaging::missing`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sn_core::{ApiError, ErrorCode, Id};

use crate::messaging::{blocked_direct, direct_blocked, in_tx, missing};
use crate::pending::{all_active, device_is_live, insert_pending_adds, lock_users};
use crate::{ACCEPTED, Chat, db};

/// The welcomes one read returns, and the pending adds.
const WELCOME_LIMIT: i64 = 50;
const ADD_LIMIT: i64 = 200;

/// How long a claim through the route holds an add (ADR-55).
const CLAIM_SECONDS: f64 = 60.0;

/// The key packages one pending add may take in its life (DECISIONS Revision 56).
const MAX_CLAIMS: i16 = 2;

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// The caller's own live device, else a device that does not exist.
async fn own_device(chat: &Chat, caller: Id, device: Id) -> Result<(), ApiError> {
    chat.inner
        .devices
        .owned_active(caller, device)
        .await
        .map(|_| ())
        .map_err(|_| missing())
}

/// `GET /devices/{id}/welcomes`: the welcomes waiting for the device, oldest first, each with the
/// group id, the epoch it is for, the roster at that epoch and the devices that commit added, all
/// as the server recorded them when it accepted the commit. A welcome of a conversation the user
/// has left, or of a group the conversation has since replaced, is not listed.
pub(crate) async fn welcomes(chat: &Chat, caller: Id, device: Id) -> Result<Value, ApiError> {
    own_device(chat, caller, device).await?;
    type Row = (i64, i64, i64, Vec<u8>, Vec<u8>, i64, String, String);
    let rows: Vec<Row> = sqlx::query_as(concat!(
        "SELECT w.id, w.conversation_id, w.commit_seq, w.body, w.group_id, w.epoch, \
                w.roster::text, w.added::text \
         FROM chat_welcomes w \
         JOIN conversations c ON c.id = w.conversation_id AND c.group_id = w.group_id \
         JOIN conversation_members m ON m.conversation_id = w.conversation_id \
            AND m.user_id = $1 AND m.state IN (0, 1) \
         JOIN conversation_devices cd ON cd.conversation_id = w.conversation_id \
            AND cd.device_id = w.device_id \
         WHERE w.device_id = $2 AND NOT ",
        direct_blocked!("w.conversation_id", "$1"),
        " ORDER BY w.id LIMIT $3"
    ))
    .bind(caller.as_i64())
    .bind(device.as_i64())
    .bind(WELCOME_LIMIT)
    .fetch_all(&chat.inner.pool)
    .await
    .map_err(db("reading welcomes"))?;
    let items = rows
        .into_iter()
        .map(
            |(id, conversation, seq, body, group, epoch, roster, added)| {
                json!({
                    "id": Id::from_i64(id),
                    "conversation_id": Id::from_i64(conversation),
                    "commit_seq": seq,
                    "welcome": STANDARD.encode(body),
                    "group_id": STANDARD.encode(group),
                    "epoch": epoch,
                    "roster": serde_json::from_str::<Value>(&roster).unwrap_or(Value::Null),
                    "added": serde_json::from_str::<Value>(&added).unwrap_or(Value::Null),
                })
            },
        )
        .collect();
    Ok(Value::Array(items))
}

/// `DELETE /devices/{id}/welcomes/{wid}`: the device is done with a welcome. Once.
pub(crate) async fn delete_welcome(
    chat: &Chat,
    caller: Id,
    device: Id,
    welcome: Id,
) -> Result<(), ApiError> {
    own_device(chat, caller, device).await?;
    let me = caller.as_i64();
    in_tx(chat, async |tx| {
        let locked = lock_users(tx, &[me]).await?;
        all_active(&locked, &[me])?;
        let gone = sqlx::query("DELETE FROM chat_welcomes WHERE id = $1 AND device_id = $2")
            .bind(welcome.as_i64())
            .bind(device.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("deleting a welcome"))?
            .rows_affected();
        if gone == 0 {
            return Err(missing());
        }
        Ok(())
    })
    .await
}

/// `GET /devices/{id}/pending-adds`: the devices that the caller's device may claim to add, in the
/// conversations where it is a leaf that may commit: the adds nobody holds, and the one it holds
/// itself, with `claimed_by` shown only when it is the device itself.
pub(crate) async fn listing(chat: &Chat, caller: Id, device: Id) -> Result<Value, ApiError> {
    own_device(chat, caller, device).await?;
    let rows: Vec<(i64, i64, i64, bool, Option<i64>)> = sqlx::query_as(concat!(
        "SELECT p.conversation_id, p.device_id, d.user_id, p.readd, \
                CASE WHEN p.claimed_by = $2 AND p.claimed_until > now() THEN p.claimed_by END \
         FROM pending_device_adds p \
         JOIN conversation_devices cd ON cd.conversation_id = p.conversation_id \
            AND cd.device_id = $2 AND NOT cd.stale \
         JOIN conversation_members m ON m.conversation_id = p.conversation_id \
            AND m.user_id = $1 AND m.state = $3 \
         JOIN devices d ON d.id = p.device_id \
         JOIN users du ON du.id = d.user_id AND du.state <> 2 \
         WHERE p.device_id <> $2 \
           AND (p.claimed_by IS NULL OR p.claimed_until <= now() OR p.claimed_by = $2) \
           AND NOT EXISTS (SELECT 1 FROM pending_removals r \
                           WHERE r.conversation_id = p.conversation_id AND r.device_id = $2) \
           AND NOT ",
        direct_blocked!("p.conversation_id", "$1"),
        " ORDER BY p.conversation_id, p.device_id LIMIT $4"
    ))
    .bind(caller.as_i64())
    .bind(device.as_i64())
    .bind(ACCEPTED)
    .bind(ADD_LIMIT)
    .fetch_all(&chat.inner.pool)
    .await
    .map_err(db("reading pending adds"))?;
    Ok(Value::Array(
        rows.into_iter()
            .map(|(conversation, added, user, readd, claimed_by)| {
                json!({
                    "conversation_id": Id::from_i64(conversation),
                    "device_id": Id::from_i64(added),
                    "user_id": Id::from_i64(user),
                    "readd": readd,
                    "claimed_by": claimed_by.map(Id::from_i64),
                })
            })
            .collect(),
    ))
}

/// `POST /conversations/{id}/pending-adds/{device}/claim`: the caller's `claimer` device takes
/// the add for 60 seconds and one key package of the device to add, and is answered with that
/// package, the directory of the device's user and whether it is a re-add. One claim at a time
/// holds an add; of two devices that claim together, one is answered 409. A package is spent
/// only by a claim that succeeds.
pub(crate) async fn claim(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    claimer: Id,
    target: Id,
) -> Result<Value, ApiError> {
    own_device(chat, caller, claimer).await?;
    let (me, cid) = (caller.as_i64(), conversation.as_i64());
    // Nothing about the target is read before the caller is known to be an accepted member, so
    // anyone else gets the one 404 whatever they name; the transaction checks again under locks.
    let member: Option<i16> = sqlx::query_scalar(
        "SELECT state FROM conversation_members WHERE conversation_id = $1 AND user_id = $2",
    )
    .bind(cid)
    .bind(me)
    .fetch_optional(&chat.inner.pool)
    .await
    .map_err(db("reading a membership"))?;
    if member != Some(ACCEPTED) {
        return Err(missing());
    }
    let target_user: Option<i64> = sqlx::query_scalar("SELECT user_id FROM devices WHERE id = $1")
        .bind(target.as_i64())
        .fetch_optional(&chat.inner.pool)
        .await
        .map_err(db("reading a device"))?;
    let Some(target_user) = target_user.filter(|_| target != claimer) else {
        return Err(missing());
    };
    let directory = chat
        .inner
        .devices
        .directory(Id::from_i64(target_user))
        .await
        .map_err(db("reading a directory"))?
        .filter(|d| d.devices.iter().any(|x| x.id == target))
        .ok_or_else(|| conflict("the device cannot be added now"))?;
    let mut users = vec![me, target_user];
    users.sort_unstable();
    users.dedup();
    let devices = chat.inner.devices.clone();
    let (package, readd) = in_tx(chat, async |tx| {
        let locked = lock_users(tx, &users).await?;
        let active = |id: i64| locked.iter().any(|u| u.id == id && u.active);
        if !active(me) {
            return Err(missing());
        }
        let state: Option<i16> = sqlx::query_scalar(
            "SELECT m.state FROM conversations c \
             JOIN conversation_members m ON m.conversation_id = c.id AND m.user_id = $2 \
             WHERE c.id = $1 FOR UPDATE OF c",
        )
        .bind(cid)
        .bind(me)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("locking a conversation"))?;
        if state != Some(ACCEPTED) || blocked_direct(tx, cid, me).await? {
            return Err(missing());
        }
        let can_commit: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_devices cd \
                WHERE cd.conversation_id = $1 AND cd.device_id = $2 AND NOT cd.stale \
                  AND NOT EXISTS (SELECT 1 FROM pending_removals r \
                                  WHERE r.conversation_id = cd.conversation_id \
                                    AND r.device_id = cd.device_id))",
        )
        .bind(cid)
        .bind(claimer.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(db("reading the roster"))?;
        if !can_commit || !device_is_live(tx, me, claimer.as_i64()).await? {
            return Err(missing());
        }
        let add: Option<(bool, bool, i16)> = sqlx::query_as(
            "SELECT readd, claimed_by IS NOT NULL AND claimed_until > now(), claims \
             FROM pending_device_adds WHERE conversation_id = $1 AND device_id = $2 FOR UPDATE",
        )
        .bind(cid)
        .bind(target.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading a pending add"))?;
        let Some((readd, held, claims)) = add else {
            return Err(missing());
        };
        if held {
            return Err(conflict("the add is held by a device"));
        }
        // An add whose claims ran out twice takes no third package: only a recreated add starts
        // again, so one account cannot drain a device's stock through one row.
        if claims >= MAX_CLAIMS {
            return Err(conflict("the add took its key packages already"));
        }
        if !active(target_user) || !device_is_live(tx, target_user, target.as_i64()).await? {
            return Err(conflict("the device cannot be added now"));
        }
        let package = devices
            .take_key_package(tx, target)
            .await
            .map_err(db("taking a key package"))?
            .ok_or_else(|| conflict("the device has no key package left"))?;
        sqlx::query(
            "UPDATE pending_device_adds SET claimed_by = $3, claims = claims + 1, \
                claimed_until = now() + make_interval(secs => $4) \
             WHERE conversation_id = $1 AND device_id = $2",
        )
        .bind(cid)
        .bind(target.as_i64())
        .bind(claimer.as_i64())
        .bind(CLAIM_SECONDS)
        .execute(&mut *tx)
        .await
        .map_err(db("claiming a pending add"))?;
        Ok((package, readd))
    })
    .await?;
    Ok(json!({
        "directory": directory,
        "key_package": STANDARD.encode(package),
        "readd": readd,
    }))
}

/// `POST /conversations/{id}/rejoin`: the device lost its group state and asks to be added again.
/// Its leaf row stays and is marked stale, so it is no longer delivered to and may not send, ack
/// or claim; an open re-add is recorded, which a member device claims and commits, and which
/// clears the mark. A removal recorded for the device is replaced by the add. A second rejoin
/// changes nothing.
pub(crate) async fn rejoin(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device: Id,
) -> Result<(), ApiError> {
    own_device(chat, caller, device).await?;
    let (me, cid, dev) = (caller.as_i64(), conversation.as_i64(), device.as_i64());
    let inserted = in_tx(chat, async |tx| {
        let locked = lock_users(tx, &[me]).await?;
        if !locked.iter().any(|u| u.id == me && u.active) {
            return Err(missing());
        }
        let member: Option<i16> = sqlx::query_scalar(
            "SELECT m.state FROM conversations c \
             JOIN conversation_members m ON m.conversation_id = c.id AND m.user_id = $2 \
             WHERE c.id = $1 FOR UPDATE OF c",
        )
        .bind(cid)
        .bind(me)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("locking a conversation"))?;
        if !member.is_some_and(|s| s == crate::REQUESTED || s == ACCEPTED)
            || blocked_direct(tx, cid, me).await?
        {
            return Err(missing());
        }
        if !device_is_live(tx, me, dev).await? {
            return Err(missing());
        }
        let leaf = sqlx::query(
            "UPDATE conversation_devices SET stale = true \
             WHERE conversation_id = $1 AND device_id = $2",
        )
        .bind(cid)
        .bind(dev)
        .execute(&mut *tx)
        .await
        .map_err(db("marking a leaf stale"))?
        .rows_affected();
        if leaf == 0 {
            return Err(missing());
        }
        // A claim the device held ends with it: it can no longer commit.
        sqlx::query(
            "UPDATE pending_device_adds SET claimed_by = NULL, claimed_until = NULL \
             WHERE conversation_id = $1 AND claimed_by = $2",
        )
        .bind(cid)
        .bind(dev)
        .execute(&mut *tx)
        .await
        .map_err(db("releasing claims"))?;
        insert_pending_adds(tx, cid, &[dev], None)
            .await
            .map_err(db("recording a re-add"))
    })
    .await?;
    let frames: Vec<(i64, i64, bool)> = inserted
        .into_iter()
        .map(|(d, readd)| (d, me, readd))
        .collect();
    crate::pending::push_pending_adds(chat, cid, &frames).await;
    Ok(())
}
