//! Moderation (DESIGN 4.4.3 "Safety"): the decisions of `POST /mod/actions`, the
//! statement of reasons each restriction carries, the decided reports, the evidence holds and
//! blocked hashes, the queue, the target mapping of a notice, the moderators' post view and the
//! audit page.
//!
//! The order of one action's transaction (DECISIONS Revisions 28, 35 and 36, and 48 here):
//! 1. the owner's `users` row, first, for every decision about an owner (a dismissal included),
//!    in the mode the hook takes it: `FOR UPDATE` for a suspension, `FOR NO KEY UPDATE`
//!    otherwise; nothing is held before it, so two decisions about one owner run in turn;
//! 2. under it, before any hook, the owner's role (a moderator's account or content is refused)
//!    and the reports decided, read open: sn-social puts a removed comment's count delta in
//!    memory before the commit, so nothing may refuse the action after its hook;
//! 3. at most one hook: `Social::remove_by_moderation`, `Social::restrict_post`,
//!    `Accounts::suspend`, or `Accounts::set_restricted`, each of which takes the owner's row
//!    again, held already; then the reports decided, locked in id order, the order the reporter
//!    purge and `reports.prune` take them in;
//! 4. the action and its statement in one statement, so no restriction exists without its
//!    statement; the links; the reports' decision; the statement's notification to the owner,
//!    whose row is held already;
//! 5. the evidence holds and blocked hashes (sn-media's rows);
//! 6. the audit rows, last, so the audit lock 7001 is the last lock taken.
//!
//! No other user's `users` row is touched in the transaction: the reporters' `report_decision`
//! notifications reference their rows, so the job `moderation.decided` (queued in the
//! transaction, `decided`) writes them, each in a transaction of its own. Written inside, a
//! reporter's purge (users row, then the reporter's reports) and a block between the reporter
//! and the owner (both rows `FOR UPDATE`, ascending) each closed a cycle with the action.

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Timestamp};
use sn_db::audit::{AuditEntry, append};
use sn_graph::{NewNotification, NotificationKind};
use sn_social::TargetType;
use sqlx::PgConnection;

use crate::Safety;
use crate::decided::FollowUp;
use crate::intake::{Category, invalid, not_found, rfc3339};

/// What a moderator decides (moderation_actions.action).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i16)]
pub(crate) enum Decision {
    Remove = 1,
    Restrict = 2,
    SuspendUser = 3,
    Dismiss = 4,
    /// Closes the reports on a target its owner deleted, or whose owner was purged: no hook, no
    /// statement, the reports dismissed as no longer available.
    CloseGone = 5,
}

impl Decision {
    pub(crate) fn from_name(name: &str) -> Option<Decision> {
        match name {
            "remove" => Some(Decision::Remove),
            "restrict" => Some(Decision::Restrict),
            "suspend_user" => Some(Decision::SuspendUser),
            "dismiss" => Some(Decision::Dismiss),
            "close_gone" => Some(Decision::CloseGone),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Decision::Remove => "remove",
            Decision::Restrict => "restrict",
            Decision::SuspendUser => "suspend_user",
            Decision::Dismiss => "dismiss",
            Decision::CloseGone => "close_gone",
        }
    }

    /// Remove, restrict and suspend restrict the owner, and carry a statement of reasons.
    fn restricts(self) -> bool {
        matches!(
            self,
            Decision::Remove | Decision::Restrict | Decision::SuspendUser
        )
    }
}

/// The ground of a decision (moderation_actions.ground).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i16)]
pub(crate) enum Ground {
    IllegalContent = 1,
    Terms = 2,
}

impl Ground {
    pub(crate) fn from_name(name: &str) -> Option<Ground> {
        match name {
            "illegal_content" => Some(Ground::IllegalContent),
            "terms" => Some(Ground::Terms),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Ground::IllegalContent => "illegal_content",
            Ground::Terms => "terms",
        }
    }
}

/// The target of an action. A message or a notice whose URL names nothing on this server has no
/// id of its own: the report stands for it, and `target_id` is that report's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActionTarget {
    Post,
    Comment,
    Note,
    User,
    Message,
    Instant,
    Unknown,
}

impl ActionTarget {
    pub(crate) fn from_name(name: &str) -> Option<ActionTarget> {
        match name {
            "post" => Some(ActionTarget::Post),
            "comment" => Some(ActionTarget::Comment),
            "note" => Some(ActionTarget::Note),
            "user" => Some(ActionTarget::User),
            "message" => Some(ActionTarget::Message),
            "instant" => Some(ActionTarget::Instant),
            "unknown" => Some(ActionTarget::Unknown),
            _ => None,
        }
    }

    pub(crate) fn social(self) -> TargetType {
        match self {
            ActionTarget::Post => TargetType::Post,
            ActionTarget::Comment => TargetType::Comment,
            ActionTarget::Note => TargetType::Note,
            ActionTarget::User => TargetType::User,
            ActionTarget::Message => TargetType::Message,
            ActionTarget::Instant => TargetType::Instant,
            ActionTarget::Unknown => TargetType::Unknown,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            ActionTarget::Post => "post",
            ActionTarget::Comment => "comment",
            ActionTarget::Note => "note",
            ActionTarget::User => "user",
            ActionTarget::Message => "message",
            ActionTarget::Instant => "instant",
            ActionTarget::Unknown => "unknown",
        }
    }

    /// Whether the target is a report standing for content without an id here.
    fn is_report(self) -> bool {
        matches!(self, ActionTarget::Message | ActionTarget::Unknown)
    }
}

/// A validated `POST /mod/actions` body.
pub(crate) struct NewAction {
    pub(crate) target: ActionTarget,
    pub(crate) target_id: Id,
    pub(crate) decision: Decision,
    pub(crate) ground: Ground,
    pub(crate) reference: String,
    pub(crate) facts: String,
    /// Distinct, ascending.
    pub(crate) report_ids: Vec<Id>,
    pub(crate) block_reupload: bool,
    pub(crate) preserve: bool,
}

