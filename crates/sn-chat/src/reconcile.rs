//! The `chat.reconcile` job (DESIGN 4.11, 4.15): the device change hook is in memory and lost on
//! a crash, so this job rebuilds from the device table what the hook would have written, and
//! pushes the open pending adds and removals again. Every step is idempotent and takes the same
//! locks as the hook, per conversation, so a run beside a live write never waits long and never
//! undoes it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::devicechange::{add_device, end_devices_in};
use crate::pending::{now_ms, push_pending_adds, push_pending_removal, verified_devices};
use crate::{Chat, REASON_RESET, REASON_REVOKED};

/// Rows one pass of a step reads at most.
const BATCH: i64 = 1_000;
/// Rows the repush reads at most, so one run's frames stay bounded.
const PUSH_LIMIT: i64 = 5_000;

struct Reconcile {
    chat: Chat,
}

pub(crate) fn handlers(chat: &Chat) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(Reconcile { chat: chat.clone() })]
}

impl JobHandler for Reconcile {
    fn kind(&self) -> &'static str {
        "chat.reconcile"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(5 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: each step inserts a row only where one is missing and deletes
    /// only what no longer applies.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            run(&self.chat)
                .await
                .map_err(|e| JobError::Retryable(format!("reconciling chat: {e}")))
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

async fn run(chat: &Chat) -> Result<(), sqlx::Error> {
    let removals = missing_removals(chat).await?;
    let dropped = drop_unverified_adds(chat).await?;
    let adds = missing_adds(chat).await?;
    if chat.inner.hub.connection_count() > 0 {
        repush(chat).await?;
    }
    tracing::info!(removals, dropped, adds, "chat reconciled");
    Ok(())
}

/// A revoked device that is still a leaf and has no pending removal gets one: reason 5 when its
/// revocation is the identity reset's (the same transaction wrote both times), else 1.
async fn missing_removals(chat: &Chat) -> Result<usize, sqlx::Error> {
    let rows: Vec<(i64, i64, i64, i16)> = sqlx::query_as(
        "SELECT cd.conversation_id, d.user_id, d.id, \
                CASE WHEN i.reset_at IS NOT NULL AND d.revoked_at = i.reset_at \
                     THEN $1 ELSE $2 END \
         FROM conversation_devices cd JOIN devices d ON d.id = cd.device_id \
         LEFT JOIN identities i ON i.user_id = d.user_id \
         WHERE d.revoked_at IS NOT NULL AND NOT EXISTS ( \
            SELECT 1 FROM pending_removals r \
            WHERE r.conversation_id = cd.conversation_id AND r.device_id = cd.device_id) \
         ORDER BY cd.conversation_id, d.id LIMIT $3",
    )
    .bind(REASON_RESET)
    .bind(REASON_REVOKED)
    .bind(BATCH * 5)
    .fetch_all(&chat.inner.pool)
    .await?;
    let found = rows.len();
    let mut groups: BTreeMap<(i64, i64, i16), Vec<i64>> = BTreeMap::new();
    for (conversation, user, device, reason) in rows {
        groups
            .entry((conversation, user, reason))
            .or_default()
            .push(device);
    }
    for ((conversation, user, reason), devices) in groups {
        end_devices_in(chat, user, conversation, &devices, reason).await?;
    }
    Ok(found)
}

/// A pending add whose device no longer verifies (revoked, expired, at an old identity seq, or a
/// certificate that fails) is dropped: a device is added only when it verifies (DECISIONS
/// Revision 47). Each conversation is its own transaction that takes the user's row and then
/// the conversation's, in ascending conversation order like the hook, and verifies the device
/// again under those locks, so an add made after the first read is never dropped for what that
/// read saw.
async fn drop_unverified_adds(chat: &Chat) -> Result<u64, sqlx::Error> {
    let candidates: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT p.conversation_id, p.device_id, d.user_id FROM pending_device_adds p \
         JOIN devices d ON d.id = p.device_id ORDER BY p.conversation_id, p.device_id LIMIT $1",
    )
    .bind(BATCH * 5)
    .fetch_all(&chat.inner.pool)
    .await?;
    let mut dropped = 0;
    for (conversation, device, user) in candidates {
        if verified_devices(chat, &[user])
            .await?
            .get(&user)
            .is_some_and(|d| d.contains(&device))
        {
            continue;
        }
        let mut tx = chat.inner.pool.begin().await?;
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
            .bind(user)
            .execute(&mut *tx)
            .await?;
        sqlx::query("SELECT 1 FROM conversations WHERE id = $1 FOR UPDATE")
            .bind(conversation)
            .execute(&mut *tx)
            .await?;
        // Under the locks, once more: the device may verify now.
        if verified_devices(chat, &[user])
            .await?
            .get(&user)
            .is_some_and(|d| d.contains(&device))
        {
            continue;
        }
        dropped += sqlx::query(
            "DELETE FROM pending_device_adds WHERE conversation_id = $1 AND device_id = $2",
        )
        .bind(conversation)
        .bind(device)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
    }
    Ok(dropped)
}

/// Every live device of a requested or accepted member that is neither a leaf nor a pending add
/// gets an open pending add, when it verifies. Read in keyset pages, so a device that never
/// verifies is passed over and holds nothing up.
async fn missing_adds(chat: &Chat) -> Result<usize, sqlx::Error> {
    let mut added = 0;
    let mut after = (0_i64, 0_i64);
    let mut verified: HashMap<i64, Vec<i64>> = HashMap::new();
    loop {
        let page: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT m.conversation_id, d.id, d.user_id FROM conversation_members m \
             JOIN devices d ON d.user_id = m.user_id \
             JOIN identities i ON i.user_id = d.user_id AND i.seq = d.identity_seq \
             JOIN users u ON u.id = d.user_id AND u.state <> 2 \
             WHERE m.state IN (0, 1) AND d.revoked_at IS NULL AND d.certified_at IS NOT NULL \
               AND d.expires_at_ms >= $1 \
               AND NOT EXISTS (SELECT 1 FROM conversation_devices cd \
                   WHERE cd.conversation_id = m.conversation_id AND cd.device_id = d.id \
                     AND NOT cd.stale) \
               AND NOT EXISTS (SELECT 1 FROM pending_device_adds p \
                   WHERE p.conversation_id = m.conversation_id AND p.device_id = d.id) \
               AND (m.conversation_id, d.id) > ($2, $3) \
             ORDER BY m.conversation_id, d.id LIMIT $4",
        )
        .bind(now_ms())
        .bind(after.0)
        .bind(after.1)
        .bind(BATCH)
        .fetch_all(&chat.inner.pool)
        .await?;
        let Some(last) = page.last().copied() else {
            return Ok(added);
        };
        for (conversation, device, user) in page {
            let known = match verified.get(&user) {
                Some(known) => known,
                None => {
                    let mut one = verified_devices(chat, &[user]).await?;
                    verified
                        .entry(user)
                        .or_insert(one.remove(&user).unwrap_or_default())
                }
            };
            if known.contains(&device) {
                add_device(chat, user, device, conversation).await?;
                added += 1;
            }
        }
        after = (last.0, last.1);
    }
}

