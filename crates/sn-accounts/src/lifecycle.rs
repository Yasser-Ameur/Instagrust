//! The account lifecycle hooks of DESIGN 4.2.5 and 6.2: suspension, the pending deletion mark and
//! its clearing, the purge of the rows this crate owns, the export of what it holds about a user,
//! and the end reasons of sessions that the hub's session check asks for (DESIGN 4.2.11).
//!
//! Lock order (DECISIONS Revision 28): every hook that changes a user takes that user's `users`
//! row `FOR UPDATE` first and no other `users` row, then writes this crate's rows of the user. The
//! sign in paths and every credential write take the same row first, so each of them either
//! commits before a hook and is undone by it, or waits for the hook and sees its outcome.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sn_core::{Id, Timestamp};

use crate::routes::{feed_mode_name, reels_mode_name, rfc3339, role_name};
use crate::security::{finish_sqlx, lock_user};
use crate::{Accounts, age};

/// Why the session layer, or the hub, would now refuse a session: what the hub's session check
/// answers (DESIGN 4.2.11 `EndReason`, which the wiring maps this onto).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// Ended, past its absolute expiry, idle past `auth.session_idle_days`, gone from the
    /// table, or its user suspended or gone: the hub closes with 4002.
    Ended,
    /// Its user is pending deletion, whether or not the session itself is still live: the hub
    /// closes with 4005 and the client goes to the restore page.
    AccountPending,
}

/// The sessions among `$1` the session layer would refuse now, each with whether its user is
/// pending deletion. A session counts as live by the same rule `find_session` applies
/// (`live_session!`), and its user lets it in only in state 0 or 2, as `authenticate_session`
/// does; state 2 is reported as pending even for a session that is no longer live.
/// The decided jobs of sn-safety name the user they suspended or whose post they announced. The
/// purge clears both here, in its last transaction, so a decision made while the earlier steps
/// ran cannot leave the id behind. A job that names the user in neither is left alone.
const SCRUB_DECIDED_JOBS_SQL: &str = "UPDATE jobs SET payload = jsonb_set(jsonb_set(payload, \
       '{suspended}', 'null'::jsonb), '{post_gone}', 'null'::jsonb) \
     WHERE id = ANY(ARRAY(SELECT id FROM jobs WHERE kind = 'moderation.decided' \
       AND (payload->>'suspended' = $1::text OR payload #>> '{post_gone,author_id}' = $1::text) \
       ORDER BY id FOR UPDATE))";

/// What the delete of the `users` row would cascade to in other crates, locked first in the order
/// sn-social's purge and the comment and post deletes take: the user's posts, the comments the
/// user wrote or that are on those posts, the likes and not interested marks the user made or
/// that are on those posts (ascending post, then user), the user's note and then the likes of notes
/// the user gave or that are on it (ascending note, then liker), the note first as `note.expire`
/// takes it, then the notifications to or
/// by the user, each in ascending id. The cascade reaches the notifications before the comments
/// and the likes, so on its own it would hold a notification and wait on a comment or a like that
/// another transaction holds while it waits on that notification. Rows the earlier steps left, or
/// that a concurrent write added before this transaction took the user's row, are met here in
/// the common order; no row naming the user can appear after it, since a write naming the user
/// needs a share of the row held `FOR UPDATE`.
const LOCK_CASCADE_SQL: [&str; 7] = [
    "SELECT id FROM posts WHERE author_id = $1 ORDER BY id FOR UPDATE",
    "SELECT id FROM comments WHERE author_id = $1 \
       OR post_id IN (SELECT id FROM posts WHERE author_id = $1) ORDER BY id FOR UPDATE",
    "SELECT 1 FROM likes WHERE user_id = $1 \
       OR post_id IN (SELECT id FROM posts WHERE author_id = $1) \
       ORDER BY post_id, user_id FOR UPDATE",
    "SELECT 1 FROM not_interested WHERE user_id = $1 \
       OR post_id IN (SELECT id FROM posts WHERE author_id = $1) \
       ORDER BY post_id, user_id FOR UPDATE",
    "SELECT 1 FROM notes WHERE author_id = $1 FOR UPDATE",
    "SELECT 1 FROM note_likes WHERE liker_id = $1 \
       OR note_id IN (SELECT id FROM notes WHERE author_id = $1) \
       ORDER BY note_id, liker_id FOR UPDATE",
    "SELECT 1 FROM notifications WHERE user_id = $1 OR actor_id = $1 ORDER BY id FOR UPDATE",
];