/// Which decisions a target takes: a post every one; a comment or a note no restriction (restriction is a
/// property of posts and users, CONTEXT); a user no removal (an account is suspended, not
/// removed); a message no removal (the server cannot remove an end to end encrypted message, it
/// restricts or suspends its sender); an unmapped notice only a dismissal. Re-upload blocking
/// needs the removed post's media.
pub(crate) fn check_combination(a: &NewAction) -> Result<(), ApiError> {
    use ActionTarget as T;
    use Decision as D;
    if a.decision == D::CloseGone && (a.target == T::Unknown || a.block_reupload || a.preserve) {
        return Err(invalid(
            "close_gone closes reports on a post, comment, note, instant, user or message that is gone, with nothing to preserve or block",
        ));
    }
    let allowed = matches!(
        (a.target, a.decision),
        (_, D::Dismiss | D::CloseGone)
            | (T::Post, _)
            | (
                T::Comment | T::Note | T::Instant,
                D::Remove | D::SuspendUser
            )
            | (T::User | T::Message, D::Restrict | D::SuspendUser)
    );
    if !allowed {
        return Err(invalid(&format!(
            "{} cannot be applied to a {} target",
            a.decision.name(),
            a.target.name()
        )));
    }
    if a.block_reupload && !(a.target == T::Post && a.decision == D::Remove) {
        return Err(invalid("block_reupload goes with the removal of a post"));
    }
    Ok(())
}

/// The answer of `POST /mod/actions`.
#[derive(serde::Serialize)]
pub(crate) struct ActionDone {
    pub(crate) action_id: Id,
    pub(crate) statement_id: Option<Id>,
}

/// The redress a statement of reasons names (DSA Article 17(3)(f)). The internal complaint
/// system of Article 20 is not built: a question for the owner (DECISIONS Revision 48).
const REDRESS: &str = "You can ask for this decision to be reviewed by replying to the contact \
address in the legal notice, refer it to an out of court dispute settlement body certified \
under Article 21 of the Digital Services Act, or take it to a court.";

/// What the status page of a notice says about the decision (`decision_summary`): the decision
/// and its ground, never the facts, which describe the affected user to the affected user only.
fn summary(decision: Decision, ground: Ground) -> String {
    let what = match decision {
        Decision::Remove => "The reported content was removed",
        Decision::Restrict => "The reported content was restricted",
        Decision::SuspendUser => "The account responsible was suspended",
        Decision::Dismiss => {
            return "The report was reviewed and no action was taken.".to_owned();
        }
        Decision::CloseGone => return "The reported content is no longer available.".to_owned(),
    };
    let why = match ground {
        Ground::IllegalContent => "as illegal content",
        Ground::Terms => "under the terms of service",
    };
    format!("{what} {why}.")
}

/// The action and, for a restriction, its statement, in one statement: no transaction can hold
/// an action that restricts without its statement. $1 action id, $2 moderator, $3 target type,
/// $4 target id, $5 owner (0 for nobody), $6 decision, $7 ground, $8 reference, $9 facts,
/// $10 block_reupload, $11 preserve, $12 statement id, $13 its body.
const INSERT_ACTION_SQL: &str = "WITH a AS (INSERT INTO moderation_actions (id, moderator_id, \
       target_type, target_id, target_owner_id, action, ground, reference, facts, \
       block_reupload, preserve) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
       RETURNING id, action, target_owner_id) \
     INSERT INTO statements_of_reasons (id, action_id, user_id, body) \
     SELECT $12, a.id, a.target_owner_id, $13 FROM a WHERE a.action IN (1, 2, 3) AND $12::BIGINT <> 0";

const INSERT_LINKS_SQL: &str =
    "INSERT INTO action_reports (action_id, report_id) SELECT $1, unnest($2::BIGINT[])";

/// The reports an action decides, locked in id order.
const LOCK_REPORTS_SQL: &str = "SELECT id, state, target_type, target_id FROM reports \
     WHERE id = ANY($1) ORDER BY id FOR UPDATE";
/// The same reports read without a lock, under the owner's row, before the hook.
const READ_REPORTS_SQL: &str = "SELECT id, state, target_type, target_id FROM reports \
     WHERE id = ANY($1) ORDER BY id";

const DECIDE_REPORTS_SQL: &str = "UPDATE reports SET state = $2, decided_at = now(), \
     decision_summary = $3 WHERE id = ANY($1)";

/// The owner's role.
const OWNER_ROLE_SQL: &str = "SELECT role FROM users WHERE id = $1";
/// The owner's row, the first lock of every decision about an owner, in the mode its hook takes
/// it: `FOR NO KEY UPDATE` as sn-social's hooks and a restriction of a user (`restricted` is no
/// key column) take it.
const LOCK_OWNER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
/// `FOR UPDATE` for a suspension, as sn-accounts' `suspend` takes it, so the hook upgrades
/// nothing.
const LOCK_OWNER_FOR_UPDATE_SQL: &str = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE";

/// A report standing for a message or an unmapped notice: its target type and owner.
const REPORT_TARGET_SQL: &str = "SELECT target_type, target_owner_id FROM reports WHERE id = $1";

/// Whether any report names the target: a decision on a target that is gone answers 409 then.
const REPORTED_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM reports WHERE target_type = $1 AND target_id = $2)";
/// Whether a user row exists.
const USER_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM users WHERE id = $1)";

/// 409: the target existed and is gone (its owner deleted it, or was purged). The client closes
/// its reports with `close_gone`.
fn target_gone() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "the target is gone: close its reports with close_gone",
    )
    .with_extra(json!({ "reason": "target_gone" }))
}

/// The asset ids an `evidence.held` row names; the rest are counted and digested.
const HELD_IDS_SHOWN: usize = 20;

fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

fn forbidden(message: &str) -> ApiError {
    ApiError::new(ErrorCode::Forbidden, message)
}

