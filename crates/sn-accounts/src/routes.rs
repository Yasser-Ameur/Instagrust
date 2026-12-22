//! The account routes of DESIGN 4.4.3 owned by this crate: password sign up and login, logout,
//! and reading and changing the signed-in user.

use std::net::{IpAddr, SocketAddr};

use axum::Router;
use axum::extract::{ConnectInfo, Extension, FromRef, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sn_core::{
    ApiError, ErrorCode, FeedMode, Id, Json, RateAction, RateKey, RateKeyKind, Role, SignupMode,
    Timestamp,
};
use sqlx::Connection;

use crate::session::{SeenBefore, insert_session, new_token, user_agent};
use crate::{
    Accounts, CurrentUser, SessionToken, UserBrief, age, codes, passkeys, security, session_cookie,
};

const USERNAME_MAX: usize = 30;
const USERNAME_MIN: usize = 3;
pub(crate) const PASSWORD_MIN_BYTES: usize = 12;
pub(crate) const PASSWORD_MAX_BYTES: usize = 128;
const DISPLAY_NAME_MAX_CHARS: usize = 64;
const BIO_MAX_CHARS: usize = 300;
const IDENTITY_KEY_BYTES: usize = 32;
const ESCROW_SALT_BYTES: usize = 16;
/// AES-256-GCM of the 32 byte seed: 32 bytes of ciphertext and a 16 byte tag (DESIGN 4.10.2).
const ESCROW_BYTES: usize = 48;
const SECONDS_PER_DAY: u64 = 86_400;

/// The audit actions that are security events about the user (DESIGN 4.4.2 SecurityEvent); the
/// tests check that `security_event_list!` and the index name exactly these.
#[cfg(test)]
pub(crate) const SECURITY_EVENTS: &[&str] = &[
    "auth.recovery_used",
    "auth.password_changed",
    "auth.passkey_added",
    "auth.passkey_removed",
    "auth.recovery_codes_regenerated",
    "identity.rotated",
    "identity.reset",
    "device.certified",
    "device.revoked",
    "auth.login_failed_burst",
    "auth.passkey_clone_suspected",
];

/// The Me row, counting the security events about the user newer than $2 through
/// `audit_log_user_events`, at most 100 (the count saturates there, so a flood of unseen events
/// reads at most 100 index entries); a null $2 counts nothing and reads no audit row.
pub(crate) const ME_SQL: &str = concat!(
    "SELECT u.id, u.username, u.display_name, u.avatar::text, u.is_private, u.show_activity, \
            u.bio, u.role, u.feed_mode_default, u.reels_mode_default, u.deletion_due_at, \
            u.adult_from, \
            EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id), \
            (SELECT count(*) FROM (SELECT 1 FROM audit_log a WHERE $2::timestamptz IS NOT NULL \
               AND a.object_type = 'user' AND a.object_id = u.id \
               AND a.action IN (",
    security_event_list!(),
    ") AND a.at > $2 LIMIT 100) unseen), \
            u.hide_notes \
     FROM users u WHERE u.id = $1"
);

/// An id that could not be minted: 503 when the request can be tried again shortly
/// (`IdError::is_unavailable`), otherwise internal.
pub(crate) fn id_error(e: sn_core::IdError) -> ApiError {
    ApiError::from(e)
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Accounts: FromRef<S>,
    sn_core::RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/auth/signup/password", post(signup_password))
        .route("/auth/login/password", post(login_password))
        .route("/auth/logout", post(logout))
        .route("/me", get(get_me).patch(patch_me))
        .route("/auth/recover", post(security::recover))
        .route("/me/password", post(security::change_password))
        .route("/me/recovery-codes", post(security::regenerate_codes))
        .route("/me/sessions", get(security::list_sessions))
        .route("/me/sessions/{session_id}", delete(security::end_session))
        .route("/me/security-events", get(security::security_events))
        .route("/auth/signup/passkey/start", post(passkeys::signup_start))
        .route("/auth/signup/passkey/finish", post(passkeys::signup_finish))
        .route("/auth/login/passkey/start", post(passkeys::login_start))
        .route("/auth/login/passkey/finish", post(passkeys::login_finish))
        .route("/me/step-up/passkey/start", post(passkeys::step_up_start))
        .route("/me/step-up/passkey/finish", post(passkeys::step_up_finish))
        .route("/me/passkeys", get(passkeys::list))
        .route("/me/passkeys/start", post(passkeys::add_start))
        .route("/me/passkeys/finish", post(passkeys::add_finish))
        .route("/me/passkeys/{credential_id}", delete(passkeys::remove))
}

/// 3 to 30 characters of A-Z, a-z, 0-9, `_` and `.`, the check of `users.username`.
pub(crate) fn valid_username(name: &str) -> bool {
    (USERNAME_MIN..=USERNAME_MAX).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
}

pub(crate) fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

/// The client address of DESIGN 4.4.1. The server must be started with connection info; without
/// it there is no address to limit, and the request fails rather than share one key.
pub(crate) struct ClientAddr(pub(crate) IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for ClientAddr {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let Some(ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>().copied()
        else {
            return Err(ApiError::internal(
                "reading the client address",
                &"the request carries no connection info",
            ));
        };
        let (ip, from_header) = sn_core::client_ip_trusted(&parts.headers, peer);
        if is_loopback(peer.ip()) && !from_header {
            tracing::warn!(
                "a request from a loopback peer has no usable X-Forwarded-For entry; \
                 every such request shares one rate key"
            );
        }
        Ok(ClientAddr(ip))
    }
}

fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

// Request bodies. None derives Debug, so a password cannot reach a log line by formatting.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignupPassword {
    username: String,
    password: String,
    birth_month: String,
    terms_version: i32,
    invite_code: Option<String>,
    identity: IdentityUpload,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityUpload {
    identity_key: String,
    escrow: String,
    escrow_salt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginPassword {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchMe {
    display_name: Option<String>,
    bio: Option<String>,
    settings: Option<SettingsPatch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    feed_mode_default: Option<String>,
    reels_mode_default: Option<String>,
    is_private: Option<bool>,
    show_activity: Option<bool>,
    hide_notes: Option<bool>,
}

// Response shapes of DESIGN 4.4.2.

#[derive(Serialize)]
pub(crate) struct Me {
    user: UserBrief,
    role: &'static str,
    is_minor: bool,
    settings: Settings,
    bio: String,
    pending_deletion_at: Option<String>,
    has_password: bool,
    security_events_since_last_seen: i64,
}

#[derive(Serialize)]
struct Settings {
    feed_mode_default: &'static str,
    reels_mode_default: &'static str,
    is_private: bool,
    show_activity: bool,
    hide_notes: bool,
}

#[derive(Serialize)]
struct SignedUp {
    me: Me,
    recovery_codes: Vec<String>,
}

#[derive(Serialize)]
struct SignedIn {
    me: Me,
}

pub(crate) fn role_name(role: i16) -> &'static str {
    match Role::from_i16(role) {
        Some(Role::Admin) => "admin",
        Some(Role::Moderator) => "moderator",
        _ => "user",
    }
}

pub(crate) fn feed_mode_name(mode: i16) -> &'static str {
    if mode == FeedMode::Ranked as i16 {
        "ranked"
    } else {
        "chronological"
    }
}

pub(crate) fn reels_mode_name(mode: i16) -> &'static str {
    if mode == FeedMode::Ranked as i16 {
        "ranked"
    } else {
        "popular"
    }
}

pub(crate) fn rfc3339(t: Timestamp) -> Option<String> {
    t.format(&time::format_description::well_known::Rfc3339)
        .ok()
}

/// The decoded identity upload, checked against the lengths of DESIGN 4.3.2 and 4.10.2.
pub(crate) struct Identity {
    pub(crate) key: Vec<u8>,
    pub(crate) escrow: Vec<u8>,
    pub(crate) salt: Vec<u8>,
}

fn decode_identity(upload: &IdentityUpload) -> Result<Identity, ApiError> {
    let decode = |field: &str, value: &str, len: usize| {
        STANDARD
            .decode(value)
            .ok()
            .filter(|bytes| bytes.len() == len)
            .ok_or_else(|| invalid(&format!("identity.{field} must be {len} bytes in base64")))
    };
    Ok(Identity {
        key: decode("identity_key", &upload.identity_key, IDENTITY_KEY_BYTES)?,
        escrow: decode("escrow", &upload.escrow, ESCROW_BYTES)?,
        salt: decode("escrow_salt", &upload.escrow_salt, ESCROW_SALT_BYTES)?,
    })
}

/// The sign up fields both sign up routes check, as they will be written.
pub(crate) struct SignupFields {
    pub(crate) identity: Identity,
    pub(crate) invite_hash: Option<Vec<u8>>,
    pub(crate) adult_from: time::Date,
    pub(crate) minor: bool,
}

/// The checks of a sign up that need no database, in the order of DESIGN 4.4.3: username shape,
/// password length (when the route takes one), birth month, terms, identity lengths, the invite's
/// format (or a closed sign up), then the age rule. None of them spends rate budget.
pub(crate) fn check_signup(
    cfg: &sn_core::AuthConfig,
    username: &str,
    password: Option<&str>,
    birth_month: &str,
    terms_version: i32,
    invite_code: Option<&str>,
    identity: &IdentityUpload,
) -> Result<SignupFields, ApiError> {
    if !valid_username(username) {
        return Err(invalid(
            "username must be 3 to 30 characters of letters, digits, _ and .",
        ));
    }
    if password.is_some_and(|p| !(PASSWORD_MIN_BYTES..=PASSWORD_MAX_BYTES).contains(&p.len())) {
        return Err(invalid("password must be 12 to 128 bytes"));
    }
    let (year, month) = age::parse_birth_month(birth_month)
        .ok_or_else(|| invalid("birth_month must be YYYY-MM"))?;
    let today = age::today();
    if !age::plausible(year, month, today) {
        return Err(invalid(
            "birth_month must be from 1900-01 to the current month",
        ));
    }
    if terms_version != cfg.terms_version {
        return Err(invalid("accept the current terms first"));
    }
    let identity = decode_identity(identity)?;
    let invite_hash = match cfg.signup_mode {
        SignupMode::Closed => {
            return Err(ApiError::new(ErrorCode::Forbidden, "sign up is closed"));
        }
        SignupMode::Open => None,
        SignupMode::Invite => Some(
            invite_code
                .and_then(|typed| codes::normalize(typed, codes::INVITE_LEN))
                .map(|code| codes::hash(&code))
                .ok_or_else(invite_refused)?,
        ),
    };
    if !age::old_enough(year, month, cfg.min_age_years, today) {
        return Err(ApiError::new(
            ErrorCode::UnderMinimumAge,
            "you are below the minimum age",
        ));
    }
    let adult_from = age::adult_from(year, month);
    Ok(SignupFields {
        identity,
        invite_hash,
        // Kept only while it is ahead: an adult at sign up keeps no date at all.
        adult_from: age::stored_adult_from(adult_from, today),
        minor: age::is_minor(adult_from, today),
    })
}

/// How a new user signs in.
pub(crate) enum NewCredential {
    /// The PHC string of the password hash.
    Password(String),
    /// A passkey: its credential id and its webauthn-rs serde form.
    Passkey {
        credential_id: Vec<u8>,
        passkey: String,
    },
}

/// What sign up writes, decided before the transaction starts.
pub(crate) struct NewUser {
    pub(crate) user_id: Id,
    pub(crate) username: String,
    pub(crate) credential: NewCredential,
    pub(crate) identity: Identity,
    pub(crate) adult_from: time::Date,
    pub(crate) minor: bool,
    pub(crate) terms_version: i32,
    pub(crate) invite_hash: Option<Vec<u8>>,
    /// The canonical recovery codes, hashed with the user id once it is minted.
    pub(crate) recovery_codes: Vec<String>,
    pub(crate) token: SessionToken,
    pub(crate) user_agent: String,
}

async fn signup_password(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    Json(body): Json<SignupPassword>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    let cfg = &inner.cfg;

    // Validation that needs no database comes first and spends no rate budget, so a typo does
    // not lock the address out.
    let SignupFields {
        identity,
        invite_hash,
        adult_from,
        minor,
    } = check_signup(
        cfg,
        &body.username,
        Some(&body.password),
        &body.birth_month,
        body.terms_version,
        body.invite_code.as_deref(),
        &body.identity,
    )?;

    // A repeat of a sign up whose reply was lost (DESIGN 4.4.3): the cheap checks first, then the
    // rate limit as for any sign up, then one verification in the gate, then the transaction.
    let resume = accounts.resume_candidate(&body.username, &identity).await?;
    inner.limiter.check(RateAction::Signup, &RateKey::Ip(ip))?;
    if let Some(candidate) = resume {
        let verified = inner
            .hasher
            .admit()?
            .verify(body.password, Some(candidate.phc.clone()))
            .await?;
        if verified
            && let Some(resumed) = accounts
                .resume_signup(&candidate, &identity, &user_agent(&headers))
                .await?
        {
            let me = accounts.load_me(resumed.user_id, None).await?;
            return Ok(signed_up(
                me,
                &resumed.token,
                resumed.recovery_codes,
                cfg.session_absolute_days,
            ));
        }
        // No resume: the answer the request got before resumes existed, without a second hash.
        if let Some(hash) = &invite_hash {
            check_invite(&inner.pool, hash).await?;
        }
        return Err(username_taken());
    }

    // An invite that cannot be used costs no hash. The check holds no place in the hashing gate;
    // the transaction checks the invite again under its row lock.
    if let Some(hash) = &invite_hash {
        check_invite(&inner.pool, hash).await?;
    }
    let phc = inner.hasher.admit()?.hash(body.password).await?;

    let mut recovery_codes = Vec::with_capacity(codes::RECOVERY_COUNT);
    let mut canonical_codes = Vec::with_capacity(codes::RECOVERY_COUNT);
    for _ in 0..codes::RECOVERY_COUNT {
        let code = codes::generate(codes::RECOVERY_LEN)
            .map_err(|e| ApiError::internal("drawing a recovery code", &e))?;
        recovery_codes.push(codes::display(&code));
        canonical_codes.push(code);
    }
    let new = NewUser {
        user_id: inner.ids.next_id().map_err(id_error)?,
        username: body.username,
        credential: NewCredential::Password(phc),
        identity,
        adult_from,
        minor,
        terms_version: body.terms_version,
        invite_hash,
        recovery_codes: canonical_codes,
        token: new_token()?,
        user_agent: user_agent(&headers),
    };
    accounts.create_user(&new).await?;
    let me = new_me(new.user_id, new.username, new.minor, true);
    Ok(signed_up(
        me,
        &new.token,
        recovery_codes,
        cfg.session_absolute_days,
    ))
}

/// The Me of a user who has just signed up: defaults everywhere, no security event yet.
pub(crate) fn new_me(user_id: Id, username: String, minor: bool, has_password: bool) -> Me {
    Me {
        user: UserBrief {
            id: user_id,
            username,
            display_name: String::new(),
            avatar: None,
            is_private: minor,
        },
        role: role_name(Role::User as i16),
        is_minor: minor,
        settings: default_settings(minor),
        bio: String::new(),
        pending_deletion_at: None,
        has_password,
        security_events_since_last_seen: 0,
    }
}

/// 201 `{"me":Me,"recovery_codes":[...]}` with the cookie of a new session, never cached.
pub(crate) fn signed_up(
    me: Me,
    token: &SessionToken,
    recovery_codes: Vec<String>,
    absolute_days: u32,
) -> Response {
    let cookie = session_cookie(token, u64::from(absolute_days) * SECONDS_PER_DAY);
    (
        StatusCode::CREATED,
        [
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Json(SignedUp { me, recovery_codes }),
    )
        .into_response()
}

/// 403 unless the invite is still unused. It holds no place in the hashing gate.
pub(crate) async fn check_invite(pool: &sqlx::PgPool, hash: &[u8]) -> Result<(), ApiError> {
    let unused: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM invite_codes WHERE code_hash = $1 AND used_at IS NULL)",
    )
    .bind(hash)
    .fetch_one(pool)
    .await
    .map_err(|e| sn_db::map_err("checking an invite code", e))?;
    if unused {
        Ok(())
    } else {
        Err(invite_refused())
    }
}