const ENDED_SQL: &str = concat!(
    "SELECT q.id, coalesce(u.state = 2, false) \
     FROM (SELECT DISTINCT unnest($1::bigint[]) AS id) q \
     LEFT JOIN sessions s ON s.id = q.id \
     LEFT JOIN users u ON u.id = s.user_id \
     WHERE u.state IS DISTINCT FROM 0 OR NOT coalesce(",
    live_session!("$2"),
    ", false)"
);

/// Ends every session of the user that is still live and clears every step up mark, so no
/// session keeps anything after a suspension or a deletion request.
async fn end_all_sessions(conn: &mut sqlx::PgConnection, user_id: Id) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE sessions SET ended_at = coalesce(ended_at, now()), stepped_up_at = NULL \
         WHERE user_id = $1 AND (ended_at IS NULL OR stepped_up_at IS NOT NULL)",
    )
    .bind(user_id.as_i64())
    .execute(conn)
    .await?;
    Ok(())
}

fn state_name(state: i16) -> &'static str {
    match state {
        0 => "active",
        1 => "suspended",
        _ => "pending_deletion",
    }
}

fn date(d: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

fn ts(t: Option<Timestamp>) -> Value {
    t.and_then(rfc3339).map_or(Value::Null, Value::String)
}

impl Accounts {
    /// Suspends the user in the caller's transaction: state suspended, every session ended and
    /// every step up mark cleared, under the user's row lock, which this takes first. Passkeys,
    /// the password, recovery codes and the identity stay. Afterwards every sign in path answers
    /// 403 `forbidden` only once its secret verified (401 as for anyone otherwise), and no
    /// session of the user authenticates. Idempotent; `RowNotFound` for an unknown user. The
    /// caller closes the user's sockets after its commit (`Hub::close_user`).
    pub async fn suspend(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
    ) -> Result<(), sqlx::Error> {
        if lock_user(&mut *conn, user_id).await?.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        sqlx::query("UPDATE users SET state = 1 WHERE id = $1")
            .bind(user_id.as_i64())
            .execute(&mut *conn)
            .await?;
        end_all_sessions(conn, user_id).await
    }

    /// Marks the user pending deletion in the caller's transaction, purged at `due`, which the
    /// caller read once from its clock and also answers as `purge_at`: state pending deletion,
    /// `deletion_due_at = due`, every session ended and every step up mark cleared, under the
    /// user's row lock, taken first. A user already marked keeps the first due time, so a retry
    /// never moves the purge. A suspended user stays suspended and gets the due time. The user
    /// may sign in again, and the session layer then allows only `PENDING_DELETION_ALLOWED`.
    /// `RowNotFound` for an unknown user. The caller closes the user's sockets with 4005 after
    /// its commit (`Hub::close_user_with`).
    pub async fn mark_pending_deletion(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        due: Timestamp,
    ) -> Result<(), sqlx::Error> {
        if lock_user(&mut *conn, user_id).await?.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        sqlx::query(
            "UPDATE users SET state = CASE WHEN state = 0 THEN 2 ELSE state END, \
             deletion_due_at = coalesce(deletion_due_at, $2) WHERE id = $1",
        )
        .bind(user_id.as_i64())
        .bind(due)
        .execute(&mut *conn)
        .await?;
        end_all_sessions(conn, user_id).await
    }

    /// Cancels a pending deletion in the caller's transaction, under the user's row lock, taken
    /// first: a user pending deletion becomes active, and the due time is cleared (a suspended
    /// user stays suspended). Sessions are not touched, so the session that asked goes on.
    /// `RowNotFound` for an unknown user or one with no deletion pending, which
    /// `POST /me/restore` answers as 404.
    pub async fn clear_pending_deletion(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
    ) -> Result<(), sqlx::Error> {
        if lock_user(&mut *conn, user_id).await?.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        let cleared = sqlx::query(
            "UPDATE users SET state = CASE WHEN state = 2 THEN 0 ELSE state END, \
             deletion_due_at = NULL \
             WHERE id = $1 AND (state = 2 OR deletion_due_at IS NOT NULL)",
        )
        .bind(user_id.as_i64())
        .execute(conn)
        .await?;
        if cleared.rows_affected() == 1 {
            Ok(())
        } else {
            Err(sqlx::Error::RowNotFound)
        }
    }

    /// Step 8 of the purge order (DESIGN 6.2), in one transaction of its own: the user's row
    /// `FOR UPDATE` first, then the rows of `LOCK_CASCADE_SQL`, then the sessions, passkeys,
    /// recovery codes, password, identity and the link of a used invite (the invite row stays), the id on the `moderation.decided` jobs
    /// (a decision takes this row before it queues its job, so none is queued after this
    /// statement and none is missed by it), then the `users` row. Idempotent: a user
    /// already purged, or never known, is Ok and writes nothing. The audit rows about the user
    /// stay with the numeric id (DESIGN 6.2 retained columns). A sign in or session creation that
    /// waits on the row lock finds no user after the commit and answers as for an unknown user
    /// (401); one that committed before is deleted here. The caller runs steps 1 to 7 first:
    /// deleting the `users` row cascades to any row of another crate still naming the user.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let out = async {
            if lock_user(&mut tx, user_id).await?.is_none() {
                return Ok(());
            }
            for statement in LOCK_CASCADE_SQL {
                sqlx::query(statement)
                    .bind(user_id.as_i64())
                    .execute(&mut *tx)
                    .await?;
            }
            for statement in [
                "DELETE FROM sessions WHERE id = ANY(ARRAY( \
                   SELECT id FROM sessions WHERE user_id = $1 ORDER BY id FOR UPDATE))",
                "DELETE FROM passkeys WHERE user_id = $1",
                "DELETE FROM recovery_codes WHERE user_id = $1",
                "DELETE FROM password_credentials WHERE user_id = $1",
                "DELETE FROM identities WHERE user_id = $1",
                "UPDATE invite_codes SET used_by = NULL WHERE used_by = $1",
                SCRUB_DECIDED_JOBS_SQL,
                "DELETE FROM users WHERE id = $1",
            ] {
                sqlx::query(statement)
                    .bind(user_id.as_i64())
                    .execute(&mut *tx)
                    .await?;
            }
            Ok(())
        }
        .await;
        finish_sqlx(tx, out).await
    }

    /// What this crate holds about the user, for the data export (PRD R48), read in one
    /// snapshot: the profile with its settings, whether a password is set, the passkeys (id,
    /// name, dates), how many recovery codes are left, the public identity key, the sessions and
    /// the security events. Never a secret: no password hash, recovery code hash, passkey key
    /// material, session token or token hash, identity escrow or its salt. `RowNotFound` for an
    /// unknown user.
    pub async fn export_user(&self, user_id: Id) -> Result<Value, sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        let out = export_in(&mut tx, user_id).await;
        finish_sqlx(tx, out).await
    }

    /// Which of `session_ids` the session layer would refuse now, and why, in one query: the
    /// hub's session check (DESIGN 4.2.11). An id that is live, of an active user, is left out.
    pub async fn ended_sessions(
        &self,
        session_ids: &[Id],
    ) -> Result<Vec<(Id, SessionEnd)>, sqlx::Error> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let raw: Vec<i64> = session_ids.iter().map(|id| id.as_i64()).collect();
        let rows: Vec<(i64, bool)> = sqlx::query_as(ENDED_SQL)
            .bind(&raw)
            .bind(i32::try_from(self.inner.cfg.session_idle_days).unwrap_or(i32::MAX))
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, pending)| {
                let end = if pending {
                    SessionEnd::AccountPending
                } else {
                    SessionEnd::Ended
                };
                (Id::from_i64(id), end)
            })
            .collect())
    }
}

