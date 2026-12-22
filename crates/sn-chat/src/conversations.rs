//! Creating, reopening, joining and leaving conversations. Every function here is one
//! transaction that takes its locks in the order of DECISIONS Revision 53: the `users` rows it
//! touches in ascending id order, then the conversation row, then the rows that hang off it.

use std::collections::HashSet;

use sn_core::{ApiError, ErrorCode, Id};
use sn_graph::MessagePermission;

use crate::pending::{
    all_active, device_is_live, insert_pending_adds, lock_users, may_message_on,
    minors_follow_everyone, no_device, push_member_left, push_pending_removal, remove_user_devices,
    succeed_admin, verified_devices,
};
use crate::view::{ConversationView, view};
use crate::{
    ACCEPTED, Chat, DECLINED, LEFT, REASON_DECLINED, REASON_LEFT, REASON_REMOVED, REMOVED,
    REQUESTED, db, not_found,
};

/// A direct conversation's key: the smaller user id, then the larger, each as 8 bytes
/// big endian.
fn direct_key(a: i64, b: i64) -> Vec<u8> {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    let mut key = Vec::with_capacity(16);
    key.extend_from_slice(&low.to_be_bytes());
    key.extend_from_slice(&high.to_be_bytes());
    key
}

/// The conversation row, locked.
struct Locked {
    group_id: Vec<u8>,
    is_direct: bool,
    admin: Option<i64>,
    next_seq: i64,
}

async fn lock_conversation(
    conn: &mut sqlx::PgConnection,
    id: i64,
) -> Result<Option<Locked>, ApiError> {
    let row: Option<(Vec<u8>, bool, Option<i64>, i64)> = sqlx::query_as(
        "SELECT group_id, is_direct, admin_user_id, next_seq FROM conversations \
         WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(conn)
    .await
    .map_err(db("locking a conversation"))?;
    Ok(row.map(|(group_id, is_direct, admin, next_seq)| Locked {
        group_id,
        is_direct,
        admin,
        next_seq,
    }))
}

async fn member_rows(conn: &mut sqlx::PgConnection, id: i64) -> Result<Vec<(i64, i16)>, ApiError> {
    sqlx::query_as(
        "SELECT user_id, state FROM conversation_members WHERE conversation_id = $1 \
         ORDER BY user_id",
    )
    .bind(id)
    .fetch_all(conn)
    .await
    .map_err(db("reading members"))
}

fn state_of(members: &[(i64, i16)], user: i64) -> Option<i16> {
    members.iter().find(|m| m.0 == user).map(|m| m.1)
}

fn active(state: i16) -> bool {
    state == REQUESTED || state == ACCEPTED
}

/// The state a user starts in, by what `Graph::may_message` says of the sender and them.
fn started_as(permission: MessagePermission) -> Result<i16, ApiError> {
    match permission {
        MessagePermission::Accepted => Ok(ACCEPTED),
        MessagePermission::Request => Ok(REQUESTED),
        MessagePermission::Denied => Err(ApiError::new(ErrorCode::NotFound, "no such user")),
    }
}

fn forbidden(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Forbidden, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

/// Runs `work` in a transaction and commits it when it succeeds; a failure rolls everything
/// back, so a refusal never leaves a write behind.
macro_rules! in_transaction {
    ($chat:expr, |$tx:ident| $work:block) => {{
        let mut $tx = $chat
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
                let _ = $tx.rollback().await;
                Err(e)
            }
        }
    }};
}

/// The state a user starts in, by what the relationship says now, read on the transaction's
/// connection after the locks are held: a block, a suspended user or a minor who does not follow
/// the sender is a missing user.
async fn state_for(conn: &mut sqlx::PgConnection, from: i64, to: i64) -> Result<i16, ApiError> {
    started_as(
        may_message_on(conn, from, to)
            .await
            .map_err(db("reading the relationship"))?,
    )
}

