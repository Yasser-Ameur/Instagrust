//! The rows and frames shared by every write of this crate: locking the users rows, the pending
//! adds of the one add rule (ADR-55), the pending removals, admin succession and the frames
//! pushed after a commit.

use std::collections::HashMap;

use sn_core::{ApiError, ErrorCode, Id};
use sn_hub::ServerFrame;

use crate::{ACCEPTED, Chat, PRECLAIM_MINUTES, db};

/// A `users` row as the write that locked it sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LockedUser {
    pub id: i64,
    /// State 0: not suspended and not pending deletion.
    pub active: bool,
}

/// Locks the `users` rows `ids` in ascending id order, `FOR KEY SHARE`: the weakest lock that a
/// revocation, a rotation, a purge and a block (all `FOR UPDATE`) wait for, and that a profile
/// update does not (DECISIONS Revision 28, 53). Rows that do not exist are left out. The first
/// statement of every write that touches users, so the order of Revision 28 holds.
pub(crate) async fn lock_users(
    conn: &mut sqlx::PgConnection,
    ids: &[i64],
) -> Result<Vec<LockedUser>, ApiError> {
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT id, state = 0 \
         FROM users WHERE id = ANY($1) ORDER BY id FOR KEY SHARE",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .map_err(db("locking users"))?;
    Ok(rows
        .into_iter()
        .map(|(id, active)| LockedUser { id, active })
        .collect())
}

/// All of `wanted` exist and are active, else a missing user.
pub(crate) fn all_active(locked: &[LockedUser], wanted: &[i64]) -> Result<(), ApiError> {
    let found = wanted.iter().all(|id| {
        locked
            .iter()
            .find(|u| u.id == *id)
            .is_some_and(|u| u.active)
    });
    if found {
        Ok(())
    } else {
        Err(ApiError::new(ErrorCode::NotFound, "no such user"))
    }
}

pub(crate) fn no_device() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such device")
}

/// The devices of each user that sn-devices lists in its directory, so their certificate
/// verifies under the user's current identity key now: the only devices an add may name. A
/// device that fails the check is left out and so never gets a pending add. Read outside the
/// write's transaction, which then checks again in SQL that each is still live.
pub(crate) async fn verified_devices(
    chat: &Chat,
    users: &[i64],
) -> Result<HashMap<i64, Vec<i64>>, sqlx::Error> {
    let mut out = HashMap::new();
    for user in users {
        let devices = chat
            .inner
            .devices
            .directory(Id::from_i64(*user))
            .await?
            .map(|d| d.devices.iter().map(|d| d.id.as_i64()).collect())
            .unwrap_or_default();
        out.insert(*user, devices);
    }
    Ok(out)
}

/// A device of `user` that is certified and not revoked, with a certificate that has not
/// expired, checked in the caller's transaction after it locked the user's row.
pub(crate) async fn device_is_live(
    conn: &mut sqlx::PgConnection,
    user: i64,
    device: i64,
) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM devices d JOIN identities i \
           ON i.user_id = d.user_id AND i.seq = d.identity_seq \
         WHERE d.id = $1 AND d.user_id = $2 AND d.revoked_at IS NULL \
           AND d.certified_at IS NOT NULL AND d.expires_at_ms >= $3)",
    )
    .bind(device)
    .bind(user)
    .bind(now_ms())
    .fetch_one(conn)
    .await
    .map_err(db("reading a device"))
}