/// Pushes the open pending adds (no claim, or a claim that ran out) and every pending removal
/// again to the devices that may commit them.
async fn repush(chat: &Chat) -> Result<(), sqlx::Error> {
    let adds: Vec<(i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT p.conversation_id, p.device_id, d.user_id, p.readd \
         FROM pending_device_adds p JOIN devices d ON d.id = p.device_id \
         JOIN users u ON u.id = d.user_id AND u.state <> 2 \
         WHERE (p.claimed_until IS NULL OR p.claimed_until < now()) \
         ORDER BY p.conversation_id, p.device_id LIMIT $1",
    )
    .bind(PUSH_LIMIT)
    .fetch_all(&chat.inner.pool)
    .await?;
    let mut by_conversation: BTreeMap<i64, Vec<(i64, i64, bool)>> = BTreeMap::new();
    for (conversation, device, user, readd) in adds {
        by_conversation
            .entry(conversation)
            .or_default()
            .push((device, user, readd));
    }
    for (conversation, rows) in by_conversation {
        push_pending_adds(chat, conversation, &rows).await;
    }
    let removals: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT conversation_id, device_id FROM pending_removals \
         ORDER BY conversation_id, device_id LIMIT $1",
    )
    .bind(PUSH_LIMIT)
    .fetch_all(&chat.inner.pool)
    .await?;
    let mut by_conversation: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (conversation, device) in removals {
        by_conversation
            .entry(conversation)
            .or_default()
            .push(device);
    }
    for (conversation, devices) in by_conversation {
        push_pending_removal(chat, conversation, &devices).await;
    }
    Ok(())
}