/// A minor in a group follows every other member (DESIGN 4.10.8), read after the locks.
async fn check_minors(conn: &mut sqlx::PgConnection, members: &[i64]) -> Result<(), ApiError> {
    if minors_follow_everyone(conn, members)
        .await
        .map_err(db("reading follows"))?
    {
        Ok(())
    } else {
        Err(forbidden(
            "a minor in a group must follow every other member",
        ))
    }
}

pub(crate) struct NewConversation {
    pub device_id: Id,
    pub members: Vec<Id>,
    pub group_id: Vec<u8>,
    pub is_direct: bool,
}

enum Created {
    New {
        id: i64,
        recipients: Vec<(i64, &'static str)>,
    },
    Existing(i64, i16),
}

/// `POST /conversations` (after the body and the rate rule were checked).
pub(crate) async fn create(
    chat: &Chat,
    caller: Id,
    new: NewConversation,
) -> Result<ConversationView, ApiError> {
    let me = caller.as_i64();
    let device = new.device_id.as_i64();
    chat.inner
        .devices
        .owned_active(caller, new.device_id)
        .await?;
    let others: Vec<i64> = new.members.iter().map(|m| m.as_i64()).collect();
    let mut everyone = others.clone();
    everyone.push(me);
    everyone.sort_unstable();
    let live = verified_devices(chat, &everyone)
        .await
        .map_err(db("reading directories"))?;
    let id = chat.inner.ids.next_id().map_err(ApiError::from)?.as_i64();
    let outcome = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &everyone).await?;
        all_active(&locked, &everyone)?;
        if !device_is_live(&mut tx, me, device).await? {
            return Err(no_device());
        }
        // The relationship rules, after the locks: a block, a suspension or a follow that
        // changed while the request waited is seen here.
        let mut states = Vec::with_capacity(others.len());
        for other in &others {
            states.push((*other, state_for(&mut tx, me, *other).await?));
        }
        if !new.is_direct {
            check_minors(&mut tx, &everyone).await?;
        }
        let key = new
            .is_direct
            .then(|| direct_key(me, others.first().copied().unwrap_or(me)));
        let admin = (!new.is_direct).then_some(me);
        let inserted: Option<i64> = sqlx::query_scalar(
            "INSERT INTO conversations (id, group_id, is_direct, direct_key, admin_user_id, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (direct_key) DO NOTHING RETURNING id",
        )
        .bind(id)
        .bind(&new.group_id)
        .bind(new.is_direct)
        .bind(key.as_deref())
        .bind(admin)
        .bind(me)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("creating a conversation"))?;
        if inserted.is_none() {
            let (existing, mine): (i64, Option<i16>) = sqlx::query_as(
                "SELECT c.id, (SELECT m.state FROM conversation_members m \
                               WHERE m.conversation_id = c.id AND m.user_id = $2) \
                 FROM conversations c WHERE c.direct_key = $1",
            )
            .bind(key.as_deref())
            .bind(me)
            .fetch_one(&mut *tx)
            .await
            .map_err(db("reading a conversation"))?;
            return Ok(Created::Existing(existing, mine.unwrap_or(LEFT)));
        }
        sqlx::query(
            "INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
             VALUES ($1, $2, $3, $2)",
        )
        .bind(id)
        .bind(me)
        .bind(ACCEPTED)
        .execute(&mut *tx)
        .await
        .map_err(db("adding a member"))?;
        for (other, state) in &states {
            sqlx::query(
                "INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(id)
            .bind(other)
            .bind(state)
            .bind(me)
            .execute(&mut *tx)
            .await
            .map_err(db("adding a member"))?;
        }
        // The creator's device made the group: it is a leaf from the first seq.
        sqlx::query(
            "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
             VALUES ($1, $2, 1)",
        )
        .bind(id)
        .bind(device)
        .execute(&mut *tx)
        .await
        .map_err(db("adding the creator's device"))?;
        let to_add: Vec<i64> = live
            .values()
            .flatten()
            .copied()
            .filter(|d| *d != device)
            .collect();
        insert_pending_adds(&mut tx, id, &to_add, Some(device))
            .await
            .map_err(db("creating pending adds"))?;
        let recipients = states
            .iter()
            .map(|(user, state)| {
                (
                    *user,
                    if *state == ACCEPTED {
                        "accepted"
                    } else {
                        "requested"
                    },
                )
            })
            .collect();
        Ok(Created::New { id, recipients })
    })?;
    match outcome {
        Created::New { id, recipients } => {
            let made = view(chat, caller, Id::from_i64(id))
                .await?
                .ok_or_else(not_found)?;
            push_conversation(chat, &made, &recipients);
            Ok(made)
        }
        // A caller who is in the conversation sees it; one who left, declined or was removed
        // learns only its id and their own state, enough to reopen it.
        Created::Existing(existing, state) if active(state) => {
            let existing = view(chat, caller, Id::from_i64(existing))
                .await?
                .ok_or_else(not_found)?;
            Err(conflict("a direct conversation with this user exists")
                .with_extra(serde_json::json!({ "conversation": existing })))
        }
        Created::Existing(existing, state) => Err(conflict(
            "a direct conversation with this user exists",
        )
        .with_extra(serde_json::json!({
            "conversation_id": Id::from_i64(existing),
            "my_state": crate::view::state_name(state, true),
        }))),
    }
}