pub(crate) fn username_taken() -> ApiError {
    ApiError::new(ErrorCode::UsernameTaken, "that username is taken")
}

fn invite_refused() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "a valid unused invite code is required",
    )
}

/// Minors are private, hide their activity and get the non-profiled modes; adults are public
/// and get the ranked modes (DESIGN 4.3.2, PRD R4).
fn default_settings(minor: bool) -> Settings {
    let (feed, reels) = default_modes(minor);
    Settings {
        feed_mode_default: feed_mode_name(feed),
        reels_mode_default: reels_mode_name(reels),
        is_private: minor,
        show_activity: !minor,
        hide_notes: false,
    }
}

fn default_modes(minor: bool) -> (i16, i16) {
    if minor {
        (FeedMode::Chronological as i16, FeedMode::Popular as i16)
    } else {
        (FeedMode::Ranked as i16, FeedMode::Ranked as i16)
    }
}

impl Accounts {
    /// Writes the user, password, identity, recovery codes, invite use, session and audit rows in
    /// one transaction, which ends with an explicit commit or rollback on every path.
    pub(crate) async fn create_user(&self, new: &NewUser) -> Result<(), ApiError> {
        let mut conn = self
            .inner
            .pool
            .acquire()
            .await
            .map_err(|e| sn_db::map_err("starting sign up", e))?;
        let mut tx = conn
            .begin()
            .await
            .map_err(|e| sn_db::map_err("starting sign up", e))?;
        match self.insert_user(&mut tx, new).await {
            Ok(()) => tx
                .commit()
                .await
                .map_err(|e| sn_db::map_err("committing sign up", e)),
            Err(e) => {
                // The first error is the one to report; a failed rollback closes the connection.
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }

    async fn insert_user(
        &self,
        tx: &mut sqlx::PgConnection,
        new: &NewUser,
    ) -> Result<(), ApiError> {
        let inner = &self.inner;
        let user_id = new.user_id;
        let (feed, reels) = default_modes(new.minor);
        sqlx::query(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
             feed_mode_default, reels_mode_default, terms_version) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(user_id.as_i64())
        .bind(&new.username)
        .bind(new.minor)
        .bind(!new.minor)
        .bind(new.adult_from)
        .bind(feed)
        .bind(reels)
        .bind(new.terms_version)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db) if db.constraint() == Some("users_username_lower") => {
                username_taken()
            }
            // The user id comes with a passkey sign up token: that sign up finished already.
            sqlx::Error::Database(db) if db.constraint() == Some("users_pkey") => ApiError::new(
                ErrorCode::Conflict,
                "this sign up is finished already; sign in with its passkey",
            ),
            _ => sn_db::map_err("inserting a user", e),
        })?;

