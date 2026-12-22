//! Accounts: users, password sign up and login, sessions and the session middleware
//! (DESIGN 4.2.5, 4.4.3, 4.4.4).
//!
//! Authentication happens once per request in `session_layer`, never in an extractor, so that a
//! rotated token can reach the response. The extractors only read what the layer put into the
//! request.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sn_core::{ApiError, ErrorCode, Id, IdGen, Role, Timestamp};

/// The audit actions that are security events about the user (DESIGN 4.4.2 SecurityEvent), as
/// an SQL list. Statements name them literally, so the planner can prove the predicate of the
/// partial index `audit_log_user_events`, which migration 0007 writes with the same list.
macro_rules! security_event_list {
    () => {
        "'auth.recovery_used', 'auth.password_changed', 'auth.passkey_added', \
         'auth.passkey_removed', 'auth.recovery_codes_regenerated', 'identity.rotated', \
         'identity.reset', 'device.certified', 'device.revoked', 'auth.login_failed_burst', \
         'auth.passkey_clone_suspected'"
    };
}

/// The rule that a session row aliased `s` is live, which the session lookup and
/// `ended_sessions` share: not ended, not past its absolute expiry, and seen within the idle
/// limit, the number of days bound to the placeholder given.
macro_rules! live_session {
    ($idle:literal) => {
        concat!(
            "s.ended_at IS NULL AND s.expires_at > now() \
             AND s.last_seen_at > now() - make_interval(days => ",
            $idle,
            ")"
        )
    };
}

mod age;
mod burst;
mod challenges;
mod codes;
mod lifecycle;
#[cfg(test)]
mod passkey_tests;
mod passkeys;
mod password;
mod prune;
mod resume;
mod routes;
mod sealed;
mod security;
#[cfg(test)]
mod security_tests;
mod session;
#[cfg(test)]
mod tests;

pub use lifecycle::SessionEnd;
pub use routes::{refused_in_text, router};
pub use security::StepUp;
pub use session::{clear_session_cookie, session_cookie, session_layer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserState {
    Active,
    PendingDeletion,
}

#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub user_id: Id,
    pub dense_id: u32,
    pub session_id: Id,
    pub session_created_at: Timestamp,
    pub role: Role,
    pub is_minor: bool,
    pub state: UserState,
}

/// Put into request extensions by session_layer. user is None for a request without a valid session.
#[derive(Clone, Debug)]
pub struct SessionContext {
    pub user: Option<CurrentUser>,
}

/// Reads SessionContext; 401 unauthenticated when user is None. Never touches the database.
impl<S: Send + Sync> FromRequestParts<S> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<SessionContext>()
            .and_then(|ctx| ctx.user.clone())
            .ok_or_else(|| ApiError::new(ErrorCode::Unauthenticated, "sign in first"))
    }
}

/// The signed-in user when there is one. Never rejects and never touches the database.
pub struct MaybeUser(pub Option<CurrentUser>);

impl<S: Send + Sync> FromRequestParts<S> for MaybeUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(MaybeUser(
            parts
                .extensions
                .get::<SessionContext>()
                .and_then(|ctx| ctx.user.clone()),
        ))
    }
}

/// A session token: 43 chars base64url of 32 random bytes. It has no Debug, so it cannot reach
/// a log line by formatting.
#[derive(Clone)]
pub struct SessionToken(pub String);

/// Routes a user pending deletion may still call.
pub const PENDING_DELETION_ALLOWED: &[(&str, &str)] = &[
    ("GET", "/api/v1/me"),
    ("POST", "/api/v1/me/restore"),
    ("POST", "/api/v1/auth/logout"),
];