/// Tells the other members' sockets about a conversation they are now in; a hint only, since
/// they read the list as well.
fn push_conversation(chat: &Chat, made: &ConversationView, to: &[(i64, &'static str)]) {
    for (user, state) in to {
        let user = Id::from_i64(*user);
        if !chat.inner.hub.online(user) {
            continue;
        }
        let Ok(mut value) = serde_json::to_value(made) else {
            return;
        };
        if let Some(fields) = value.as_object_mut() {
            fields.insert("my_state".into(), serde_json::json!(state));
            fields.insert("my_acked_seq".into(), serde_json::Value::Null);
        }
        chat.inner.hub.send_to_user(
            user,
            sn_hub::ServerFrame::Conversation {
                conversation: value,
            },
        );
    }
}

/// `POST /conversations/{id}/reopen`: a direct conversation by a member whose side or the other's
/// is not open, a group by its admin.
pub(crate) async fn reopen(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device_id: Id,
    group_id: Vec<u8>,
) -> Result<ConversationView, ApiError> {
    let (me, device, cid) = (caller.as_i64(), device_id.as_i64(), conversation.as_i64());
    chat.inner.devices.owned_active(caller, device_id).await?;
    // The other user of a direct conversation never changes, so it is read before the locks.
    let first: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT m.user_id, c.is_direct FROM conversations c \
         JOIN conversation_members m ON m.conversation_id = c.id WHERE c.id = $1",
    )
    .bind(cid)
    .fetch_all(&chat.inner.pool)
    .await
    .map_err(db("reading a conversation"))?;
    if !first.is_empty() && !first.iter().any(|r| r.1) {
        return reopen_group(chat, caller, conversation, device_id, group_id).await;
    }
    if first.is_empty()
        || !first.iter().all(|r| r.1)
        || !first.iter().any(|r| r.0 == me)
        || first.len() != 2
    {
        return Err(not_found());
    }
    let other = first
        .iter()
        .map(|r| r.0)
        .find(|u| *u != me)
        .ok_or_else(not_found)?;
    let mut both = [me, other];
    both.sort_unstable();
    let live = verified_devices(chat, &both)
        .await
        .map_err(db("reading directories"))?;

    let recipients = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &both).await?;
        all_active(&locked, &both)?;
        let Some(row) = lock_conversation(&mut tx, cid).await? else {
            return Err(not_found());
        };
        let members = member_rows(&mut tx, cid).await?;
        let (Some(mine), Some(theirs)) = (state_of(&members, me), state_of(&members, other)) else {
            return Err(not_found());
        };
        if !row.is_direct {
            return Err(not_found());
        }
        // A decline sticks: the side that was declined by cannot open the conversation again.
        if theirs == DECLINED {
            return Err(not_found());
        }
        if active(mine) && active(theirs) {
            return Err(conflict("the conversation is still open on both sides"));
        }
        if row.group_id == group_id {
            return Err(invalid(
                "the group id was used by this conversation already",
            ));
        }
        if !device_is_live(&mut tx, me, device).await? {
            return Err(no_device());
        }
        let theirs_now = state_for(&mut tx, me, other).await?;
        sqlx::query("UPDATE conversations SET group_id = $2, epoch = 0 WHERE id = $1")
            .bind(cid)
            .bind(&group_id)
            .execute(&mut *tx)
            .await
            .map_err(db("replacing the group id"))?;
        for table in [
            "DELETE FROM conversation_devices WHERE conversation_id = $1",
            "DELETE FROM pending_device_adds WHERE conversation_id = $1",
            "DELETE FROM pending_removals WHERE conversation_id = $1",
        ] {
            sqlx::query(table)
                .bind(cid)
                .execute(&mut *tx)
                .await
                .map_err(db("clearing the old group"))?;
        }
        for (user, state) in [(me, ACCEPTED), (other, theirs_now)] {
            sqlx::query(
                "UPDATE conversation_members SET state = $3, added_by = $4 \
                 WHERE conversation_id = $1 AND user_id = $2",
            )
            .bind(cid)
            .bind(user)
            .bind(state)
            .bind(me)
            .execute(&mut *tx)
            .await
            .map_err(db("setting member states"))?;
        }
        sqlx::query(
            "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
             VALUES ($1, $2, $3)",
        )
        .bind(cid)
        .bind(device)
        .bind(row.next_seq)
        .execute(&mut *tx)
        .await
        .map_err(db("adding the reopening device"))?;
        let to_add: Vec<i64> = live
            .values()
            .flatten()
            .copied()
            .filter(|d| *d != device)
            .collect();
        insert_pending_adds(&mut tx, cid, &to_add, Some(device))
            .await
            .map_err(db("creating pending adds"))?;
        Ok(vec![(
            other,
            if theirs_now == ACCEPTED {
                "accepted"
            } else {
                "requested"
            },
        )])
    })?;
    let made = view(chat, caller, conversation)
        .await?
        .ok_or_else(not_found)?;
    push_conversation(chat, &made, &recipients);
    Ok(made)
}