        if let Some(hash) = &new.invite_hash {
            let used = sqlx::query(
                "UPDATE invite_codes SET used_by = $2, used_at = now() \
                 WHERE code_hash = $1 AND used_at IS NULL",
            )
            .bind(hash)
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(|e| sn_db::map_err("using an invite code", e))?;
            if used.rows_affected() != 1 {
                return Err(invite_refused());
            }
        }

        let failed = |e| ApiError::internal("writing a new user", &e);
        match &new.credential {
            NewCredential::Password(phc) => {
                sqlx::query("INSERT INTO password_credentials (user_id, phc) VALUES ($1, $2)")
                    .bind(user_id.as_i64())
                    .bind(phc)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
            }
            NewCredential::Passkey {
                credential_id,
                passkey,
            } => {
                // A credential registered to anyone already is refused (webauthn-rs leaves this
                // check to the caller): a replayed registration, so the sign up conflicts.
                let added = sqlx::query(
                    "INSERT INTO passkeys (credential_id, user_id, passkey) VALUES ($1, $2, $3::jsonb) \
                     ON CONFLICT (credential_id) DO NOTHING",
                )
                .bind(credential_id)
                .bind(user_id.as_i64())
                .bind(passkey)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
                if added.rows_affected() != 1 {
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        "this passkey is registered already; sign in with it",
                    ));
                }
            }
        }
        sqlx::query(
            "INSERT INTO identities (user_id, identity_key, escrow, escrow_salt) VALUES ($1, $2, $3, $4)",
        )
        .bind(user_id.as_i64())
        .bind(&new.identity.key)
        .bind(&new.identity.escrow)
        .bind(&new.identity.salt)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            "INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, unnest($2::bytea[])",
        )
        .bind(user_id.as_i64())
        .bind(
            new.recovery_codes
                .iter()
                .map(|code| codes::recovery_hash(user_id, code))
                .collect::<Vec<_>>(),
        )
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let session_id = inner.ids.next_id().map_err(id_error)?;
        insert_session(
            tx,
            session_id,
            user_id,
            &new.token,
            inner.cfg.session_absolute_days,
            &new.user_agent,
        )
        .await
        .map_err(failed)?;

        // Last, so the audit chain's lock is held only until the commit right after.
        for (action, detail) in [
            ("auth.signup", serde_json::json!({})),
            ("identity.set", serde_json::json!({ "seq": 1 })),
        ] {
            sn_db::audit::append(
                tx,
                &inner.ids,
                sn_db::audit::AuditEntry {
                    actor_id: Some(user_id),
                    action,
                    object_type: "user",
                    object_id: user_id,
                    detail,
                },
            )
            .await
            .map_err(failed)?;
        }
        Ok(())
    }

    /// The Me shape, counting the security events about the user newer than `seen_before`. A
    /// session that has just started has seen nothing before, so None counts none.
    pub(crate) async fn load_me(
        &self,
        user_id: Id,
        seen_before: Option<Timestamp>,
    ) -> Result<Me, ApiError> {
        Self::load_me_in(&self.inner.pool, user_id, seen_before).await
    }

    /// `load_me` through `executor`, such as a transaction not yet committed.
    pub(crate) async fn load_me_in<'e, E: sqlx::PgExecutor<'e>>(
        executor: E,
        user_id: Id,
        seen_before: Option<Timestamp>,
    ) -> Result<Me, ApiError> {
        type Row = (
            i64,
            String,
            String,
            Option<String>,
            bool,
            bool,
            String,
            i16,
            i16,
            i16,
            Option<Timestamp>,
            time::Date,
            bool,
            i64,
            bool,
        );
        let row: Option<Row> = sqlx::query_as(ME_SQL)
            .bind(user_id.as_i64())
            .bind(seen_before)
            .fetch_optional(executor)
            .await
            .map_err(|e| sn_db::map_err("loading the signed-in user", e))?;
        let Some(row) = row else {
            return Err(ApiError::new(ErrorCode::Unauthenticated, "sign in first"));
        };
        Ok(Me {
            user: UserBrief {
                id: Id::from_i64(row.0),
                username: row.1,
                display_name: row.2,
                avatar: crate::parse_avatar(row.3.as_deref()),
                is_private: row.4,
            },
            role: role_name(row.7),
            is_minor: age::is_minor(row.11, age::today()),
            settings: Settings {
                feed_mode_default: feed_mode_name(row.8),
                reels_mode_default: reels_mode_name(row.9),
                is_private: row.4,
                show_activity: row.5,
                hide_notes: row.14,
            },
            bio: row.6,
            pending_deletion_at: row.10.and_then(rfc3339),
            has_password: row.12,
            security_events_since_last_seen: row.13,
        })
    }
}