const MODERATOR: i16 = sn_core::Role::Moderator as i16;
const ADMIN: i16 = sn_core::Role::Admin as i16;

/// Who may decide, in any way, a dismissal included, about the account or content of `owner`
/// whose role is `owner_role` (DECISIONS Revision 48): nobody about their own;
/// an admin about a moderator; another admin about an admin; any moderator about anyone else.
fn may_decide(
    decider: &CurrentUser,
    owner: Option<Id>,
    owner_role: Option<i16>,
) -> Result<(), ApiError> {
    let Some(owner) = owner else {
        return Ok(());
    };
    if owner == decider.user_id {
        return Err(forbidden(
            "nobody decides about their own account or content",
        ));
    }
    let staff = matches!(owner_role, Some(MODERATOR | ADMIN));
    if staff && decider.role != sn_core::Role::Admin {
        return Err(forbidden(
            "only an admin decides about a moderator's or an admin's account or content",
        ));
    }
    Ok(())
}

impl Safety {
    /// `POST /mod/actions`: one decision in one transaction, in the order the module names.
    pub(crate) async fn act(
        &self,
        moderator: &CurrentUser,
        mut a: NewAction,
    ) -> Result<ActionDone, ApiError> {
        // A decision about an instant is made on the reports of that very instant, so a
        // moderator reads no instant that nobody reported; refused with the missing answer.
        if a.target == ActionTarget::Instant && a.report_ids.is_empty() {
            return Err(not_found());
        }
        // The reports are read before anything about the instant itself, so every refusal below
        // (the target still exists, its author's role, an erased author, a report that once named
        // it) is reached only by a moderator who names an open report of this very instant:
        // otherwise an instant that exists answers byte for byte as one that does not.
        if a.target == ActionTarget::Instant {
            let mut conn = self
                .pool()
                .acquire()
                .await
                .map_err(db("reading the reports of an instant"))?;
            self.check_reports(&mut conn, &a, READ_REPORTS_SQL).await?;
        }
        // The owner: the content's author or the user, or the user a report names as the
        // message's sender; read before the transaction, and matched again by the hook.
        let owner: Option<Id> = if a.target.is_report() {
            let row: Option<(i16, Option<i64>)> = sqlx::query_as(REPORT_TARGET_SQL)
                .bind(a.target_id.as_i64())
                .fetch_optional(self.pool())
                .await
                .map_err(db("reading a report"))?;
            let Some((kind, owner)) = row else {
                return Err(not_found());
            };
            if kind != a.target.social() as i16 {
                return Err(invalid(&format!(
                    "report {} is not a {} report",
                    a.target_id,
                    a.target.name()
                )));
            }
            if !a.report_ids.contains(&a.target_id) {
                a.report_ids.push(a.target_id);
                a.report_ids.sort_unstable();
            }
            let owner = owner.map(Id::from_i64);
            if a.decision == Decision::CloseGone {
                // A message is gone with its sender's account.
                if let Some(o) = owner
                    && self.user_exists(o).await?
                {
                    return Err(invalid("the sender of this message still has an account"));
                }
                None
            } else {
                owner
            }
        } else {
            let owner = self
                .inner
                .social
                .owner_of(a.target.social(), a.target_id)
                .await
                .map_err(db("reading a target's owner"))?;
            match (owner, a.decision) {
                (Some(_), Decision::CloseGone) => {
                    return Err(invalid(
                        "the target still exists, so it is not closed as gone",
                    ));
                }
                (None, Decision::CloseGone) => None,
                (Some(owner), _) => Some(owner),
                (None, _) => {
                    let reported: bool = sqlx::query_scalar(REPORTED_SQL)
                        .bind(a.target.social() as i16)
                        .bind(a.target_id.as_i64())
                        .fetch_one(self.pool())
                        .await
                        .map_err(db("reading a target's reports"))?;
                    return Err(if reported { target_gone() } else { not_found() });
                }
            }
        };
        if a.decision == Decision::CloseGone && a.report_ids.is_empty() {
            return Err(invalid("close_gone closes reports: report_ids names them"));
        }
        if a.decision.restricts() && owner.is_none() {
            return Err(invalid(
                "the sender of this message is not known, so only a dismissal can be made",
            ));
        }
        // The owner's role before the transaction, so a refused action costs no lock; it is read
        // again under the owner's lock below, before the hook.
        let role: Option<i16> = sqlx::query_scalar(OWNER_ROLE_SQL)
            .bind(owner.map_or(0, Id::as_i64))
            .fetch_optional(self.pool())
            .await
            .map_err(db("reading the owner's role"))?;
        may_decide(moderator, owner, role)?;
        // The media an evidence hold keeps, for every decision but a removal of a post, whose
        // hook answers them itself.
        // An instant takes no hold from a decision: the hold its report placed, ending at that
        // report's own time plus the evidence days, is the only one, so a decision made late or
        // twice never keeps a deleted photo longer.
        let holds_media = a.preserve && a.target != ActionTarget::Instant;
        let mut media: Vec<Id> = if holds_media && a.decision != Decision::Remove {
            self.inner
                .social
                .media_of(a.target.social(), a.target_id)
                .await
                .map_err(db("reading a target's media"))?
        } else {
            Vec::new()
        };
        let action_id = self.inner.ids.next_id()?;
        let statement_id = if a.decision.restricts() {
            Some(self.inner.ids.next_id()?)
        } else {
            None
        };
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("starting an action"))?;
        // The owner's row first, in the mode the hook takes it, for every decision about an
        // owner, a dismissal included; then the role and the reports, read under it, before any
        // hook. sn-social puts a removed comment's count delta in memory before the commit, so
        // a decision refused after its hook would leave the count low: a role granted meanwhile,
        // or a report another decision closed, is seen here instead. Two decisions about one
        // owner run one after the other.
        let mut owner_here = true;
        if let Some(o) = owner {
            let sql = if a.decision == Decision::SuspendUser {
                LOCK_OWNER_FOR_UPDATE_SQL
            } else {
                LOCK_OWNER_SQL
            };
            let locked: Option<i32> = sqlx::query_scalar(sql)
                .bind(o.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("locking the owner"))?;
            // A purged message sender can still have their reports dismissed, and the tombstone of
            // an erased author's instant can still be removed.
            owner_here = locked.is_some();
            let removes_instant =
                a.target == ActionTarget::Instant && a.decision == Decision::Remove;
            if locked.is_none() && a.decision != Decision::Dismiss && !removes_instant {
                return Err(target_gone());
            }
        }
        let role: Option<i16> = sqlx::query_scalar(OWNER_ROLE_SQL)
            .bind(owner.map_or(0, Id::as_i64))
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("reading the owner's role"))?;
        may_decide(moderator, owner, role)?;
        self.check_reports(&mut tx, &a, READ_REPORTS_SQL).await?;
        // A suspension reached through an instant its author deleted already (state 5) must not
        // tell the author that this instant was reported: the statement is about the account.
        let deleted_instant = a.target == ActionTarget::Instant
            && a.decision == Decision::SuspendUser
            && sqlx::query_scalar::<_, i16>("SELECT state FROM instants WHERE id = $1 FOR SHARE")
                .bind(a.target_id.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("reading an instant's state"))?
                == Some(5);
        let removed = self.hook(&mut tx, &a, owner).await?;
        // What its author deleted already is not restricted by the removal: the decision is
        // recorded for the reporters and the audit log, and no statement goes to the author.
        let author_told = !removed.as_ref().is_some_and(|r| r.deleted_by_author);
        if let Some(r) = removed {
            media = r.media_ids;
        }
        let statement_id = statement_id.filter(|_| author_told);
        self.check_reports(&mut tx, &a, LOCK_REPORTS_SQL).await?;
        let statement = statement_id.map(|id| {
            json!({
                "id": id,
                "action": a.decision.name(),
                "target_type": if deleted_instant { "user" } else { a.target.name() },
                "target_id": if deleted_instant {
                    owner
                } else {
                    (!a.target.is_report()).then_some(a.target_id)
                },
                "ground": a.ground.name(),
                "reference": a.reference,
                "facts": a.facts,
                "automated": false,
                "redress": REDRESS,
                // DSA Article 17(3)(a): how long a restriction lasts. Nothing here ends one
                // by itself; a removal is not a restriction in time.
                "duration": match a.decision {
                    Decision::Restrict | Decision::SuspendUser => Some("until further notice"),
                    _ => None,
                },
                "created_at": rfc3339(time::OffsetDateTime::now_utc()),
            })
        });
        sqlx::query(INSERT_ACTION_SQL)
            .bind(action_id.as_i64())
            .bind(moderator.user_id.as_i64())
            .bind(a.target.social() as i16)
            .bind(a.target_id.as_i64())
            .bind(owner.map_or(0, Id::as_i64))
            .bind(a.decision as i16)
            .bind(a.ground as i16)
            .bind(&a.reference)
            .bind(&a.facts)
            .bind(a.block_reupload)
            .bind(a.preserve)
            .bind(statement_id.map_or(0, Id::as_i64))
            .bind(statement.unwrap_or(Value::Null))
            .execute(&mut *tx)
            .await
            .map_err(db("storing an action"))?;
        let raw: Vec<i64> = a.report_ids.iter().map(|id| id.as_i64()).collect();
        if !raw.is_empty() {
            sqlx::query(INSERT_LINKS_SQL)
                .bind(action_id.as_i64())
                .bind(&raw)
                .execute(&mut *tx)
                .await
                .map_err(db("linking reports"))?;
            sqlx::query(DECIDE_REPORTS_SQL)
                .bind(&raw)
                .bind(if a.decision.restricts() { 1i16 } else { 2 })
                .bind(summary(a.decision, a.ground))
                .execute(&mut *tx)
                .await
                .map_err(db("deciding reports"))?;
        }
        // The statement is stored for the erased author too; there is nobody to tell of it. None is made for what its author deleted already.
        if let (Some(owner), Some(statement_id), true) = (owner, statement_id, owner_here) {
            self.inner
                .graph
                .notify(
                    &mut tx,
                    NewNotification {
                        user_id: owner,
                        kind: NotificationKind::Statement,
                        actor_id: None,
                        post_id: None,
                        comment_id: None,
                        statement_id: Some(statement_id),
                        report_id: None,
                    },
                )
                .await
                .map_err(db("notifying a statement"))?;
        }
        let mut audit = vec![AuditEntry {
            actor_id: Some(moderator.user_id),
            action: "mod.action",
            object_type: a.target.name(),
            object_id: a.target_id,
            detail: json!({
                "action_id": action_id,
                "action": a.decision.name(),
                "ground": a.ground.name(),
                "report_ids": a.report_ids,
                "statement_id": statement_id,
            }),
        }];
        if holds_media && !media.is_empty() {
            audit.push(self.hold(&mut tx, moderator, &a, action_id, &media).await?);
        }
        if a.block_reupload {
            for m in &media {
                match self
                    .inner
                    .media
                    .add_blocked_hash(&mut tx, *m, action_id)
                    .await
                {
                    Ok(()) => audit.push(AuditEntry {
                        actor_id: Some(moderator.user_id),
                        action: "blocked_hash.added",
                        object_type: "media",
                        object_id: *m,
                        detail: json!({ "action_id": action_id }),
                    }),
                    // A post can name an asset sn-media no longer holds (its owner was purged
                    // meanwhile): nothing to block.
                    Err(sqlx::Error::RowNotFound) => {
                        tracing::warn!(media = %m, "no asset to block the hash of");
                    }
                    Err(e) => return Err(sn_db::map_err("blocking a hash", e)),
                }
            }
        }
        let follow_up = FollowUp {
            action_id,
            reports: raw,
            suspended: owner.filter(|_| a.decision == Decision::SuspendUser),
            post_gone: owner
                .filter(|_| a.decision == Decision::Remove && a.target == ActionTarget::Post)
                .map(|o| (a.target_id, o)),
        };
        self.inner
            .jobs
            .enqueue(&mut tx, follow_up.job())
            .await
            .map_err(db("queueing what follows a decision"))?;
        for entry in audit {
            append(&mut tx, &self.inner.ids, entry)
                .await
                .map_err(db("auditing an action"))?;
        }
        tx.commit().await.map_err(db("committing an action"))?;
        Ok(ActionDone {
            action_id,
            statement_id,
        })
    }

    async fn user_exists(&self, user: Id) -> Result<bool, ApiError> {
        sqlx::query_scalar(USER_EXISTS_SQL)
            .bind(user.as_i64())
            .fetch_one(self.pool())
            .await
            .map_err(db("reading a user"))
    }

    /// The one hook of the action, first in its transaction. Answers what a removal removed
    /// (a post's media among it); 409 when the target is gone meanwhile.
    async fn hook(
        &self,
        tx: &mut PgConnection,
        a: &NewAction,
        owner: Option<Id>,
    ) -> Result<Option<sn_social::RemovedContent>, ApiError> {
        let gone = target_gone;
        match (a.decision, a.target) {
            (Decision::Dismiss | Decision::CloseGone, _) => Ok(None),
            (Decision::Remove, _) => {
                let removed = self
                    .inner
                    .social
                    .remove_by_moderation(tx, a.target.social(), a.target_id)
                    .await
                    .map_err(db("removing content"))?
                    .ok_or_else(gone)?;
                Ok(Some(removed))
            }
            (Decision::Restrict, ActionTarget::Post) => {
                self.inner
                    .social
                    .restrict_post(tx, a.target_id)
                    .await
                    .map_err(db("restricting a post"))?
                    .ok_or_else(gone)?;
                Ok(None)
            }
            (Decision::Restrict, _) => {
                let owner = owner.ok_or_else(gone)?;
                let locked: Option<i32> = sqlx::query_scalar(LOCK_OWNER_SQL)
                    .bind(owner.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db("locking a user"))?;
                locked.ok_or_else(gone)?;
                self.inner
                    .accounts
                    .set_restricted(tx, owner, true)
                    .await
                    .map_err(db("restricting a user"))?;
                Ok(None)
            }
            (Decision::SuspendUser, _) => {
                let owner = owner.ok_or_else(gone)?;
                match self.inner.accounts.suspend(tx, owner).await {
                    Ok(()) => Ok(None),
                    Err(sqlx::Error::RowNotFound) => Err(gone()),
                    Err(e) => Err(sn_db::map_err("suspending a user", e)),
                }
            }
        }
    }

    /// Reads the reports the action decides with `sql`, in id order: without a lock before the
    /// hook, then `FOR UPDATE` after it. Each must be open and about the action's target (422
    /// otherwise, a missing one included).
    async fn check_reports(
        &self,
        tx: &mut PgConnection,
        a: &NewAction,
        sql: &'static str,
    ) -> Result<(), ApiError> {
        if a.report_ids.is_empty() {
            return Ok(());
        }
        let raw: Vec<i64> = a.report_ids.iter().map(|id| id.as_i64()).collect();
        let rows: Vec<(i64, i16, i16, Option<i64>)> = sqlx::query_as(sql)
            .bind(&raw)
            .fetch_all(&mut *tx)
            .await
            .map_err(db("locking reports"))?;
        let kind = a.target.social() as i16;
        let fits = |&(id, state, target_type, target_id): &(i64, i16, i16, Option<i64>)| {
            state == 0
                && target_type == kind
                && if a.target.is_report() {
                    id == a.target_id.as_i64()
                } else {
                    target_id == Some(a.target_id.as_i64())
                }
        };
        if rows.len() != raw.len() || !rows.iter().all(fits) {
            // Every id names a report about this target, and one is decided already (another
            // moderator was first): a machine reason, as `target_gone` has one.
            let decided = rows.len() == raw.len()
                && rows
                    .iter()
                    .all(|&(id, _, t, target)| fits(&(id, 0, t, target)));
            if a.target == ActionTarget::Instant {
                // The missing answer, as for an instant nobody reported.
                return Err(not_found());
            }
            let refusal = invalid("report_ids must name open reports about this target");
            return Err(if decided {
                refusal.with_extra(json!({ "reason": "already_decided" }))
            } else {
                refusal
            });
        }
        Ok(())
    }

    /// Evidence holds on `media` until `safety.evidence_hold_days` from now, one set per action,
    /// keyed by the action's id in `evidence_holds.report_id` (no foreign key; blob.gc reads
    /// only the blob and `until`, and `action_reports` links the action to its reports), so a
    /// user wide preserve deciding 50 reports writes each blob's hold once, not 50 times; answers
    /// the one audit row (Revision 18) the caller appends last. The row is
    /// bounded whatever the number of assets (a user wide preserve can hold thousands): their
    /// count, a SHA-256 of the sorted ids joined by commas, and the first 20; the full list is in
    /// `evidence_holds`.
    async fn hold(
        &self,
        tx: &mut PgConnection,
        moderator: &CurrentUser,
        a: &NewAction,
        action_id: Id,
        media: &[Id],
    ) -> Result<AuditEntry, ApiError> {
        let until: Timestamp = time::OffsetDateTime::now_utc()
            + time::Duration::days(i64::from(self.inner.evidence_hold_days));
        match self.inner.media.hold(tx, media, action_id, until).await {
            Ok(()) => {}
            Err(sqlx::Error::RowNotFound) => {
                return Err(invalid(
                    "the files of this content were collected already, so nothing can be preserved",
                ));
            }
            Err(e) => return Err(sn_db::map_err("holding evidence", e)),
        }
        let mut sorted: Vec<i64> = media.iter().map(|m| m.as_i64()).collect();
        sorted.sort_unstable();
        let joined: Vec<String> = sorted.iter().map(ToString::to_string).collect();
        let digest: String = Sha256::digest(joined.join(",").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let first: Vec<Id> = sorted
            .iter()
            .take(HELD_IDS_SHOWN)
            .map(|m| Id::from_i64(*m))
            .collect();
        Ok(AuditEntry {
            actor_id: Some(moderator.user_id),
            action: "evidence.held",
            object_type: "action",
            object_id: action_id,
            detail: json!({
                "action_id": action_id,
                "report_ids": a.report_ids,
                "until": rfc3339(until),
                "asset_count": sorted.len(),
                "assets_sha256": digest,
                "assets": first,
            }),
        })
    }

    /// The statement of the user's current suspension, in the `StatementView` shape: the
    /// newest statement of a `suspend_user` action addressed to them while their account is
    /// suspended; None otherwise. A suspended user cannot sign in to read it, so the sign in
    /// refusal carries it (DECISIONS Revision 48).
    pub async fn suspension_statement(&self, user_id: Id) -> Result<Option<Value>, sqlx::Error> {
        let body: Option<Value> = sqlx::query_scalar(
            "SELECT s.body FROM statements_of_reasons s \
             JOIN moderation_actions a ON a.id = s.action_id \
             JOIN users u ON u.id = s.user_id \
             WHERE s.user_id = $1 AND a.action = $2 AND u.state = 1 \
             ORDER BY s.id DESC LIMIT 1",
        )
        .bind(user_id.as_i64())
        .bind(Decision::SuspendUser as i16)
        .fetch_optional(self.pool())
        .await?;
        Ok(body.map(crate::lifecycle::statement_view))
    }

    /// `POST /mod/reports/{report_id}/target`: maps an open report whose target is unknown (a
    /// notice whose URL named nothing here) to a post, comment or user that exists. 404 for a
    /// missing report or target, 422 for a report that is not open or already has a target.
    pub(crate) async fn map_target(
        &self,
        moderator: &CurrentUser,
        report: Id,
        target: TargetType,
        target_id: Id,
    ) -> Result<(), ApiError> {
        let owner = self
            .inner
            .social
            .owner_of(target, target_id)
            .await
            .map_err(db("reading a target's owner"))?
            .ok_or_else(not_found)?;
        let mut tx = self.pool().begin().await.map_err(db("mapping a report"))?;
        let state: Option<(i16, i16)> =
            sqlx::query_as("SELECT state, target_type FROM reports WHERE id = $1 FOR UPDATE")
                .bind(report.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("locking a report"))?;
        match state {
            None => return Err(not_found()),
            Some((0, 0)) => {}
            Some(_) => {
                return Err(invalid(
                    "only an open report whose target is unknown can be mapped",
                ));
            }
        }
        sqlx::query(
            "UPDATE reports SET target_type = $2, target_id = $3, target_owner_id = $4 WHERE id = $1",
        )
        .bind(report.as_i64())
        .bind(target as i16)
        .bind(target_id.as_i64())
        .bind(owner.as_i64())
        .execute(&mut *tx)
        .await
        .map_err(db("mapping a report"))?;
        append(
            &mut tx,
            &self.inner.ids,
            AuditEntry {
                actor_id: Some(moderator.user_id),
                action: "mod.report_target_set",
                object_type: "report",
                object_id: report,
                detail: json!({ "target_type": target_name(target), "target_id": target_id }),
            },
        )
        .await
        .map_err(db("auditing a mapping"))?;
        tx.commit().await.map_err(db("mapping a report"))
    }

    /// `GET /mod/posts/{post_id}`: the post in any state but deleted, audited as a view.
    pub(crate) async fn mod_post(
        &self,
        moderator: &CurrentUser,
        post: Id,
    ) -> Result<Option<Value>, ApiError> {
        let mut views = self.inner.social.hydrate_for_moderation(&[post]).await?;
        let Some(view) = views.pop() else {
            return Ok(None);
        };
        self.audit_views(moderator, &[(post, "post")]).await?;
        Ok(Some(json!(view)))
    }

    /// `GET /mod/instants/{instant_id}`: the instant in any state, audited as a view.
    pub(crate) async fn mod_instant(
        &self,
        moderator: &CurrentUser,
        instant: Id,
    ) -> Result<Option<Value>, ApiError> {
        let Some(found) = self.inner.social.instant_for_moderation(instant).await? else {
            return Ok(None);
        };
        self.audit_views(moderator, &[(instant, "instant")]).await?;
        let (key, ext) = found.photo;
        let photo = self.inner.media.read_private(&key, ext).await?;
        let mut view = found.view;
        if let Some(map) = view.as_object_mut() {
            map.insert(
                "photo".to_owned(),
                match photo {
                    Some(bytes) => json!({
                        "content_type": "image/jpeg",
                        "data": STANDARD.encode(bytes),
                    }),
                    None => Value::Null,
                },
            );
        }
        Ok(Some(view))
    }

    /// Appends one `mod.report_viewed` row per object shown (THREAT-MODEL T32), in one
    /// transaction, before anything is answered: a view that cannot be audited is not shown.
    async fn audit_views(
        &self,
        moderator: &CurrentUser,
        objects: &[(Id, &'static str)],
    ) -> Result<(), ApiError> {
        if objects.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool().begin().await.map_err(db("auditing a view"))?;
        for (id, kind) in objects {
            append(
                &mut tx,
                &self.inner.ids,
                AuditEntry {
                    actor_id: Some(moderator.user_id),
                    action: "mod.report_viewed",
                    object_type: kind,
                    object_id: *id,
                    detail: json!({}),
                },
            )
            .await
            .map_err(db("auditing a view"))?;
        }
        tx.commit().await.map_err(db("auditing a view"))
    }

    /// One page of the open reports, urgent first, then oldest first (by id, minted at
    /// intake), after `after` (urgent rank, id). Each report shown is audited as viewed.
    pub(crate) async fn queue(
        &self,
        moderator: &CurrentUser,
        after: Option<(i16, Id)>,
        limit: u32,
    ) -> Result<(Vec<Value>, Option<String>), ApiError> {
        let rows: Vec<QueueRow> =
            sqlx::query_as(sqlx::AssertSqlSafe(queue_sql(i64::from(limit) + 1)))
                .bind(after.map(|(rank, _)| rank))
                .bind(after.map(|(_, id)| id.as_i64()))
                .fetch_all(self.pool())
                .await
                .map_err(db("reading the queue"))?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = rows.len() > limit;
        let rows: Vec<QueueRow> = rows.into_iter().take(limit).collect();
        let next = more
            .then(|| rows.last().map(|r| format!("{}.{}", r.rank, r.id)))
            .flatten();
        let targets = self.targets(&rows).await?;
        let counts = self.open_counts(&rows).await?;
        // The admins who may sign in: a report about a moderator needs one, a report about an
        // admin another.
        let admins: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM users WHERE role = $1 AND state = 0")
                .bind(ADMIN)
                .fetch_all(self.pool())
                .await
                .map_err(db("reading the admins"))?;
        let viewed: Vec<(Id, &'static str)> = rows
            .iter()
            .map(|r| (Id::from_i64(r.id), "report"))
            .collect();
        self.audit_views(moderator, &viewed).await?;
        let items = rows
            .into_iter()
            .map(|r| {
                let key = (r.target_type, r.target_id);
                let target = r
                    .target_id
                    .and_then(|id| targets.get(&(r.target_type, id)).cloned())
                    .unwrap_or(Value::Null);
                let open = r
                    .target_id
                    .and_then(|_| counts.get(&key).copied())
                    .unwrap_or(1);
                let decided_by = match r.owner_role {
                    Some(MODERATOR | ADMIN) => "admin",
                    _ => "moderator",
                };
                let none = match r.owner_role {
                    Some(MODERATOR) => admins.is_empty(),
                    Some(ADMIN) => admins.iter().all(|a| Some(*a) == r.target_owner_id),
                    _ => false,
                };
                r.item(target, open, decided_by, none)
            })
            .collect();
        Ok((items, next))
    }

    /// The posts, comments and users the rows name, keyed by (target type, id), in the shapes
    /// of DESIGN 4.4.2; a deleted or missing target is absent and shows as null.
    async fn targets(&self, rows: &[QueueRow]) -> Result<HashMap<(i16, i64), Value>, ApiError> {
        let ids = |kind: TargetType| -> Vec<Id> {
            let set: HashSet<i64> = rows
                .iter()
                .filter(|r| r.target_type == kind as i16)
                .filter_map(|r| r.target_id)
                .collect();
            set.into_iter().map(Id::from_i64).collect()
        };
        let mut out = HashMap::new();
        for view in self
            .inner
            .social
            .hydrate_for_moderation(&ids(TargetType::Post))
            .await?
        {
            out.insert((TargetType::Post as i16, view.id.as_i64()), json!(view));
        }
        let comment_ids: Vec<i64> = ids(TargetType::Comment)
            .iter()
            .map(|i| i.as_i64())
            .collect();
        let comments: Vec<(i64, i64, i64, String, Timestamp)> = if comment_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                "SELECT id, post_id, author_id, body, created_at FROM comments \
                 WHERE id = ANY($1) AND state <> 3",
            )
            .bind(&comment_ids)
            .fetch_all(self.pool())
            .await
            .map_err(db("reading reported comments"))?
        };
        let mut users: Vec<Id> = ids(TargetType::User);
        users.extend(comments.iter().map(|c| Id::from_i64(c.2)));
        let briefs: HashMap<i64, Value> = self
            .inner
            .accounts
            .briefs(&users)
            .await?
            .into_iter()
            .map(|b| (b.id.as_i64(), json!(b)))
            .collect();
        for (id, post_id, author, body, created) in comments {
            if let Some(author) = briefs.get(&author) {
                out.insert(
                    (TargetType::Comment as i16, id),
                    json!({
                        "id": Id::from_i64(id),
                        "post_id": Id::from_i64(post_id),
                        "author": author,
                        "body": body,
                        "created_at": rfc3339(created),
                    }),
                );
            }
        }
        for id in ids(TargetType::Instant) {
            if let Some(found) = self.inner.social.instant_for_moderation(id).await? {
                out.insert((TargetType::Instant as i16, id.as_i64()), found.view);
            }
        }
        for id in ids(TargetType::User) {
            if let Some(brief) = briefs.get(&id.as_i64()) {
                out.insert((TargetType::User as i16, id.as_i64()), brief.clone());
            }
        }
        // A note shows the text its report kept, so a note that expired or was replaced since
        // is still read as it was reported; `live` says whether it still stands.
        for r in rows
            .iter()
            .filter(|r| r.target_type == TargetType::Note as i16)
        {
            let (Some(id), Some(text)) = (r.target_id, r.target_text.as_deref()) else {
                continue;
            };
            let live = self
                .inner
                .social
                .owner_of(TargetType::Note, Id::from_i64(id))
                .await
                .map_err(db("reading a reported note"))?
                .is_some();
            out.insert(
                (TargetType::Note as i16, id),
                json!({
                    "id": Id::from_i64(id),
                    "author_id": r.target_owner_id.map(Id::from_i64),
                    "text": text,
                    "live": live,
                }),
            );
        }
        Ok(out)
    }

    /// Open reports per (target type, target id) of the rows that name a target.
    async fn open_counts(
        &self,
        rows: &[QueueRow],
    ) -> Result<HashMap<(i16, Option<i64>), i64>, ApiError> {
        let (kinds, ids): (Vec<i16>, Vec<i64>) = rows
            .iter()
            .filter_map(|r| r.target_id.map(|id| (r.target_type, id)))
            .unzip();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let counts: Vec<(i16, i64, i64)> = sqlx::query_as(
            "SELECT r.target_type, r.target_id, count(*) FROM reports r \
             WHERE r.state = 0 AND (r.target_type, r.target_id) IN \
               (SELECT * FROM unnest($1::SMALLINT[], $2::BIGINT[])) \
             GROUP BY r.target_type, r.target_id",
        )
        .bind(&kinds)
        .bind(&ids)
        .fetch_all(self.pool())
        .await
        .map_err(db("counting open reports"))?;
        Ok(counts
            .into_iter()
            .map(|(k, i, n)| ((k, Some(i)), n))
            .collect())
    }

    /// `GET /mod/audit`: the audit log newest first, below `before`.
    pub(crate) async fn audit_page(
        &self,
        before: Option<Id>,
        limit: u32,
    ) -> Result<(Vec<Value>, Option<Id>), ApiError> {
        type Row = (i64, Timestamp, Option<i64>, String, String, i64, String);
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, at, actor_id, action, object_type, object_id, detail FROM audit_log \
             WHERE $1::BIGINT IS NULL OR id < $1 ORDER BY id DESC LIMIT {}",
            i64::from(limit) + 1
        )))
        .bind(before.map(Id::as_i64))
        .fetch_all(self.pool())
        .await
        .map_err(db("reading the audit log"))?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = rows.len() > limit;
        let rows: Vec<Row> = rows.into_iter().take(limit).collect();
        let next = more
            .then(|| rows.last().map(|r| Id::from_i64(r.0)))
            .flatten();
        let items = rows
            .into_iter()
            .map(|(id, at, actor, action, object_type, object_id, detail)| {
                json!({
                    "id": Id::from_i64(id),
                    "at": rfc3339(at),
                    "actor_id": actor.map(Id::from_i64),
                    "action": action,
                    "object_type": object_type,
                    "object_id": Id::from_i64(object_id),
                    "detail": serde_json::from_str::<Value>(&detail).unwrap_or(Value::String(detail)),
                })
            })
            .collect();
        Ok((items, next))
    }
}