/// The reopen of a group, for its admin: the recovery of a group that one commit wedged (DESIGN
/// 4.10.6). The conversation keeps its id, members, states and `next_seq`; it gets the new group id
/// at epoch 0; everything the old group left on the server goes; the calling device is the only
/// leaf and every other device of every requested or accepted member is a pending add that the
/// calling device holds for 10 minutes. Anyone but the admin gets the 404 of a missing
/// conversation. The locks are those of Revision 53: the users, then the conversation.
async fn reopen_group(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device_id: Id,
    group_id: Vec<u8>,
) -> Result<ConversationView, ApiError> {
    let (me, device, cid) = (caller.as_i64(), device_id.as_i64(), conversation.as_i64());
    // The members are read before the locks so the users can be locked in order; the transaction
    // checks that nobody joined since.
    let first = member_rows(
        &mut *chat
            .inner
            .pool
            .acquire()
            .await
            .map_err(db("reading members"))?,
        cid,
    )
    .await?;
    if !state_of(&first, me).is_some_and(|s| s == ACCEPTED) {
        return Err(not_found());
    }
    let users: Vec<i64> = first.iter().filter(|m| active(m.1)).map(|m| m.0).collect();
    let live = verified_devices(chat, &users)
        .await
        .map_err(db("reading directories"))?;
    let recipients = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &users).await?;
        if !locked.iter().any(|u| u.id == me && u.active) {
            return Err(not_found());
        }
        let Some(row) = lock_conversation(&mut tx, cid).await? else {
            return Err(not_found());
        };
        let members = member_rows(&mut tx, cid).await?;
        if row.is_direct || row.admin != Some(me) || state_of(&members, me) != Some(ACCEPTED) {
            return Err(not_found());
        }
        let now: Vec<(i64, i16)> = members.iter().copied().filter(|m| active(m.1)).collect();
        if now.iter().any(|m| !users.contains(&m.0)) {
            return Err(conflict(
                "the group changed while it was reopened, try again",
            ));
        }
        if row.group_id == group_id {
            return Err(invalid(
                "the group id was used by this conversation already",
            ));
        }
        if !device_is_live(&mut tx, me, device).await? {
            return Err(no_device());
        }
        sqlx::query("UPDATE conversations SET group_id = $2, epoch = 0 WHERE id = $1")
            .bind(cid)
            .bind(&group_id)
            .execute(&mut *tx)
            .await
            .map_err(db("replacing the group id"))?;
        for table in [
            "DELETE FROM conversation_devices WHERE conversation_id = $1",
            "DELETE FROM pending_device_adds WHERE conversation_id = $1",
            "DELETE FROM pending_removals WHERE conversation_id = $1",
            "DELETE FROM chat_welcomes WHERE conversation_id = $1",
        ] {
            sqlx::query(table)
                .bind(cid)
                .execute(&mut *tx)
                .await
                .map_err(db("clearing the old group"))?;
        }
        sqlx::query(
            "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
             VALUES ($1, $2, $3)",
        )
        .bind(cid)
        .bind(device)
        .bind(row.next_seq)
        .execute(&mut *tx)
        .await
        .map_err(db("adding the reopening device"))?;
        let to_add: Vec<i64> = now
            .iter()
            .filter(|m| locked.iter().any(|u| u.id == m.0 && u.active))
            .filter_map(|m| live.get(&m.0))
            .flatten()
            .copied()
            .filter(|d| *d != device)
            .collect();
        insert_pending_adds(&mut tx, cid, &to_add, Some(device))
            .await
            .map_err(db("creating pending adds"))?;
        Ok(now
            .iter()
            .filter(|m| m.0 != me)
            .map(|m| {
                (
                    m.0,
                    if m.1 == ACCEPTED {
                        "accepted"
                    } else {
                        "requested"
                    },
                )
            })
            .collect::<Vec<_>>())
    })?;
    let made = view(chat, caller, conversation)
        .await?
        .ok_or_else(not_found)?;
    push_conversation(chat, &made, &recipients);
    Ok(made)
}