async fn login_password(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    Json(body): Json<LoginPassword>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    // Address first; a refusal by either key spends neither.
    if let Err(refusal) = inner.limiter.check_all_detailed(
        RateAction::Login,
        &[RateKey::Ip(ip), RateKey::Name(body.username.clone())],
    ) {
        if refusal.refused.contains(&RateKeyKind::Name) {
            accounts.note_failed_burst(&body.username);
        }
        return Err(refusal.error);
    }
    let ticket = inner.hasher.admit()?;

    // The lookup returns its connection to the pool before the hash runs. A name that cannot be
    // a username skips the query and still verifies the dummy hash, like an unknown name.
    let found: Option<(i64, i16, Option<String>)> = if valid_username(&body.username) {
        sqlx::query_as(
            "SELECT u.id, u.state, p.phc FROM users u \
             LEFT JOIN password_credentials p ON p.user_id = u.id \
             WHERE u.username_lower = lower($1)",
        )
        .bind(&body.username)
        .fetch_optional(&inner.pool)
        .await
        .map_err(|e| sn_db::map_err("looking up a login", e))?
    } else {
        None
    };
    let phc = found.as_ref().and_then(|(_, _, phc)| phc.clone());
    let matched = ticket.verify(body.password, phc).await?;
    let Some((user_id, state, Some(verified))) = found.filter(|_| matched) else {
        return Err(ApiError::new(
            ErrorCode::InvalidCredentials,
            "wrong username or password",
        ));
    };
    // Only someone who knows the password learns that the account is suspended.
    if state != 0 && state != 2 {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "this account is suspended",
        ));
    }

    let user_id = Id::from_i64(user_id);
    let token = new_token()?;
    accounts
        .start_session(user_id, &verified, &token, &user_agent(&headers))
        .await?;
    let me = accounts.load_me(user_id, None).await?;
    Ok(signed_in(me, &token, inner.cfg.session_absolute_days))
}

