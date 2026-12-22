//! The `chat.gc` job (DESIGN 4.10.10, 4.11): ciphertext lives only as long as a device may still
//! need it. It deletes
//!
//! - messages older than `chat.message_retention_days`, and messages every device that could
//!   still read them has acknowledged (a device blocks a message when it is a leaf that is not
//!   stale and not revoked, has no removal recorded, was added at or before the message and has
//!   not acknowledged it; the sender's device is one such device, so a message is kept until its
//!   sender has also read the conversation that far),
//! - welcomes older than the retention,
//! - attachment registrations older than the retention, giving the blobs back to their uploaders,
//! - and clears pending add claims that ran out.
//!
//! Each conversation is its own transaction holding its row `FOR UPDATE`, taken in ascending
//! order, so a send, an ack or a rejoin waits for one conversation at most, never for the run.
//! Every step is safe to repeat.

use std::sync::Arc;
use std::time::Duration;

use sn_core::Id;
use sn_jobs::{ClaimedJob, JobError, JobHandler};
use sn_store::{BlobKey, BlobName, Ext};

use crate::Chat;

/// Rows or conversations one page reads.
const BATCH: i64 = 500;

struct Gc {
    chat: Chat,
}

pub(crate) fn handler(chat: &Chat) -> Arc<dyn JobHandler> {
    Arc::new(Gc { chat: chat.clone() })
}

impl JobHandler for Gc {
    fn kind(&self) -> &'static str {
        "chat.gc"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            run(&self.chat)
                .await
                .map_err(|e| JobError::Retryable(format!("collecting chat garbage: {e}")))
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
    let rows = messages(chat).await?;
    let claims = claims(chat).await?;
    let joins = welcomes(chat).await?;
    let blobs = attachments(chat).await?;
    tracing::info!(rows, claims, joins, blobs, "chat collected");
    Ok(())
}

/// Conversations in ascending id order, a page at a time, for those `sql` selects: it takes the
/// last id seen and the page size.
async fn conversations(
    chat: &Chat,
    sql: &'static str,
    after: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(sql)
        .bind(after)
        .bind(BATCH)
        .fetch_all(&chat.inner.pool)
        .await
}

async fn messages(chat: &Chat) -> Result<u64, sqlx::Error> {
    let days = chat.inner.settings.retention_days;
    let mut deleted = 0;
    let mut after = 0;
    loop {
        let page = conversations(
            chat,
            "SELECT DISTINCT conversation_id FROM chat_messages WHERE conversation_id > $1 \
             ORDER BY conversation_id LIMIT $2",
            after,
        )
        .await?;
        let Some(last) = page.last().copied() else {
            return Ok(deleted);
        };
        for conversation in page {
            let mut tx = chat.inner.pool.begin().await?;
            let live: Option<i64> =
                sqlx::query_scalar("SELECT id FROM conversations WHERE id = $1 FOR UPDATE")
                    .bind(conversation)
                    .fetch_optional(&mut *tx)
                    .await?;
            if live.is_some() {
                deleted += sqlx::query(
                    "DELETE FROM chat_messages m WHERE m.conversation_id = $1 AND ( \
                        m.created_at < now() - make_interval(days => $2) \
                        OR NOT EXISTS ( \
                            SELECT 1 FROM conversation_devices cd \
                            JOIN devices d ON d.id = cd.device_id AND d.revoked_at IS NULL \
                            WHERE cd.conversation_id = m.conversation_id AND NOT cd.stale \
                              AND cd.added_at_seq <= m.seq AND cd.acked_seq < m.seq \
                              AND NOT EXISTS (SELECT 1 FROM pending_removals r \
                                  WHERE r.conversation_id = cd.conversation_id \
                                    AND r.device_id = cd.device_id)))",
                )
                .bind(conversation)
                .bind(days)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            }
            tx.commit().await?;
        }
        after = last;
    }
}

/// Claims that ran out are cleared, so the listing and the next claim see a plain open add.
async fn claims(chat: &Chat) -> Result<u64, sqlx::Error> {
    let mut cleared = 0;
    let mut after = 0;
    loop {
        let page = conversations(
            chat,
            "SELECT DISTINCT conversation_id FROM pending_device_adds \
             WHERE conversation_id > $1 AND claimed_until < now() \
             ORDER BY conversation_id LIMIT $2",
            after,
        )
        .await?;
        let Some(last) = page.last().copied() else {
            return Ok(cleared);
        };
        for conversation in page {
            let mut tx = chat.inner.pool.begin().await?;
            let live: Option<i64> =
                sqlx::query_scalar("SELECT id FROM conversations WHERE id = $1 FOR UPDATE")
                    .bind(conversation)
                    .fetch_optional(&mut *tx)
                    .await?;
            if live.is_some() {
                cleared += sqlx::query(
                    "UPDATE pending_device_adds SET claimed_by = NULL, claimed_until = NULL \
                     WHERE conversation_id = $1 AND claimed_until < now()",
                )
                .bind(conversation)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            }
            tx.commit().await?;
        }
        after = last;
    }
}

async fn welcomes(chat: &Chat) -> Result<u64, sqlx::Error> {
    let days = chat.inner.settings.retention_days;
    let mut deleted = 0;
    loop {
        let n = sqlx::query(
            "DELETE FROM chat_welcomes WHERE id IN ( \
                SELECT id FROM chat_welcomes WHERE created_at < now() - make_interval(days => $1) \
                ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED)",
        )
        .bind(days)
        .bind(BATCH)
        .execute(&chat.inner.pool)
        .await?
        .rows_affected();
        deleted += n;
        if n < u64::try_from(BATCH).unwrap_or(u64::MAX) {
            return Ok(deleted);
        }
    }
}

/// An expired registration is released under its uploader's row lock and deleted; one another
/// run holds is skipped. A registration that sn-media no longer knows (released by hand) is just
/// deleted.
async fn attachments(chat: &Chat) -> Result<u64, sqlx::Error> {
    let days = chat.inner.settings.retention_days;
    let mut released = 0;
    loop {
        let page: Vec<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT blob_key, uploader_id FROM attachment_blobs \
             WHERE created_at < now() - make_interval(days => $1) \
             ORDER BY created_at, blob_key LIMIT $2",
        )
        .bind(days)
        .bind(BATCH)
        .fetch_all(&chat.inner.pool)
        .await?;
        if page.is_empty() {
            return Ok(released);
        }
        let mut progressed = false;
        for (key, uploader) in page {
            let Ok(key) = <[u8; 32]>::try_from(key.as_slice()) else {
                continue;
            };
            let mut tx = chat.inner.pool.begin().await?;
            sqlx::query("SELECT id FROM users WHERE id = $1 FOR KEY SHARE")
                .bind(uploader)
                .fetch_optional(&mut *tx)
                .await?;
            let held: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT blob_key FROM attachment_blobs WHERE blob_key = $1 \
                 FOR UPDATE SKIP LOCKED",
            )
            .bind(key.to_vec())
            .fetch_optional(&mut *tx)
            .await?;
            if held.is_some() {
                let name = BlobName {
                    key: BlobKey(key),
                    ext: Ext::Bin,
                };
                // Not found: the registration was given back some other way.
                let _ = chat
                    .inner
                    .media
                    .release_blob(&mut tx, Id::from_i64(uploader), name)
                    .await;
                sqlx::query("DELETE FROM attachment_blobs WHERE blob_key = $1")
                    .bind(key.to_vec())
                    .execute(&mut *tx)
                    .await?;
                released += 1;
                progressed = true;
            }
            tx.commit().await?;
        }
        if !progressed {
            return Ok(released);
        }
    }
}