/// `POST /conversations/{id}/members`.
pub(crate) async fn add_members(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    device_id: Id,
    users: Vec<Id>,
) -> Result<(), ApiError> {
    let (me, device, cid) = (caller.as_i64(), device_id.as_i64(), conversation.as_i64());
    chat.inner.devices.owned_active(caller, device_id).await?;
    let added: Vec<i64> = users.iter().map(|u| u.as_i64()).collect();
    let mut touched = added.clone();
    touched.push(me);
    touched.sort_unstable();
    let live = verified_devices(chat, &added)
        .await
        .map_err(db("reading directories"))?;

    let recipients = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &touched).await?;
        all_active(&locked, &touched)?;
        let Some(row) = lock_conversation(&mut tx, cid).await? else {
            return Err(not_found());
        };
        let members = member_rows(&mut tx, cid).await?;
        match state_of(&members, me) {
            Some(ACCEPTED) => {}
            Some(REQUESTED) => {
                return Err(forbidden("accept the conversation before adding to it"));
            }
            _ => return Err(not_found()),
        }
        if row.is_direct {
            return Err(invalid("a direct conversation has no members to add"));
        }
        let leaf: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_devices \
             WHERE conversation_id = $1 AND device_id = $2 AND NOT stale)",
        )
        .bind(cid)
        .bind(device)
        .fetch_one(&mut *tx)
        .await
        .map_err(db("reading the roster"))?;
        if !leaf || !device_is_live(&mut tx, me, device).await? {
            return Err(no_device());
        }
        let current: HashSet<i64> = members
            .iter()
            .filter(|m| active(m.1))
            .map(|m| m.0)
            .collect();
        let fresh: Vec<i64> = added
            .iter()
            .copied()
            .filter(|u| !current.contains(u))
            .collect();
        if fresh.is_empty() {
            return Ok(Vec::new());
        }
        // A decline sticks, and a removal is undone only by the admin (maintainers' rulings, Revision
        // 53): nobody adds a user who declined, and a removed user comes back only
        // when the admin asks.
        for user in &fresh {
            match state_of(&members, *user) {
                Some(DECLINED) => return Err(ApiError::new(ErrorCode::NotFound, "no such user")),
                Some(REMOVED) if row.admin != Some(me) => {
                    return Err(forbidden("only the admin adds back a removed member"));
                }
                _ => {}
            }
        }
        if current.len() + fresh.len() > chat.inner.max_group_members {
            return Err(conflict("a group holds at most 64 members"));
        }
        // The relationship rules, after the locks: what changed while the request waited for
        // them is seen here. What a follow that commits during this transaction does is the
        // residual of Revision 53, as if the unfollow came just after the add.
        let mut states = Vec::with_capacity(fresh.len());
        for user in &fresh {
            states.push((*user, state_for(&mut tx, me, *user).await?));
        }
        let mut everyone: Vec<i64> = current.iter().chain(fresh.iter()).copied().collect();
        everyone.sort_unstable();
        check_minors(&mut tx, &everyone).await?;
        for (user, state) in &states {
            sqlx::query(
                "INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (conversation_id, user_id) DO UPDATE \
                 SET state = EXCLUDED.state, added_by = EXCLUDED.added_by, joined_at = now()",
            )
            .bind(cid)
            .bind(user)
            .bind(state)
            .bind(me)
            .execute(&mut *tx)
            .await
            .map_err(db("adding a member"))?;
        }
        let to_add: Vec<i64> = live
            .iter()
            .filter(|(user, _)| fresh.contains(user))
            .flat_map(|(_, devices)| devices.iter().copied())
            .collect();
        insert_pending_adds(&mut tx, cid, &to_add, Some(device))
            .await
            .map_err(db("creating pending adds"))?;
        for (user, state) in &states {
            if *state == ACCEPTED {
                ensure_admin(&mut tx, cid, *user).await?;
            }
        }
        Ok(states
            .iter()
            .map(|(u, s)| {
                (
                    *u,
                    if *s == ACCEPTED {
                        "accepted"
                    } else {
                        "requested"
                    },
                )
            })
            .collect::<Vec<_>>())
    })?;
    if !recipients.is_empty()
        && let Some(made) = view(chat, caller, conversation).await?
    {
        push_conversation(chat, &made, &recipients);
    }
    Ok(())
}

