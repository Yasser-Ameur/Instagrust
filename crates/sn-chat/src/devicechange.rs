//! What chat does when sn-devices tells it a device was certified, revoked or its user's
//! identity was reset (DESIGN 4.10.5, 4.10.6). Each conversation is its own small transaction
//! that takes the user's row, then the conversation row, so a reaction never holds more than one
//! conversation and takes its locks in the order of DECISIONS Revision 53. Everything is
//! idempotent: the hook and `chat.reconcile` run the same code.

use sn_core::Id;
use sn_devices::DeviceChange;

use crate::pending::{
    insert_pending_adds, push_pending_adds, push_pending_removal, remove_devices,
};
use crate::{Chat, REASON_RESET, REASON_REVOKED};

/// Conversations read at a time when a certified device is added to all of a user's.
const PAGE: i64 = 200;

pub(crate) async fn on_device_change(chat: &Chat, change: DeviceChange) -> Result<(), sqlx::Error> {
    match change {
        DeviceChange::Certified { user_id, device_id } => {
            certified(chat, user_id.as_i64(), device_id.as_i64()).await
        }
        DeviceChange::Revoked { user_id, device_id } => {
            end_devices(
                chat,
                user_id.as_i64(),
                &[device_id.as_i64()],
                REASON_REVOKED,
            )
            .await
        }
        DeviceChange::IdentityReset { user_id } => reset(chat, user_id.as_i64()).await,
        // The devices a rotation dropped are told as `Revoked`; the ones it kept stay leaves.
        DeviceChange::IdentityRotated { .. } => Ok(()),
    }
}

/// A new device is a pending add, open to a claim, in every conversation its user is a
/// requested or accepted member of. A device whose certificate does not verify is not added.
async fn certified(chat: &Chat, user: i64, device: i64) -> Result<(), sqlx::Error> {
    let listed = chat
        .inner
        .devices
        .directory(Id::from_i64(user))
        .await?
        .is_some_and(|d| d.devices.iter().any(|d| d.id.as_i64() == device));
    if !listed {
        return Ok(());
    }
    let mut after = 0_i64;
    loop {
        let page: Vec<i64> = sqlx::query_scalar(
            "SELECT m.conversation_id FROM conversation_members m \
             WHERE m.user_id = $1 AND m.state IN (0, 1) AND m.conversation_id > $2 \
             ORDER BY m.conversation_id LIMIT $3",
        )
        .bind(user)
        .bind(after)
        .bind(PAGE)
        .fetch_all(&chat.inner.pool)
        .await?;
        let Some(last) = page.last().copied() else {
            return Ok(());
        };
        for conversation in page {
            add_device(chat, user, device, conversation).await?;
        }
        after = last;
    }
}

/// One conversation: the pending add for `device`, if `user` is still a member of it.
pub(crate) async fn add_device(
    chat: &Chat,
    user: i64,
    device: i64,
    conversation: i64,
) -> Result<(), sqlx::Error> {
    let mut tx = chat.inner.pool.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let locked = sqlx::query("SELECT 1 FROM conversations WHERE id = $1 FOR UPDATE")
        .bind(conversation)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM conversation_members \
         WHERE conversation_id = $1 AND user_id = $2 AND state IN (0, 1))",
    )
    .bind(conversation)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    if locked == 0 || !member {
        return Ok(());
    }
    let added = insert_pending_adds(&mut tx, conversation, &[device], None).await?;
    tx.commit().await?;
    let rows: Vec<(i64, i64, bool)> = added
        .into_iter()
        .map(|(device, readd)| (device, user, readd))
        .collect();
    push_pending_adds(chat, conversation, &rows).await;
    Ok(())
}

/// A reset revoked every device of the user: reason 5 for the leaves among them. A device
/// revoked earlier keeps the removal it has.
async fn reset(chat: &Chat, user: i64) -> Result<(), sqlx::Error> {
    let devices: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM devices WHERE user_id = $1 AND revoked_at IS NOT NULL ORDER BY id",
    )
    .bind(user)
    .fetch_all(&chat.inner.pool)
    .await?;
    end_devices(chat, user, &devices, REASON_RESET).await
}

/// Pending removals with `reason` for `devices` of `user` in every conversation that has them
/// as leaves, their pending adds dropped and the claims they held released.
async fn end_devices(
    chat: &Chat,
    user: i64,
    devices: &[i64],
    reason: i16,
) -> Result<(), sqlx::Error> {
    if devices.is_empty() {
        return Ok(());
    }
    let conversations: Vec<i64> = sqlx::query_scalar(
        "SELECT conversation_id FROM conversation_devices WHERE device_id = ANY($1) \
         UNION SELECT conversation_id FROM pending_device_adds \
           WHERE device_id = ANY($1) OR claimed_by = ANY($1) \
         ORDER BY 1",
    )
    .bind(devices)
    .fetch_all(&chat.inner.pool)
    .await?;
    for conversation in conversations {
        end_devices_in(chat, user, conversation, devices, reason).await?;
    }
    Ok(())
}

/// One conversation of `end_devices`.
pub(crate) async fn end_devices_in(
    chat: &Chat,
    user: i64,
    conversation: i64,
    devices: &[i64],
    reason: i16,
) -> Result<(), sqlx::Error> {
    let mut tx = chat.inner.pool.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let locked = sqlx::query("SELECT 1 FROM conversations WHERE id = $1 FOR UPDATE")
        .bind(conversation)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if locked == 0 {
        return Ok(());
    }
    let removed = remove_devices(&mut tx, conversation, devices, reason).await?;
    tx.commit().await?;
    push_pending_removal(chat, conversation, &removed).await;
    Ok(())
}