type ProfileRow = (
    i64,
    String,
    String,
    String,
    Option<String>,
    bool,
    bool,
    time::Date,
    i16,
    i16,
    bool,
    Option<Timestamp>,
    i16,
    i16,
    i32,
    Timestamp,
);

async fn export_in(conn: &mut sqlx::PgConnection, user_id: Id) -> Result<Value, sqlx::Error> {
    let uid = user_id.as_i64();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *conn)
        .await?;
    let p: ProfileRow = sqlx::query_as(
        "SELECT id, username, display_name, bio, avatar::text, is_private, show_activity, \
                adult_from, role, state, restricted, deletion_due_at, feed_mode_default, \
                reels_mode_default, terms_version, created_at \
         FROM users WHERE id = $1",
    )
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    let hide_notes: bool = sqlx::query_scalar("SELECT hide_notes FROM users WHERE id = $1")
        .bind(uid)
        .fetch_one(&mut *conn)
        .await?;
    let password: Option<Timestamp> =
        sqlx::query_scalar("SELECT updated_at FROM password_credentials WHERE user_id = $1")
            .bind(uid)
            .fetch_optional(&mut *conn)
            .await?;
    let passkeys: Vec<(Vec<u8>, String, Timestamp, Option<Timestamp>)> = sqlx::query_as(
        "SELECT credential_id, name, created_at, last_used_at FROM passkeys \
         WHERE user_id = $1 ORDER BY created_at, credential_id",
    )
    .bind(uid)
    .fetch_all(&mut *conn)
    .await?;
    let (total, unused): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE used_at IS NULL) \
         FROM recovery_codes WHERE user_id = $1",
    )
    .bind(uid)
    .fetch_one(&mut *conn)
    .await?;
    type IdentityRow = (Vec<u8>, i64, Timestamp, Option<Timestamp>, bool);
    let identity: Option<IdentityRow> = sqlx::query_as(
        "SELECT identity_key, seq, created_at, reset_at, rotation_due \
         FROM identities WHERE user_id = $1",
    )
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await?;
    type SessionRow = (
        i64,
        Timestamp,
        Timestamp,
        Timestamp,
        Option<Timestamp>,
        String,
    );
    let sessions: Vec<SessionRow> = sqlx::query_as(
        "SELECT id, created_at, last_seen_at, expires_at, ended_at, user_agent \
         FROM sessions WHERE user_id = $1 ORDER BY id DESC",
    )
    .bind(uid)
    .fetch_all(&mut *conn)
    .await?;
    let events: Vec<(String, Timestamp)> = sqlx::query_as(concat!(
        "SELECT action, at FROM audit_log \
         WHERE object_type = 'user' AND object_id = $1 AND action IN (",
        security_event_list!(),
        ") ORDER BY at DESC, id DESC"
    ))
    .bind(uid)
    .fetch_all(&mut *conn)
    .await?;

    Ok(json!({
        "profile": {
            "id": Id::from_i64(p.0),
            "username": p.1,
            "display_name": p.2,
            "bio": p.3,
            "avatar": crate::parse_avatar(p.4.as_deref()),
            "created_at": ts(Some(p.15)),
            // The service keeps the day a minor turns 18 until it passes, and for an adult only
            // the fact that they are one.
            "adult": !age::is_minor(p.7, age::today()),
            "adult_from": age::is_minor(p.7, age::today()).then(|| date(p.7)),
            "terms_version": p.14,
            "role": role_name(p.8),
            "state": state_name(p.9),
            "restricted": p.10,
            "deletion_due_at": ts(p.11),
            "settings": {
                "feed_mode_default": feed_mode_name(p.12),
                "reels_mode_default": reels_mode_name(p.13),
                "is_private": p.5,
                "show_activity": p.6,
                "hide_notes": hide_notes,
            },
        },
        "password": { "set": password.is_some(), "updated_at": ts(password) },
        "passkeys": passkeys.into_iter().map(|(id, name, created, used)| json!({
            "credential_id": URL_SAFE_NO_PAD.encode(id),
            "name": name,
            "created_at": ts(Some(created)),
            "last_used_at": ts(used),
        })).collect::<Vec<_>>(),
        "recovery_codes": { "total": total, "unused": unused },
        "identity": identity.map(|(key, seq, created, reset, due)| json!({
            "identity_key": STANDARD.encode(key),
            "seq": seq,
            "created_at": ts(Some(created)),
            "reset_at": ts(reset),
            "rotation_due": due,
        })),
        "sessions": sessions.into_iter().map(|(id, created, seen, expires, ended, agent)| json!({
            "id": Id::from_i64(id),
            "created_at": ts(Some(created)),
            "last_seen_at": ts(Some(seen)),
            "expires_at": ts(Some(expires)),
            "ended_at": ts(ended),
            "user_agent": agent,
        })).collect::<Vec<_>>(),
        "security_events": events.into_iter().map(|(action, at)| json!({
            "action": action,
            "at": ts(Some(at)),
        })).collect::<Vec<_>>(),
    }))
}