/// The identity key row of a user (identities table, migration 0001).
#[derive(Clone, Debug)]
pub struct IdentityRow {
    pub identity_key: [u8; 32],
    pub escrow: Vec<u8>,
    pub escrow_salt: [u8; 16],
    pub seq: i64,
    pub rotation_signature: Option<[u8; 64]>,
    pub prev_identity_key: Option<[u8; 32]>,
    pub reset_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct UserBrief {
    pub id: Id,
    pub username: String,
    pub display_name: String,
    pub avatar: Option<sn_core::ImageRef>,
    pub is_private: bool,
}

/// The step up tries one session may make, from the account's own rule (`step_up` in the limits
/// table: ten an hour, five at once): the same refill, and the burst less three, never fewer
/// than two (or the account's burst when that is smaller). So the tries of one session can never
/// leave the account's other sessions fewer than three at once, and a session that has spent its
/// own waits alone.
fn session_step_up_rule(account: Option<sn_core::RateRule>) -> sn_core::RateRule {
    let (per_hour, burst) = account.map_or((10, 5), |r| (r.per_hour, r.burst));
    sn_core::RateRule {
        action: sn_core::RateAction::StepUp,
        key: sn_core::RateKeyKind::User,
        per_hour,
        burst: burst.saturating_sub(3).max(burst.min(2)),
    }
}

/// The accounts service. Cloning shares one pool, id generator, hashing gate and limiter.
#[derive(Clone)]
pub struct Accounts {
    inner: Arc<Inner>,
}

struct Inner {
    pool: sqlx::PgPool,
    ids: Arc<IdGen>,
    cfg: sn_core::AuthConfig,
    limiter: sn_core::RateLimiter,
    /// The step up tries of each session, so one session cannot spend the whole budget of the
    /// account (`Accounts::spend_step_up`).
    session_tries: sn_core::RateLimiter,
    hasher: password::Hasher,
    /// Usernames refused by the username key, waiting for the failed login burst check.
    burst: Arc<burst::BurstQueue>,
    /// The relying party of `auth.rp_id` and `auth.rp_origin`.
    webauthn: webauthn_rs::Webauthn,
    /// Passkey ceremonies between their start and their finish.
    challenges: challenges::Challenges<passkeys::Ceremony>,
    /// Seals visitor passkey ceremonies into the tokens the clients hold.
    sealer: sealed::Sealer,
    /// Suspected passkey clones whose audit row could not be written.
    clone_audit_failed: sn_core::Counter,
    /// Visitor passkey finishes that reached the verification of their passkey.
    visitor_verifications: sn_core::Counter,
}

impl Accounts {
    /// Fails when the Argon2 settings are invalid, the gate would admit nothing, `auth.rp_id` is
    /// not the domain of `auth.rp_origin` or a parent of it, or it is not called inside a Tokio
    /// runtime, where it starts the failed login burst workers.
    /// `public_media_prefix` is not used: avatars are stored as complete ImageRef values, whose
    /// URLs the media crate built with the prefix already.
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        cfg: &sn_core::AuthConfig,
        limiter: sn_core::RateLimiter,
        public_media_prefix: &str,
        metrics: sn_core::Metrics,
    ) -> Result<Accounts, String> {
        let _ = public_media_prefix;
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| "Accounts::new must run inside a Tokio runtime".to_owned())?;
        let hasher = password::Hasher::new(cfg, &metrics)?;
        let origin = webauthn_rs::prelude::Url::parse(&cfg.rp_origin)
            .map_err(|e| format!("auth.rp_origin is not a URL: {e}"))?;
        let webauthn = webauthn_rs::WebauthnBuilder::new(&cfg.rp_id, &origin)
            .and_then(webauthn_rs::WebauthnBuilder::build)
            .map_err(|e| format!("auth.rp_id and auth.rp_origin make no relying party: {e}"))?;
        let burst = Arc::new(burst::BurstQueue::new(&metrics));
        let inner = Arc::new(Inner {
            pool,
            ids,
            cfg: cfg.clone(),
            session_tries: sn_core::RateLimiter::new(&[session_step_up_rule(
                limiter.rule(sn_core::RateAction::StepUp, sn_core::RateKeyKind::User),
            )]),
            limiter,
            hasher,
            burst: burst.clone(),
            webauthn,
            challenges: challenges::Challenges::new(),
            sealer: sealed::Sealer::new()?,
            clone_audit_failed: metrics.counter("sn_auth_passkey_clone_audit_failed_total", &[]),
            visitor_verifications: metrics
                .counter("sn_auth_passkey_visitor_verifications_total", &[]),
        });
        burst::spawn_workers(&runtime, &inner, &burst);
        Ok(Accounts { inner })
    }

    /// The user and session for a cookie token, with the new token when this call rotated it.
    /// None for a token that is malformed, unknown, ended, expired, idle too long, past its
    /// grace after a rotation, or whose user is suspended.
    pub async fn authenticate(
        &self,
        cookie_token: &str,
    ) -> Result<Option<(CurrentUser, Option<SessionToken>)>, ApiError> {
        Ok(self
            .authenticate_session(cookie_token)
            .await?
            .map(|s| (s.user, s.rotated)))
    }

    /// Missing ids are omitted; the others come back in the order asked.
    pub async fn briefs(&self, ids: &[Id]) -> Result<Vec<UserBrief>, ApiError> {
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let rows: Vec<(i64, String, String, Option<String>, bool)> = sqlx::query_as(
            "SELECT id, username, display_name, avatar::text, is_private FROM users WHERE id = ANY($1)",
        )
        .bind(&raw)
        .fetch_all(&self.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("loading user briefs", e))?;
        let mut briefs: Vec<UserBrief> = rows
            .into_iter()
            .map(
                |(id, username, display_name, avatar, is_private)| UserBrief {
                    id: Id::from_i64(id),
                    username,
                    display_name,
                    avatar: parse_avatar(avatar.as_deref()),
                    is_private,
                },
            )
            .collect();
        briefs.sort_by_key(|b| raw.iter().position(|id| *id == b.id.as_i64()));
        Ok(briefs)
    }

    /// Case insensitive. A name that cannot be a username is None without a query.
    pub async fn id_by_username(&self, username: &str) -> Result<Option<Id>, ApiError> {
        if !routes::valid_username(username) {
            return Ok(None);
        }
        let id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM users WHERE username_lower = lower($1)")
                .bind(username)
                .fetch_optional(&self.inner.pool)
                .await
                .map_err(|e| sn_db::map_err("looking up a username", e))?;
        Ok(id.map(Id::from_i64))
    }

    pub async fn dense_of(&self, user_id: Id) -> Result<Option<u32>, ApiError> {
        let dense: Option<i32> = sqlx::query_scalar("SELECT dense_id FROM users WHERE id = $1")
            .bind(user_id.as_i64())
            .fetch_optional(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("looking up a dense id", e))?;
        Ok(dense.and_then(|d| u32::try_from(d).ok()))
    }

    /// RowNotFound for an unknown user.
    pub async fn is_minor(&self, user_id: Id) -> Result<bool, sqlx::Error> {
        let adult_from: time::Date =
            sqlx::query_scalar("SELECT adult_from FROM users WHERE id = $1")
                .bind(user_id.as_i64())
                .fetch_one(&self.inner.pool)
                .await?;
        Ok(age::is_minor(adult_from, age::today()))
    }

    pub async fn created_at(&self, user_id: Id) -> Result<Option<Timestamp>, sqlx::Error> {
        sqlx::query_scalar("SELECT created_at FROM users WHERE id = $1")
            .bind(user_id.as_i64())
            .fetch_optional(&self.inner.pool)
            .await
    }

    /// Sets or clears the avatar inside the caller's transaction.
    pub async fn set_avatar(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        media_id: Option<Id>,
        image: Option<&sn_core::ImageRef>,
    ) -> Result<(), sqlx::Error> {
        let avatar = image
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        sqlx::query("UPDATE users SET avatar_media_id = $2, avatar = $3::jsonb WHERE id = $1")
            .bind(user_id.as_i64())
            .bind(media_id.map(Id::as_i64))
            .bind(avatar)
            .execute(conn)
            .await?;
        Ok(())
    }

    pub async fn set_restricted(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        restricted: bool,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET restricted = $2 WHERE id = $1")
            .bind(user_id.as_i64())
            .bind(restricted)
            .execute(conn)
            .await?;
        Ok(())
    }
}

/// An avatar column holds an ImageRef as JSON; anything else reads as no avatar.
fn parse_avatar(text: Option<&str>) -> Option<sn_core::ImageRef> {
    text.and_then(|t| serde_json::from_str(t).ok())
}
