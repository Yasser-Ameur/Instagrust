//! Data export and deletion (DESIGN 4.2.16, 4.4.3 "Privacy", 6.2).
//!
//! - `POST /me/export` queues an export, `GET /me/export/{export_id}` reports it and hands out
//!   the link, and the job `user.export` builds the archive from what every crate holds about
//!   the user (their `export_user` and `Media::export_files`), writes it as a ustar file into
//!   the blob store and keeps one reference on its `blobs` row until `exports.expire` gives it
//!   back.
//! - `DELETE /me` (step up) marks the user pending deletion through the Accounts hook and
//!   appends its audit row last; `POST /me/restore` undoes it until the date it promised; the
//!   job `user.purge` purges every user whose date has passed, crate by crate in the order of
//!   DESIGN 6.2, each hook idempotent, so a purge that stops is finished by the next run.
//!
//! Lock order. Every statement here that locks takes the user's `users` row first and no other
//! `users` row (DECISIONS Revision 28), then this crate's `exports` rows in id order, then
//! `blobs` rows; the audit row is appended last, after the Accounts hook (Revision 36).

use std::sync::{Arc, OnceLock};

use sn_core::{ApiError, Id, IdGen, Timestamp};

mod deletion;
mod expire;
mod export;
mod purge;
mod routes;
pub mod tar;

pub use routes::router;

/// How many export rows or users one run of a job takes in one batch.
const BATCH: i64 = 100;
/// The extension of an export archive in the blob store (`sn_store::Ext::Tar`, stored as 6).
const TAR_EXT: i16 = 6;

#[derive(Clone)]
pub struct Privacy {
    inner: Arc<Inner>,
}

struct Inner {
    pool: sqlx::PgPool,
    ids: Arc<IdGen>,
    accounts: sn_accounts::Accounts,
    graph: sn_graph::Graph,
    social: sn_social::Social,
    media: sn_media::Media,
    devices: sn_devices::Devices,
    chat: sn_chat::Chat,
    safety: sn_safety::Safety,
    store: Arc<dyn sn_store::BlobStore>,
    keys: Arc<sn_store::KeyDeriver>,
    jobs: sn_jobs::JobQueue,
    /// Step 7 of the purge (DESIGN 6.2): not in the signature of `new`, set once by the wiring.
    events: OnceLock<sn_events::EventLog>,
    grace_days: u32,
    export_ttl_days: u32,
    public_media_prefix: String,
}

impl Privacy {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature of DESIGN 4.2.16, which sn-api calls"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        graph: sn_graph::Graph,
        social: sn_social::Social,
        media: sn_media::Media,
        devices: sn_devices::Devices,
        chat: sn_chat::Chat,
        safety: sn_safety::Safety,
        store: Arc<dyn sn_store::BlobStore>,
        keys: Arc<sn_store::KeyDeriver>,
        jobs: sn_jobs::JobQueue,
        cfg: &sn_core::SafetyConfig,
        public_media_prefix: &str,
    ) -> Privacy {
        Privacy {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                graph,
                social,
                media,
                devices,
                chat,
                safety,
                store,
                keys,
                jobs,
                events: OnceLock::new(),
                grace_days: cfg.deletion_grace_days,
                export_ttl_days: cfg.export_ttl_days,
                public_media_prefix: public_media_prefix.to_owned(),
            }),
        }
    }

    /// The event log, whose `purge_user` is step 7 of the purge order. `EventLog` is not an
    /// argument of `new` (DESIGN 4.2.16 does not list it), and sn-accounts cannot call it, so
    /// the wiring hands it over once; a second call is ignored with a warning. Until it is set a
    /// purge stops before step 7 and the job fails, retried, rather than skip the step.
    pub fn set_events(&self, events: sn_events::EventLog) {
        if self.inner.events.set(events).is_err() {
            tracing::warn!("the event log of sn-privacy was set already");
        }
    }

    /// user.export, user.purge and exports.expire (DESIGN 4.11).
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        let mut out = export::handlers(&self.inner);
        out.extend(purge::handlers(&self.inner));
        out.extend(expire::handlers(&self.inner));
        out
    }
}

/// RFC 3339, the form of every time in an answer.
pub(crate) fn rfc3339(t: Timestamp) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub(crate) fn db(context: &'static str) -> impl Fn(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(sn_core::ErrorCode::NotFound, "not found")
}

/// Takes one reference off the blob of an export, as `Media` does for its own: a count that
/// reaches 0 sets `zero_since`, and `blob.gc` removes the row and the file after an hour. False
/// when the row is not there.
pub(crate) async fn lower_blob(
    conn: &mut sqlx::PgConnection,
    key: &[u8],
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE blobs SET refcount = refcount - 1, \
         zero_since = CASE WHEN refcount - 1 = 0 THEN now() ELSE zero_since END \
         WHERE key = $1 AND ext = $2 AND refcount > 0",
    )
    .bind(key)
    .bind(TAR_EXT)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Removes the archive files whose references were just given back, once that commit is in: an
/// export is one user's data and its link is gone, so the file does not wait for the hour of
/// `blob.gc`, which stays the net for a file this misses. A file already absent is Ok, a blob
/// someone holds again is left, and a failure is logged and left to the net.
pub(crate) async fn remove_archives(inner: &Inner, keys: &[Vec<u8>]) {
    for key in keys {
        let held: Result<Option<i32>, sqlx::Error> =
            sqlx::query_scalar("SELECT refcount FROM blobs WHERE key = $1 AND ext = $2")
                .bind(key)
                .bind(TAR_EXT)
                .fetch_optional(&inner.pool)
                .await;
        if !matches!(held, Ok(None | Some(0))) {
            continue;
        }
        let Ok(bytes) = <[u8; 32]>::try_from(key.as_slice()) else {
            continue;
        };
        let name = sn_store::BlobName {
            key: sn_store::BlobKey(bytes),
            ext: sn_store::Ext::Tar,
        };
        if let Err(e) = inner.store.delete(name).await {
            tracing::warn!(error = %e, "an export archive was not removed; blob.gc will");
        }
    }
}

impl Inner {
    /// The audit row, appended in the caller's transaction after its last write.
    pub(crate) async fn audit(
        &self,
        conn: &mut sqlx::PgConnection,
        actor: Option<Id>,
        action: &'static str,
        user_id: Id,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sn_db::audit::append(
            conn,
            &self.ids,
            sn_db::audit::AuditEntry {
                actor_id: actor,
                action,
                object_type: "user",
                object_id: user_id,
                detail,
            },
        )
        .await
        .map(|_| ())
    }
}
