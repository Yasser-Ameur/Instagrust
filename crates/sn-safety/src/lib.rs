//! Report intake, notices and moderation (DESIGN 4.2.15, 4.3.8, 4.4.3 "Safety"): the in app
//! report of a post, comment, user or message, the public notice of DSA Article 16 with its
//! status link, the statements of reasons a user received, the moderators' queue, decisions,
//! evidence holds and audit page, a user's purge and export of this crate's rows, and the jobs
//! `reports.prune`, `audit.verify` and `audit.prune`.
//!
//! What a report or notice holds is personal data with legal weight, so every text is bounded
//! before any statement runs, and nothing written here is shown to anyone but its author: the
//! notice status answers state and decision only, a statement is answered in the shape of
//! `StatementView` alone, and no route names a reporter to the reported user.
//!
//! Lock order. A report takes the reporter's `users` row `FOR KEY SHARE` as the first statement
//! of its transaction, then inserts the row by one statement that reads the target's visibility
//! in its own snapshot; the row's foreign key needs no new lock, and a report whose reporter was
//! purged meanwhile answers 401. The purge takes the user's row `FOR UPDATE` first and no other
//! `users` row, as every purge does (DECISIONS Revision 28), then the user's reports in id order,
//! the order `reports.prune` takes its batch in. A notice locks nothing: its row references no
//! user. Intake appends nothing to the audit log, which names no report or notice action
//! (DESIGN 4.3.1); every moderator's decision, view and mapping is audited, the audit row last
//! in its transaction (the order of a decision is in `moderation`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use sn_core::{Id, IdGen};

mod audit;
mod ceiling;
mod decided;
mod intake;
mod lifecycle;
mod mod_routes;
mod moderation;
mod prune;
mod routes;

pub use audit::{ACCEPT_FILE, ANCHOR_FILE};
pub use intake::Category;
pub use routes::router;

/// Called after the commit of a suspension with the suspended user, so the wiring closes their
/// sockets (`Hub::close_user`, DECISIONS Revision 36).
pub type OnSuspend = Arc<dyn Fn(Id) + Send + Sync>;

/// The port through which sn-safety reaches chat. sn-api implements it over sn_chat::Chat;
/// without chat NoChatYet answers Ok(false) and Ok(MessageEvidence::Unreadable), so
/// message reports answer 404.
pub trait ChatEvidence: Send + Sync + 'static {
    fn is_member<'a>(
        &'a self,
        user_id: Id,
        conversation_id: Id,
    ) -> sn_core::BoxFut<'a, Result<bool, sqlx::Error>>;
    /// Message `seq` of the conversation as `reporter_id` could have read it (THREAT-MODEL
    /// section 6, row Message envelope): Unreadable when the seq was never sent (below 1 or not
    /// below the conversation's `next_seq`) or when no device of the reporter in
    /// `conversation_devices` has `added_at_seq <= seq`; otherwise the envelope if chat still
    /// retains it, else Gone.
    fn envelope<'a>(
        &'a self,
        reporter_id: Id,
        conversation_id: Id,
        seq: i64,
    ) -> sn_core::BoxFut<'a, Result<MessageEvidence, sqlx::Error>>;
}

/// What [`ChatEvidence::envelope`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageEvidence {
    /// Never sent, or sent before any device of the reporter could read it: the report answers
    /// 404 as for a non member, and nothing is written.
    Unreadable,
    /// Readable by the reporter, but chat no longer retains the envelope (acked by every device
    /// or past its retention): the report is stored without a copy.
    Gone,
    /// The retained envelope, copied into the report.
    Retained(Envelope),
}

/// A retained envelope: the sender's device and, while that device's row exists, its user; the
/// epoch; the MLS body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub sender_device_id: Id,
    pub sender_user_id: Option<Id>,
    pub epoch: i64,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub struct Safety {
    inner: Arc<Inner>,
}