pub(crate) fn target_name(t: TargetType) -> &'static str {
    match t {
        TargetType::Post => "post",
        TargetType::Comment => "comment",
        TargetType::Note => "note",
        TargetType::User => "user",
        TargetType::Message => "message",
        TargetType::Instant => "instant",
        TargetType::Unknown => "unknown",
    }
}

/// The open reports, urgent ones (rank 0) first, then by id, after the cursor ($1 rank, $2 id).
fn queue_sql(limit: i64) -> String {
    format!(
        "SELECT id, rank, source, category, explanation, target_type, target_id, target_url, \
           conversation_id, message_seq, message_sender_device, ciphertext_retained, \
           message_plaintext, created_at, target_owner_id, target_text, \
           (SELECT u.role FROM users u WHERE u.id = q.target_owner_id) AS owner_role \
         FROM (SELECT r.*, (CASE WHEN category IN ({csam}, {threat}) THEN 0 ELSE 1 END)::SMALLINT AS rank, \
           (message_ciphertext IS NOT NULL) AS ciphertext_retained FROM reports r WHERE state = 0) q \
         WHERE $1::SMALLINT IS NULL OR (rank, id) > ($1, $2::BIGINT) \
         ORDER BY rank, id LIMIT {limit}",
        csam = Category::IllegalCsam as i16,
        threat = Category::IllegalThreat as i16,
    )
}

