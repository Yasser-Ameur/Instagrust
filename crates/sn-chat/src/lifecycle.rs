//! `Chat::purge_user` and `Chat::export_user`.

use std::collections::HashMap;

use sn_core::Id;

use crate::pending::{remove_user_devices, succeed_admin};
use crate::view::state_name;
use crate::{ACCEPTED, Chat, REASON_LEFT, REQUESTED, rfc3339};

/// Step 2 of the purge (DESIGN 6.2): the user's memberships and pending rows.
///
/// One transaction: the user's `users` row `FOR UPDATE` and no other (Revision 28), then the
/// conversation rows in ascending id order. In each conversation the user's devices that are
/// still leaves become pending removals (they are gone from `devices` already when sn-devices
/// purged first, as DESIGN 6.2 orders it, and then there is nothing left to name), the pending
/// adds that named them are dropped, the membership row is deleted, the admin hands over, and a
/// conversation with nobody requested or accepted in it is deleted with its rows.
pub(crate) async fn purge_user(chat: &Chat, user: Id) -> Result<(), sqlx::Error> {
    let user = user.as_i64();
    let mut tx = chat.inner.pool.begin().await?;
    sn_db::purge::lock_purges(&mut tx).await?;
    let exists: Option<i32> = sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .fetch_optional(&mut *tx)
        .await?;
    if exists.is_none() {
        return Ok(());
    }
    let conversations: Vec<i64> = sqlx::query_scalar(
        "SELECT c.id FROM conversations c WHERE c.id IN \
           (SELECT conversation_id FROM conversation_members WHERE user_id = $1) \
         ORDER BY c.id FOR UPDATE",
    )
    .bind(user)
    .fetch_all(&mut *tx)
    .await?;
    for conversation in conversations {
        remove_user_devices(&mut tx, conversation, user, REASON_LEFT).await?;
        sqlx::query("DELETE FROM conversation_members WHERE conversation_id = $1 AND user_id = $2")
            .bind(conversation)
            .bind(user)
            .execute(&mut *tx)
            .await?;
        succeed_admin(&mut tx, conversation, user).await?;
        let alive: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_members \
             WHERE conversation_id = $1 AND state IN (0, 1))",
        )
        .bind(conversation)
        .fetch_one(&mut *tx)
        .await?;
        if !alive {
            sqlx::query("DELETE FROM conversations WHERE id = $1")
                .bind(conversation)
                .execute(&mut *tx)
                .await?;
        } else {
            // A direct conversation that stays for the other member (ADR-51) keeps no user id
            // in its key: it becomes the conversation's own id then 8 zero bytes. A real key
            // is two user ids, the larger never 0, so the two never meet; the pair the old
            // key stood for is free again, and no later chat with this one is the old one.
            sqlx::query("UPDATE conversations SET direct_key = $2 WHERE id = $1 AND is_direct")
                .bind(conversation)
                .bind(anonymous_key(conversation))
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await
}

/// The pending adds of the user's devices that nobody holds (no claim, or one that ran out).
pub(crate) async fn drop_unclaimed_adds(
    conn: &mut sqlx::PgConnection,
    user: Id,
) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "DELETE FROM pending_device_adds p USING devices d \
         WHERE d.id = p.device_id AND d.user_id = $1 \
           AND (p.claimed_until IS NULL OR p.claimed_until < now())",
    )
    .bind(user.as_i64())
    .execute(conn)
    .await
    .map(|r| r.rows_affected())
}

/// The key of a direct conversation that no longer names its users: the conversation id as 8
/// bytes big endian, then 8 zero bytes.
fn anonymous_key(conversation: i64) -> Vec<u8> {
    let mut key = Vec::with_capacity(16);
    key.extend_from_slice(&conversation.to_be_bytes());
    key.extend_from_slice(&[0; 8]);
    key
}

/// The user's conversations and who is in them, never a message or a key. The other members are
/// named only where the user is requested or accepted, as the app shows them; in a conversation
/// the user left, declined or was removed from, only the user's own row and state are listed. A
/// member who is pending deletion when the export is built is left out (PRD R49).
pub(crate) async fn export_user(chat: &Chat, user: Id) -> Result<serde_json::Value, sqlx::Error> {
    let mine: Vec<(i64, bool, i16, sn_core::Timestamp)> = sqlx::query_as(
        "SELECT c.id, c.is_direct, m.state, m.joined_at \
         FROM conversation_members m JOIN conversations c ON c.id = m.conversation_id \
         WHERE m.user_id = $1 ORDER BY c.id",
    )
    .bind(user.as_i64())
    .fetch_all(&chat.inner.pool)
    .await?;
    let ids: Vec<i64> = mine.iter().map(|m| m.0).collect();
    let members: Vec<(i64, i64, i16)> = sqlx::query_as(
        "SELECT m.conversation_id, m.user_id, m.state FROM conversation_members m \
         JOIN users u ON u.id = m.user_id \
         WHERE m.conversation_id = ANY($1) AND (u.state <> 2 OR m.user_id = $2) \
         ORDER BY m.conversation_id, m.user_id",
    )
    .bind(&ids)
    .bind(user.as_i64())
    .fetch_all(&chat.inner.pool)
    .await?;
    let inside: std::collections::HashSet<i64> = mine
        .iter()
        .filter(|m| m.2 == REQUESTED || m.2 == ACCEPTED)
        .map(|m| m.0)
        .collect();
    let mut by_conversation: HashMap<i64, Vec<serde_json::Value>> = HashMap::new();
    for (conversation, member, state) in members {
        if member != user.as_i64() && !inside.contains(&conversation) {
            continue;
        }
        by_conversation
            .entry(conversation)
            .or_default()
            .push(serde_json::json!({
                "user_id": Id::from_i64(member),
                "state": state_name(state, member == user.as_i64()),
            }));
    }
    let conversations: Vec<serde_json::Value> = mine
        .into_iter()
        .map(|(id, is_direct, state, joined_at)| {
            serde_json::json!({
                "id": Id::from_i64(id),
                "is_direct": is_direct,
                "state": state_name(state, true),
                "joined_at": rfc3339(joined_at),
                "members": by_conversation.remove(&id).unwrap_or_default(),
            })
        })
        .collect();
    Ok(serde_json::json!({ "conversations": conversations }))
}