/// A group whose admin is gone and who has an accepted member gets that member as admin, in the
/// transaction that made them accepted and under the conversation lock.
async fn ensure_admin(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    user: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE conversations SET admin_user_id = $2 \
         WHERE id = $1 AND NOT is_direct AND admin_user_id IS NULL",
    )
    .bind(conversation)
    .bind(user)
    .execute(conn)
    .await
    .map_err(db("choosing an admin"))?;
    Ok(())
}

/// What ends a membership: `target` goes to `state` and their devices become pending removals
/// with `reason`; if they were the admin the earliest joined accepted member takes over.
async fn end_membership(
    conn: &mut sqlx::PgConnection,
    conversation: i64,
    target: i64,
    state: i16,
    reason: i16,
) -> Result<Vec<i64>, ApiError> {
    sqlx::query(
        "UPDATE conversation_members SET state = $3 WHERE conversation_id = $1 AND user_id = $2",
    )
    .bind(conversation)
    .bind(target)
    .bind(state)
    .execute(&mut *conn)
    .await
    .map_err(db("ending a membership"))?;
    let removed = remove_user_devices(conn, conversation, target, reason)
        .await
        .map_err(db("creating pending removals"))?;
    succeed_admin(conn, conversation, target)
        .await
        .map_err(db("choosing an admin"))?;
    Ok(removed)
}

/// What a finished leave, decline or removal tells the others after its commit.
struct Ended {
    removed: Vec<i64>,
    others: Vec<i64>,
}