/// 200 `{"me":Me}` with the cookie of a new session that lives `absolute_days`, never cached.
pub(crate) fn signed_in(me: Me, token: &SessionToken, absolute_days: u32) -> Response {
    let cookie = session_cookie(token, u64::from(absolute_days) * SECONDS_PER_DAY);
    (
        [
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Json(SignedIn { me }),
    )
        .into_response()
}

impl Accounts {
    /// After the username key of the login rule refused a login, queues the name for the failed
    /// login burst check (`burst`). The request does nothing else, known user or not, and holds
    /// no place in the hashing gate.
    fn note_failed_burst(&self, username: &str) {
        if valid_username(username) {
            self.inner.burst.note(username);
        }
    }

    /// One transaction: the user's id, a per user transaction lock (7003, the id folded to 31
    /// bits) so two checks for one user cannot both write, then one query on
    /// `audit_log_user_events` for a burst row in the last hour, then the audit row.
    pub(crate) async fn audit_failed_burst(&self, username: &str) -> Result<(), sqlx::Error> {
        let inner = &self.inner;
        let mut conn = inner.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let written = async {
            let user: Option<i64> =
                sqlx::query_scalar("SELECT id FROM users WHERE username_lower = lower($1)")
                    .bind(username)
                    .fetch_optional(&mut *tx)
                    .await?;
            let Some(user) = user else {
                return Ok(());
            };
            sqlx::query("SELECT pg_advisory_xact_lock(7003, ($1 & 2147483647)::int)")
                .bind(user)
                .execute(&mut *tx)
                .await?;
            let recent: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM audit_log WHERE object_type = 'user' \
                 AND object_id = $1 AND at > now() - interval '1 hour' \
                 AND action = 'auth.login_failed_burst')",
            )
            .bind(user)
            .fetch_one(&mut *tx)
            .await?;
            if recent {
                return Ok(());
            }
            sn_db::audit::append(
                &mut tx,
                &inner.ids,
                sn_db::audit::AuditEntry {
                    actor_id: None,
                    action: "auth.login_failed_burst",
                    object_type: "user",
                    object_id: Id::from_i64(user),
                    detail: serde_json::json!({}),
                },
            )
            .await
            .map(|_| ())
        }
        .await;
        match written {
            Ok(()) => tx.commit().await,
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }

    /// Inserts a session and its `auth.login` audit row in one transaction that takes the user
    /// row first, as every sign in does, and checks under it that the password hash `verified`
    /// is still the stored one and the state again. A password change or a recovery that
    /// committed while the password was hashed replaced the hash, and its end of the user's
    /// sessions cannot reach a session started after it: 401, as for a wrong password. A
    /// suspension or a purge is seen here too (403 for a suspended user, whose password verified;
    /// 401 for a user gone, as for an unknown name). A change, suspension or purge that comes
    /// later ends or deletes the session this commits.
    async fn start_session(
        &self,
        user_id: Id,
        verified: &str,
        token: &SessionToken,
        user_agent: &str,
    ) -> Result<(), ApiError> {
        let inner = &self.inner;
        let session_id = inner.ids.next_id().map_err(id_error)?;
        let mut tx = security::begin(&inner.pool, "starting a session").await?;
        let written = async {
            let failed = |e| ApiError::internal("starting a session", &e);
            let wrong =
                || ApiError::new(ErrorCode::InvalidCredentials, "wrong username or password");
            let state = security::lock_user(&mut tx, user_id)
                .await
                .map_err(failed)?;
            // A statement of its own after the lock, so it reads what a change committed while
            // this transaction waited for the row.
            let current: Option<String> =
                sqlx::query_scalar("SELECT phc FROM password_credentials WHERE user_id = $1")
                    .bind(user_id.as_i64())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(failed)?;
            if current.as_deref() != Some(verified) {
                return Err(wrong());
            }
            match state {
                None => return Err(wrong()),
                Some(0 | 2) => {}
                Some(_) => {
                    return Err(ApiError::new(
                        ErrorCode::Forbidden,
                        "this account is suspended",
                    ));
                }
            }
            insert_session(
                &mut tx,
                session_id,
                user_id,
                token,
                inner.cfg.session_absolute_days,
                user_agent,
            )
            .await
            .map_err(failed)?;
            sn_db::audit::append(
                &mut tx,
                &inner.ids,
                sn_db::audit::AuditEntry {
                    actor_id: Some(user_id),
                    action: "auth.login",
                    object_type: "user",
                    object_id: user_id,
                    detail: serde_json::json!({ "method": "password" }),
                },
            )
            .await
            .map_err(failed)?;
            Ok(())
        }
        .await;
        security::finish(tx, written, "committing a session").await
    }
}