#[derive(sqlx::FromRow)]
struct QueueRow {
    id: i64,
    rank: i16,
    source: i16,
    category: i16,
    explanation: String,
    target_type: i16,
    target_id: Option<i64>,
    target_url: Option<String>,
    conversation_id: Option<i64>,
    message_seq: Option<i64>,
    message_sender_device: Option<i64>,
    ciphertext_retained: bool,
    message_plaintext: Option<String>,
    created_at: Timestamp,
    target_owner_id: Option<i64>,
    target_text: Option<String>,
    owner_role: Option<i16>,
}

impl QueueRow {
    /// QueueItem of DESIGN 4.4.2. Never a reporter field. The plaintext of a message report
    /// is the reporter's unverified text, answered as a JSON string and nowhere else: no header
    /// and no log line carries it. `decided_by` says who may decide it (a report about a
    /// moderator or an admin is an admin's), and `no_eligible_decider` flags one nobody may
    /// decide now, which stays queued.
    fn item(self, target: Value, open: i64, decided_by: &str, none: bool) -> Value {
        let message = match (self.conversation_id, self.message_seq) {
            (Some(conversation), Some(seq)) => json!({
                "conversation_id": Id::from_i64(conversation),
                "seq": seq,
                "sender_device_id": self.message_sender_device.map(Id::from_i64),
                "plaintext": self.message_plaintext.unwrap_or_default(),
                "ciphertext_retained": self.ciphertext_retained,
                "plaintext_verified": false,
            }),
            _ => Value::Null,
        };
        let kind = match self.target_type {
            1 => TargetType::Post,
            2 => TargetType::Comment,
            3 => TargetType::User,
            4 => TargetType::Message,
            5 => TargetType::Note,
            6 => TargetType::Instant,
            _ => TargetType::Unknown,
        };
        json!({
            "report": {
                "id": Id::from_i64(self.id),
                "source": if self.source == 2 { "notice" } else { "user_report" },
                "category": Category::from_i16(self.category).map(Category::name),
                "explanation": self.explanation,
                "target_type": target_name(kind),
                "target_id": self.target_id.map(Id::from_i64),
                "target_url": self.target_url,
                "message": message,
                "created_at": rfc3339(self.created_at),
            },
            "target": target,
            "open_reports_on_target": open,
            "decided_by": decided_by,
            "no_eligible_decider": none,
        })
    }
}