/// `leave` and `decline`: the caller's own membership ends. `accept` is `accept`.
pub(crate) async fn leave_or_decline(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    decline: bool,
) -> Result<(), ApiError> {
    let (me, cid) = (caller.as_i64(), conversation.as_i64());
    let (state, reason) = if decline {
        (DECLINED, REASON_DECLINED)
    } else {
        (LEFT, REASON_LEFT)
    };
    let ended = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &[me]).await?;
        all_active(&locked, &[me])?;
        if lock_conversation(&mut tx, cid).await?.is_none() {
            return Err(not_found());
        }
        let members = member_rows(&mut tx, cid).await?;
        let mine = state_of(&members, me);
        if !mine.is_some_and(active) {
            return Err(not_found());
        }
        // A member who accepted leaves; declining answers a request.
        if decline && mine == Some(ACCEPTED) {
            return Err(conflict("an accepted conversation is left, not declined"));
        }
        let removed = end_membership(&mut tx, cid, me, state, reason).await?;
        let others = members
            .iter()
            .filter(|m| m.0 != me && active(m.1))
            .map(|m| m.0)
            .collect();
        Ok(Ended { removed, others })
    })?;
    after_end(chat, cid, me, &ended, !decline).await;
    Ok(())
}

async fn after_end(chat: &Chat, conversation: i64, who: i64, ended: &Ended, announce: bool) {
    push_pending_removal(chat, conversation, &ended.removed).await;
    // A decline is not told: the others learn only that devices must be removed.
    if announce {
        push_member_left(chat, conversation, who, &ended.others);
    }
}

/// `POST /conversations/{id}/accept`.
pub(crate) async fn accept(chat: &Chat, caller: Id, conversation: Id) -> Result<(), ApiError> {
    let (me, cid) = (caller.as_i64(), conversation.as_i64());
    in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &[me]).await?;
        all_active(&locked, &[me])?;
        if lock_conversation(&mut tx, cid).await?.is_none() {
            return Err(not_found());
        }
        let members = member_rows(&mut tx, cid).await?;
        match state_of(&members, me) {
            Some(REQUESTED) => {
                sqlx::query(
                    "UPDATE conversation_members SET state = $3 \
                     WHERE conversation_id = $1 AND user_id = $2",
                )
                .bind(cid)
                .bind(me)
                .bind(ACCEPTED)
                .execute(&mut *tx)
                .await
                .map_err(db("accepting"))?;
                ensure_admin(&mut tx, cid, me).await?;
                Ok(())
            }
            Some(ACCEPTED) => Ok(()),
            _ => Err(not_found()),
        }
    })
}

/// `POST /conversations/{id}/members/{user_id}/remove`.
pub(crate) async fn remove_member(
    chat: &Chat,
    caller: Id,
    conversation: Id,
    target: Id,
) -> Result<(), ApiError> {
    let (me, cid, target) = (caller.as_i64(), conversation.as_i64(), target.as_i64());
    let mut touched = [me, target];
    touched.sort_unstable();
    let ended = in_transaction!(chat, |tx| {
        let locked = lock_users(&mut tx, &touched).await?;
        all_active(&locked, &[me])?;
        let Some(row) = lock_conversation(&mut tx, cid).await? else {
            return Err(not_found());
        };
        let members = member_rows(&mut tx, cid).await?;
        if !state_of(&members, me).is_some_and(active) {
            return Err(not_found());
        }
        if row.is_direct {
            return Err(invalid("a direct conversation has no admin"));
        }
        if row.admin != Some(me) {
            return Err(forbidden("only the admin removes a member"));
        }
        if target == me {
            return Err(invalid("the admin leaves instead of removing themselves"));
        }
        if !state_of(&members, target).is_some_and(active) {
            return Err(not_found());
        }
        let removed = end_membership(&mut tx, cid, target, REMOVED, REASON_REMOVED).await?;
        let others = members
            .iter()
            .filter(|m| m.0 != target && active(m.1))
            .map(|m| m.0)
            .collect();
        Ok(Ended { removed, others })
    })?;
    after_end(chat, cid, target, &ended, true).await;
    Ok(())
}