pub(crate) fn now_ms() -> i64 {
    let now = time::OffsetDateTime::now_utc();
    i64::try_from(now.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

/// Inserts a pending add for each of `devices` that is live now, one that exists already left as
/// it is. With `claimed_by` the add is held by that device for 10 minutes (create, add members,
/// reopen); without it the add is open to a claim (a certified device, a rejoin). `readd` is set
/// when the device is still a leaf of the group, so that its commit removes the old leaf and
/// adds the new one, stale or not: a `conversation_devices` row exists for as long as the leaf
/// is in the tree. Such an add replaces the pending removal of the same device. Returns
/// (device, readd) for each row inserted.
pub(crate) async fn insert_pending_adds(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    devices: &[i64],
    claimed_by: Option<i64>,
) -> Result<Vec<(i64, bool)>, sqlx::Error> {
    if devices.is_empty() {
        return Ok(Vec::new());
    }
    let added: Vec<(i64, bool)> = sqlx::query_as(
        "INSERT INTO pending_device_adds (conversation_id, device_id, readd, claimed_by, claimed_until) \
         SELECT $1, d.id, \
                EXISTS (SELECT 1 FROM conversation_devices cd \
                        WHERE cd.conversation_id = $1 AND cd.device_id = d.id), \
                $3::bigint, \
                CASE WHEN $3::bigint IS NULL THEN NULL ELSE now() + make_interval(mins => $4) END \
         FROM devices d JOIN identities i ON i.user_id = d.user_id AND i.seq = d.identity_seq \
         WHERE d.id = ANY($2) AND d.revoked_at IS NULL AND d.certified_at IS NOT NULL \
           AND d.expires_at_ms >= $5 \
         ORDER BY d.id \
         ON CONFLICT (conversation_id, device_id) DO NOTHING RETURNING device_id, readd",
    )
    .bind(conversation)
    .bind(devices)
    .bind(claimed_by)
    .bind(PRECLAIM_MINUTES)
    .bind(now_ms())
    .fetch_all(&mut *conn)
    .await?;
    // The commit of a re-add removes the old leaf and adds the new one in one step, so the
    // removal that was waiting for the old leaf goes with the add that replaces it.
    let readd: Vec<i64> = added.iter().filter(|a| a.1).map(|a| a.0).collect();
    if !readd.is_empty() {
        sqlx::query(
            "DELETE FROM pending_removals WHERE conversation_id = $1 AND device_id = ANY($2)",
        )
        .bind(conversation)
        .bind(&readd)
        .execute(conn)
        .await?;
    }
    Ok(added)
}

/// Pending removals with `reason` for the devices of `user` that are leaves of the
/// conversation, and the end of everything that named them: their pending adds go, and a claim
/// one of them held is released. Returns the devices a removal was inserted for.
pub(crate) async fn remove_user_devices(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    user: i64,
    reason: i16,
) -> Result<Vec<i64>, sqlx::Error> {
    let devices: Vec<i64> =
        sqlx::query_scalar("SELECT d.id FROM devices d WHERE d.user_id = $1 ORDER BY d.id")
            .bind(user)
            .fetch_all(&mut *conn)
            .await?;
    remove_devices(conn, conversation, &devices, reason).await
}

/// `remove_user_devices` for a list of devices.
pub(crate) async fn remove_devices(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    devices: &[i64],
    reason: i16,
) -> Result<Vec<i64>, sqlx::Error> {
    let inserted: Vec<i64> = sqlx::query_scalar(
        "INSERT INTO pending_removals (conversation_id, device_id, reason) \
         SELECT cd.conversation_id, cd.device_id, $3 FROM conversation_devices cd \
         WHERE cd.conversation_id = $1 AND cd.device_id = ANY($2) ORDER BY cd.device_id \
         ON CONFLICT (conversation_id, device_id) DO NOTHING RETURNING device_id",
    )
    .bind(conversation)
    .bind(devices)
    .bind(reason)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM pending_device_adds WHERE conversation_id = $1 AND device_id = ANY($2)",
    )
    .bind(conversation)
    .bind(devices)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE pending_device_adds SET claimed_by = NULL, claimed_until = NULL \
         WHERE conversation_id = $1 AND claimed_by = ANY($2)",
    )
    .bind(conversation)
    .bind(devices)
    .execute(conn)
    .await?;
    Ok(inserted)
}

/// The earliest joined member still accepted becomes admin when `leaving` was the admin
/// (ADR-40); with none left the conversation has no admin. A tie on the join time goes to the
/// lower user id. Call after the member's state or row is changed.
pub(crate) async fn succeed_admin(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    leaving: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE conversations SET admin_user_id = ( \
            SELECT user_id FROM conversation_members \
            WHERE conversation_id = $1 AND state = $3 AND user_id <> $2 \
            ORDER BY joined_at, user_id LIMIT 1) \
         WHERE id = $1 AND admin_user_id = $2",
    )
    .bind(conversation)
    .bind(leaving)
    .bind(ACCEPTED)
    .execute(conn)
    .await?;
    Ok(())
}

// Frames, pushed after the commit. A frame is a hint to a connected device; the rows are the
// record, and `chat.reconcile` pushes them again.

/// The devices that are leaves of the conversation and not on their way out: the member devices
/// that may commit an add or a removal.
pub(crate) async fn member_devices(chat: &Chat, conversation: i64) -> Result<Vec<Id>, sqlx::Error> {
    let rows: Vec<i64> = sqlx::query_scalar(
        "SELECT cd.device_id FROM conversation_devices cd \
         WHERE cd.conversation_id = $1 AND NOT cd.stale AND NOT EXISTS ( \
            SELECT 1 FROM pending_removals r \
            WHERE r.conversation_id = cd.conversation_id AND r.device_id = cd.device_id) \
         ORDER BY cd.device_id",
    )
    .bind(conversation)
    .fetch_all(&chat.inner.pool)
    .await?;
    Ok(rows.into_iter().map(Id::from_i64).collect())
}