struct Inner {
    pool: sqlx::PgPool,
    ids: Arc<IdGen>,
    accounts: sn_accounts::Accounts,
    graph: sn_graph::Graph,
    social: sn_social::Social,
    media: sn_media::Media,
    /// Where a decision queues what follows it (`moderation.decided`).
    jobs: sn_jobs::JobQueue,
    chat: Arc<dyn ChatEvidence>,
    report_retention_days: u32,
    audit_retention_days: u32,
    evidence_hold_days: u32,
    /// The state directory (`storage.root`) holding the audit anchor; set once by the wiring.
    state_dir: OnceLock<PathBuf>,
    /// `audit.verify` and `audit.prune` read and write the anchor one at a time.
    anchor_lock: tokio::sync::Mutex<()>,
    /// `sn_audit_chain_broken`: 1 while the last verification found the log changed, 0 when it
    /// found it intact, -1 before the first verification of this process.
    chain_broken: sn_core::Gauge,
    on_suspend: OnceLock<OnSuspend>,
    /// `http.public_origin` without a trailing slash, the start of every status link.
    public_origin: String,
    /// The same origin parsed, which a notice's URL must match to be mapped; None when it does
    /// not parse, and then no URL is mapped.
    origin: Option<url::Origin>,
    urgent: sn_core::Counter,
    limited_report: sn_core::Counter,
    limited_notice: sn_core::Counter,
    /// `notice_ceiling`, the budget of every notice together.
    ceiling: ceiling::Ceiling,
}

impl Safety {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature of DESIGN 4.2.15, which sn-api calls"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        graph: sn_graph::Graph,
        social: sn_social::Social,
        media: sn_media::Media,
        jobs: sn_jobs::JobQueue,
        chat: Arc<dyn ChatEvidence>,
        cfg: &sn_core::SafetyConfig,
        public_origin: &str,
        metrics: sn_core::Metrics,
    ) -> Safety {
        let public_origin = public_origin.trim_end_matches('/').to_owned();
        let origin = url::Url::parse(&public_origin)
            .ok()
            .map(|u| u.origin())
            .filter(url::Origin::is_tuple);
        Safety {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                graph,
                social,
                media,
                jobs,
                chat,
                report_retention_days: cfg.report_retention_days,
                audit_retention_days: cfg.audit_retention_days,
                evidence_hold_days: cfg.evidence_hold_days,
                state_dir: OnceLock::new(),
                anchor_lock: tokio::sync::Mutex::new(()),
                chain_broken: {
                    // -1 until the first verification of this process: unknown, not intact.
                    let g = metrics.gauge("sn_audit_chain_broken", &[]);
                    g.set(-1);
                    g
                },
                on_suspend: OnceLock::new(),
                public_origin,
                origin,
                urgent: metrics.counter("sn_urgent_reports_total", &[]),
                limited_report: metrics.counter("sn_rate_limited_total", &[("action", "report")]),
                limited_notice: metrics.counter("sn_rate_limited_total", &[("action", "notice")]),
                ceiling: ceiling::Ceiling::new(),
            }),
        }
    }

    /// reports.prune, audit.verify and audit.prune (DESIGN 4.11).
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        let mut out = prune::handlers(&self.inner.pool, self.inner.report_retention_days);
        out.extend(audit::handlers(&self.inner));
        out.extend(decided::handlers(&self.inner));
        out
    }

    /// The state directory (`storage.root`) where `audit.verify` keeps its anchor,
    /// [`ANCHOR_FILE`]. Without it the jobs verify the chain alone and warn. A second call is
    /// ignored with a warning.
    pub fn set_state_dir(&self, dir: &Path) {
        if self.inner.state_dir.set(dir.to_owned()).is_err() {
            tracing::warn!("the state directory of sn-safety was set already");
        }
    }

    /// The hook called after a suspension commits. A second call is ignored with a warning.
    pub fn set_on_suspend(&self, hook: OnSuspend) {
        if self.inner.on_suspend.set(hook).is_err() {
            tracing::warn!("the suspension hook of sn-safety was set already");
        }
    }

    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        &self.inner.pool
    }
}
