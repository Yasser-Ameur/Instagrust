//! Chat on the server (DESIGN 4.2.13, 4.10): conversations and who is in them, the pending adds
//! and removals that tell member devices which MLS leaves to add or remove, the reaction to
//! device changes, the `chat.reconcile` job, and messaging: sending and fetching ciphertext,
//! welcomes, claims, rejoin, attachments and the `chat.gc` job (DESIGN 4.10.4).
//!
//! The server never reads a message. It records who may be in a conversation and which devices
//! are leaves of its MLS group, and every add follows the one rule of ADR-55: a device is added
//! only through a `pending_device_adds` row, which `POST /conversations`, `POST .../members` and
//! `POST .../reopen` create pre-claimed by the caller's device for 10 minutes, and which a new
//! certified device or a rejoin creates unclaimed.
//!
//! Lock order (DECISIONS Revision 53, on top of Revision 28): the `users` rows the write touches
//! in ascending id order (`FOR KEY SHARE`, `FOR UPDATE` for a purge's own row), then the
//! conversation rows in ascending id order (`FOR UPDATE`), then the rows that hang off them, and
//! the audit lock (7001) last. Chat writes no audit row, so 7001 is never taken here.

use std::sync::Arc;

use sn_core::{ApiError, ErrorCode, Id, IdGen, Timestamp};

mod adds;
mod attachments;
mod conversations;
mod devicechange;
mod gc;
mod lifecycle;
mod messaging;
pub mod mls_header;
mod msgroutes;
mod pending;
mod reconcile;
mod routes;
mod socket;
mod view;

pub use messaging::push_frame;
pub use routes::router;
pub use view::{ConversationView, MemberView};

/// `conversation_members.state`.
pub(crate) const REQUESTED: i16 = 0;
pub(crate) const ACCEPTED: i16 = 1;
pub(crate) const LEFT: i16 = 2;
pub(crate) const DECLINED: i16 = 3;
pub(crate) const REMOVED: i16 = 4;

/// `pending_removals.reason`.
pub(crate) const REASON_REVOKED: i16 = 1;
pub(crate) const REASON_LEFT: i16 = 2;
pub(crate) const REASON_REMOVED: i16 = 3;
pub(crate) const REASON_DECLINED: i16 = 4;
pub(crate) const REASON_RESET: i16 = 5;

/// How long a pending add made by a create, a member add or a reopen stays claimed by the
/// caller's device (DESIGN 4.10.4 step 6).
pub(crate) const PRECLAIM_MINUTES: i32 = 10;

#[derive(Clone)]
pub struct Chat {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) pool: sqlx::PgPool,
    pub(crate) ids: Arc<IdGen>,
    pub(crate) accounts: sn_accounts::Accounts,
    /// The relationship rules run in SQL on the write's own connection now; the handle stays
    /// for DESIGN 4.2.13's constructor.
    #[allow(dead_code, reason = "kept for the constructor of DESIGN 4.2.13")]
    pub(crate) graph: sn_graph::Graph,
    pub(crate) devices: sn_devices::Devices,
    pub(crate) media: sn_media::Media,
    pub(crate) hub: sn_hub::Hub,
    pub(crate) max_group_members: usize,
    pub(crate) settings: messaging::Settings,
    /// `sn_rate_limited_total{action="chat_send"}`.
    pub(crate) send_limited: sn_core::Counter,
    /// `sn_rate_limited_total{action="conversation_create"}`.
    pub(crate) limited: sn_core::Counter,
}

impl Chat {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature is DESIGN 4.2.13's, copied literally"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        graph: sn_graph::Graph,
        devices: sn_devices::Devices,
        media: sn_media::Media,
        hub: sn_hub::Hub,
        cfg: &sn_core::ChatConfig,
        metrics: sn_core::Metrics,
    ) -> Chat {
        Chat {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                graph,
                devices,
                media,
                hub,
                max_group_members: usize::try_from(cfg.max_group_members).unwrap_or(usize::MAX),
                settings: messaging::Settings::of(cfg),
                send_limited: metrics.counter("sn_rate_limited_total", &[("action", "chat_send")]),
                limited: metrics.counter(
                    "sn_rate_limited_total",
                    &[("action", "conversation_create")],
                ),
            }),
        }
    }

    /// Whether the user is a requested or accepted member of the conversation.
    pub async fn is_member(&self, user_id: Id, conversation_id: Id) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_members \
             WHERE conversation_id = $1 AND user_id = $2 AND state IN (0, 1))",
        )
        .bind(conversation_id.as_i64())
        .bind(user_id.as_i64())
        .fetch_one(&self.inner.pool)
        .await
    }

    /// The reaction to what sn-devices tells after a commit (DESIGN 4.10.6): a certified device
    /// gets a pending add in every conversation of its user, a revoked device and every device of
    /// a reset identity get pending removals. Idempotent, so the hook and `chat.reconcile` can
    /// both run it. sn-api wires it to `Devices::set_on_device_change`.
    pub async fn on_device_change(
        &self,
        change: sn_devices::DeviceChange,
    ) -> Result<(), sqlx::Error> {
        devicechange::on_device_change(self, change).await
    }

    /// Step 2 of the purge (DESIGN 6.2): the user's memberships and pending rows. The user's row
    /// is locked first and no other `users` row (DECISIONS Revision 28). An unknown or purged
    /// user is Ok and writes nothing.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        lifecycle::purge_user(self, user_id).await
    }

    /// Drops the pending adds of the user's devices that no member device holds, in the caller's
    /// transaction, which holds the user's row (the deletion request, PRD R49): no other device
    /// lists them or is told about them while the user is pending. The reconcile makes them
    /// again after a restore. An add a member device holds is mid commit and stays.
    pub async fn drop_unclaimed_adds(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
    ) -> Result<u64, sqlx::Error> {
        lifecycle::drop_unclaimed_adds(conn, user_id).await
    }

    /// Conversation ids and membership, never ciphertext:
    /// `{"conversations":[{"id","is_direct","state","joined_at","members":[{"user_id","state"}]}]}`.
    pub async fn export_user(&self, user_id: Id) -> Result<serde_json::Value, sqlx::Error> {
        lifecycle::export_user(self, user_id).await
    }

    /// `chat.reconcile` and `chat.gc`.
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        let mut all = reconcile::handlers(self);
        all.push(self.collector());
        all
    }

    /// `chat.gc` alone: it deletes stored ciphertext past its retention, which must go whether or
    /// not chat is switched on, since what was stored while it was on stays in the database.
    pub fn collector(&self) -> Arc<dyn sn_jobs::JobHandler> {
        gc::handler(self)
    }
}

pub(crate) fn rfc3339(t: Timestamp) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such conversation")
}

pub(crate) fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}