async fn logout(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(Empty {}): Json<Empty>,
) -> Result<Response, ApiError> {
    sqlx::query("UPDATE sessions SET ended_at = now() WHERE id = $1 AND ended_at IS NULL")
        .bind(user.session_id.as_i64())
        .execute(&accounts.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("ending a session", e))?;
    Ok((
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, crate::clear_session_cookie()),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response())
}

async fn get_me(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    seen: Option<Extension<SeenBefore>>,
) -> Result<Json<Me>, ApiError> {
    Ok(Json(
        accounts.load_me(user.user_id, seen_before(seen)).await?,
    ))
}

/// The session's previous last_seen_at, which session_layer put into the request.
fn seen_before(seen: Option<Extension<SeenBefore>>) -> Option<Timestamp> {
    seen.map(|Extension(s)| s.0)
}

/// Characters display_name and bio refuse: control characters (C0 with newline and tab, DEL, C1),
/// the bidirectional embedding, override and isolate controls (U+202A to U+202E, U+2066 to
/// U+2069), the line and paragraph separators (U+2028, U+2029) and U+FEFF. The zero width joiner
/// and non joiner and the left to right and right to left marks stay accepted: emoji sequences
/// and several scripts need them.
pub fn refused_in_text(c: char) -> bool {
    c.is_control()
        || ('\u{202A}'..='\u{202E}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}')
}

