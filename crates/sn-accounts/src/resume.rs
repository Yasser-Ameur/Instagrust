//! The sign up resume window (DESIGN 4.4.3).
//!
//! When the server creates an account and its reply is lost, a browser may send the same sign up
//! again by itself. For `auth.signup_resume_minutes` after the creation, a repeat that carries the
//! same username, an identity byte for byte equal to the stored one and a password that verifies,
//! on an account nothing has changed since (no recovery code used, password and identity as
//! created, no passkey, active), resumes that account: every session of the user ends, a new one
//! starts, and ten fresh recovery codes replace the unshown ones. Of concurrent repeats the last
//! to commit holds the valid session and codes; every earlier answer's are dead.
//!
//! Only a caller who holds the password and the exact identity, escrow included, can reach a
//! resume; anyone else gets the answer a taken username got before.

use sn_core::{ApiError, Id};

use crate::routes::{Identity, id_error};
use crate::security::{audit_user, fresh_codes, lock_user};
use crate::session::{insert_session, new_token};
use crate::{Accounts, SessionToken, codes};

/// An existing account a repeat may resume, before its password is checked.
pub(crate) struct Candidate {
    pub(crate) user_id: Id,
    /// The stored password hash the repeat's password is verified against; the resume requires
    /// it unchanged.
    pub(crate) phc: String,
}

/// A resumed account: the user, the new session's token and the codes to show.
pub(crate) struct Resumed {
    pub(crate) user_id: Id,
    pub(crate) token: SessionToken,
    pub(crate) recovery_codes: Vec<String>,
}

/// Equality of two byte strings in time that depends only on their lengths.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Accounts {
    /// The cheap checks of a repeat, before the rate limiter and any hash: the username exists,
    /// was created within the window, and holds exactly this identity. One statement, the same
    /// for every username.
    pub(crate) async fn resume_candidate(
        &self,
        username: &str,
        identity: &Identity,
    ) -> Result<Option<Candidate>, ApiError> {
        type Row = (i64, bool, Vec<u8>, Vec<u8>, Vec<u8>, Option<String>);
        let row: Option<Row> = sqlx::query_as(
            "SELECT u.id, u.created_at > now() - make_interval(mins => $2), \
                    i.identity_key, i.escrow, i.escrow_salt, p.phc \
             FROM users u JOIN identities i ON i.user_id = u.id \
             LEFT JOIN password_credentials p ON p.user_id = u.id \
             WHERE u.username_lower = lower($1)",
        )
        .bind(username)
        .bind(i32::try_from(self.inner.cfg.signup_resume_minutes).unwrap_or(i32::MAX))
        .fetch_optional(&self.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("looking up a sign up", e))?;
        let Some((id, recent, key, escrow, salt, phc)) = row else {
            return Ok(None);
        };
        let same = constant_time_eq(&key, &identity.key)
            & constant_time_eq(&escrow, &identity.escrow)
            & constant_time_eq(&salt, &identity.salt);
        Ok(match phc {
            Some(phc) if recent && same => Some(Candidate {
                user_id: Id::from_i64(id),
                phc,
            }),
            _ => None,
        })
    }

    /// Resumes `candidate`, whose password the caller verified, in one transaction under the
    /// user lock. None when the account no longer qualifies (the window closed, a credential
    /// changed, a recovery code was used, a passkey exists, or the account is not active), in
    /// which case nothing is written.
    pub(crate) async fn resume_signup(
        &self,
        candidate: &Candidate,
        identity: &Identity,
        user_agent: &str,
    ) -> Result<Option<Resumed>, ApiError> {
        let inner = &self.inner;
        let user_id = candidate.user_id;
        let (shown, canonical) = fresh_codes(codes::RECOVERY_COUNT, codes::RECOVERY_LEN)
            .map_err(|e| ApiError::internal("drawing recovery codes", &e))?;
        let hashes: Vec<Vec<u8>> = canonical
            .iter()
            .map(|code| codes::recovery_hash(user_id, code))
            .collect();
        let token = new_token()?;
        let session_id = inner.ids.next_id().map_err(id_error)?;
        let mut tx = inner
            .pool
            .begin()
            .await
            .map_err(|e| sn_db::map_err("starting a sign up resume", e))?;
        let out: Result<bool, sqlx::Error> = async {
            lock_user(&mut tx, user_id).await?;
            let eligible: Option<bool> = sqlx::query_scalar(
                "SELECT u.state = 0 \
                    AND u.created_at > now() - make_interval(mins => $2) \
                    AND p.updated_at = u.created_at AND p.phc = $3 \
                    AND i.created_at = u.created_at AND i.seq = 1 AND i.reset_at IS NULL \
                    AND i.identity_key = $4 AND i.escrow = $5 AND i.escrow_salt = $6 \
                    AND NOT EXISTS (SELECT 1 FROM recovery_codes r \
                                    WHERE r.user_id = u.id AND r.used_at IS NOT NULL) \
                    AND NOT EXISTS (SELECT 1 FROM passkeys k WHERE k.user_id = u.id) \
                 FROM users u JOIN identities i ON i.user_id = u.id \
                 JOIN password_credentials p ON p.user_id = u.id \
                 WHERE u.id = $1",
            )
            .bind(user_id.as_i64())
            .bind(i32::try_from(inner.cfg.signup_resume_minutes).unwrap_or(i32::MAX))
            .bind(&candidate.phc)
            .bind(&identity.key)
            .bind(&identity.escrow)
            .bind(&identity.salt)
            .fetch_optional(&mut *tx)
            .await?;
            if eligible != Some(true) {
                return Ok(false);
            }
            sqlx::query(
                "UPDATE sessions SET ended_at = now() WHERE user_id = $1 AND ended_at IS NULL",
            )
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
                .bind(user_id.as_i64())
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, unnest($2::bytea[])",
            )
            .bind(user_id.as_i64())
            .bind(&hashes)
            .execute(&mut *tx)
            .await?;
            insert_session(
                &mut tx,
                session_id,
                user_id,
                &token,
                inner.cfg.session_absolute_days,
                user_agent,
            )
            .await?;
            audit_user(
                &mut tx,
                &inner.ids,
                Some(user_id),
                "auth.signup_resumed",
                user_id,
                serde_json::json!({}),
            )
            .await?;
            Ok(true)
        }
        .await;
        match out {
            Ok(true) => {
                tx.commit()
                    .await
                    .map_err(|e| sn_db::map_err("committing a sign up resume", e))?;
                Ok(Some(Resumed {
                    user_id,
                    token,
                    recovery_codes: shown,
                }))
            }
            Ok(false) => {
                let _ = tx.rollback().await;
                Ok(None)
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(sn_db::map_err("resuming a sign up", e))
            }
        }
    }
}