pub(crate) async fn push_pending_removal(chat: &Chat, conversation: i64, removed: &[i64]) {
    if removed.is_empty() {
        return;
    }
    let Ok(targets) = member_devices(chat, conversation).await else {
        return;
    };
    let frame = ServerFrame::PendingRemoval {
        conversation_id: Id::from_i64(conversation),
        device_ids: removed.iter().copied().map(Id::from_i64).collect(),
    };
    for device in targets {
        chat.inner.hub.send_to_device(device, frame.clone());
    }
}

/// Tells the member devices of a conversation about pending adds, as (device, user, readd).
pub(crate) async fn push_pending_adds(chat: &Chat, conversation: i64, adds: &[(i64, i64, bool)]) {
    if adds.is_empty() {
        return;
    }
    let Ok(targets) = member_devices(chat, conversation).await else {
        return;
    };
    // A user pending deletion is named by no frame (PRD R49): their add is told again once they
    // are restored, by the reconcile.
    let users: Vec<i64> = adds.iter().map(|a| a.1).collect();
    let Ok(pending) =
        sqlx::query_scalar::<_, i64>("SELECT id FROM users WHERE id = ANY($1) AND state = 2")
            .bind(&users)
            .fetch_all(&chat.inner.pool)
            .await
    else {
        return;
    };
    for (device, user, readd) in adds.iter().filter(|a| !pending.contains(&a.1)) {
        let frame = ServerFrame::PendingAdd {
            conversation_id: Id::from_i64(conversation),
            device_id: Id::from_i64(*device),
            user_id: Id::from_i64(*user),
            readd: *readd,
        };
        for target in &targets {
            chat.inner.hub.send_to_device(*target, frame.clone());
        }
    }
}

pub(crate) fn push_member_left(chat: &Chat, conversation: i64, user: i64, to: &[i64]) {
    let frame = ServerFrame::MemberLeft {
        conversation_id: Id::from_i64(conversation),
        user_id: Id::from_i64(user),
    };
    for other in to {
        chat.inner
            .hub
            .send_to_user(Id::from_i64(*other), frame.clone());
    }
}

/// Whether `from` may start or join a conversation with `to`, read on the caller's connection
/// after it holds the locks (the rules of `Graph::may_message`, DESIGN 4.10.8, over the same
/// rows).
pub(crate) async fn may_message_on(
    conn: &mut sqlx::PgConnection,
    from: i64,
    to: i64,
) -> Result<sn_graph::MessagePermission, sqlx::Error> {
    use sn_graph::MessagePermission;
    if from == to {
        return Ok(MessagePermission::Denied);
    }
    let row: Option<(bool, bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT \
         EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2) \
           OR EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1), \
         EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2), \
         EXISTS (SELECT 1 FROM follows WHERE follower_id = $2 AND followee_id = $1), \
         t.adult_from > (now() AT TIME ZONE 'UTC')::date, \
         f.restricted OR f.created_at > now() - interval '24 hours', \
         f.state = 0 AND t.state = 0 \
         FROM users f, users t WHERE f.id = $1 AND t.id = $2",
    )
    .bind(from)
    .bind(to)
    .fetch_optional(conn)
    .await?;
    let Some((blocked, from_follows, to_follows, to_minor, from_limited, active)) = row else {
        return Ok(MessagePermission::Denied);
    };
    Ok(if !active || blocked || (to_minor && !to_follows) {
        MessagePermission::Denied
    } else if from_follows && to_follows {
        MessagePermission::Accepted
    } else if from_limited {
        MessagePermission::Denied
    } else {
        MessagePermission::Request
    })
}

/// Whether every minor among `members` follows every other member, read on the caller's
/// connection after it holds the locks (DESIGN 4.10.8).
pub(crate) async fn minors_follow_everyone(
    conn: &mut sqlx::PgConnection,
    members: &[i64],
) -> Result<bool, sqlx::Error> {
    let broken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users m WHERE m.id = ANY($1) \
            AND m.adult_from > (now() AT TIME ZONE 'UTC')::date \
            AND (SELECT count(*) FROM follows f WHERE f.follower_id = m.id \
                 AND f.followee_id = ANY($1) AND f.followee_id <> m.id) \
                < (SELECT count(DISTINCT o) FROM unnest($1::bigint[]) o WHERE o <> m.id))",
    )
    .bind(members)
    .fetch_one(conn)
    .await?;
    Ok(!broken)
}