async fn patch_me(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    seen: Option<Extension<SeenBefore>>,
    Json(body): Json<PatchMe>,
) -> Result<Json<Me>, ApiError> {
    // Control characters (C0, DEL and C1, newline and tab included) are refused in every text
    // field: NUL cannot be stored at all, and the others have no place in a name or a bio.
    if [&body.display_name, &body.bio]
        .into_iter()
        .flatten()
        .any(|text| text.chars().any(refused_in_text))
    {
        return Err(invalid(
            "display_name and bio must not hold control, bidirectional control or separator characters",
        ));
    }
    if body
        .display_name
        .as_ref()
        .is_some_and(|d| d.chars().count() > DISPLAY_NAME_MAX_CHARS)
    {
        return Err(invalid("display_name must be at most 64 characters"));
    }
    if body
        .bio
        .as_ref()
        .is_some_and(|b| b.chars().count() > BIO_MAX_CHARS)
    {
        return Err(invalid("bio must be at most 300 characters"));
    }
    let settings = body.settings.unwrap_or(SettingsPatch {
        feed_mode_default: None,
        reels_mode_default: None,
        is_private: None,
        show_activity: None,
        hide_notes: None,
    });
    let feed = settings
        .feed_mode_default
        .as_deref()
        .map(|m| match m {
            "ranked" => Ok(FeedMode::Ranked as i16),
            "chronological" => Ok(FeedMode::Chronological as i16),
            _ => Err(invalid("feed_mode_default must be ranked or chronological")),
        })
        .transpose()?;
    let reels = settings
        .reels_mode_default
        .as_deref()
        .map(|m| match m {
            "ranked" => Ok(FeedMode::Ranked as i16),
            "popular" => Ok(FeedMode::Popular as i16),
            _ => Err(invalid("reels_mode_default must be ranked or popular")),
        })
        .transpose()?;
    let ranked = Some(FeedMode::Ranked as i16);
    if user.is_minor && (feed == ranked || reels == ranked) {
        return Err(invalid("the ranked mode is not offered to minors"));
    }

    sqlx::query(
        "UPDATE users SET display_name = coalesce($2, display_name), bio = coalesce($3, bio), \
         feed_mode_default = coalesce($4, feed_mode_default), \
         reels_mode_default = coalesce($5, reels_mode_default), \
         is_private = coalesce($6, is_private), show_activity = coalesce($7, show_activity), \
         hide_notes = coalesce($8, hide_notes) \
         WHERE id = $1",
    )
    .bind(user.user_id.as_i64())
    .bind(body.display_name)
    .bind(body.bio)
    .bind(feed)
    .bind(reels)
    .bind(settings.is_private)
    .bind(settings.show_activity)
    .bind(settings.hide_notes)
    .execute(&accounts.inner.pool)
    .await
    .map_err(|e| sn_db::map_err("updating the signed-in user", e))?;

    Ok(Json(
        accounts.load_me(user.user_id, seen_before(seen)).await?,
    ))
}
