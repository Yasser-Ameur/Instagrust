//! Session tokens, the `sid` cookie and the session middleware (DESIGN 4.4.4).
//!
//! A token is 32 random bytes in base64url; the database holds only its SHA-256. A token older
//! than `auth.session_rotate_hours` is replaced on use, and the replaced token keeps working for
//! 60 s so that requests already in flight with it succeed.

use axum::extract::{OriginalUri, Request, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use sn_core::{ApiError, ErrorCode, Id, Role, Timestamp};

use crate::{
    Accounts, CurrentUser, PENDING_DELETION_ALLOWED, SessionContext, SessionToken, UserState, age,
};

const COOKIE_NAME: &str = "sid";
const TOKEN_BYTES: usize = 32;
/// base64url of 32 bytes without padding.
const TOKEN_CHARS: usize = 43;
/// The longest User-Agent kept with a session, in characters (the column's check).
const USER_AGENT_CHARS: usize = 200;

/// Put into request extensions by `session_layer` beside the SessionContext: the session's
/// `last_seen_at` as it was before this request, which `GET /me` counts security events from.
#[derive(Clone, Copy)]
pub(crate) struct SeenBefore(pub(crate) Timestamp);

/// What `authenticate` learns about a session.
pub(crate) struct Authenticated {
    pub(crate) user: CurrentUser,
    pub(crate) rotated: Option<SessionToken>,
    pub(crate) expires_at: Timestamp,
    pub(crate) seen_before: Timestamp,
}

/// A session row joined with its user, as the lookup reads it.
type SessionRow = (
    i64,        // session id
    i64,        // user id
    Timestamp,  // created_at
    Timestamp,  // last_seen_at
    Timestamp,  // expires_at
    bool,       // the token is the current one, not the previous one
    bool,       // rotation is due
    bool,       // last_seen_at is more than a minute old
    i32,        // dense_id
    i16,        // role
    i16,        // state
    time::Date, // adult_from
);

pub(crate) fn new_token() -> Result<SessionToken, ApiError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal("drawing a session token", &e))?;
    Ok(SessionToken(URL_SAFE_NO_PAD.encode(bytes)))
}

pub(crate) fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn well_formed(token: &str) -> bool {
    token.len() == TOKEN_CHARS
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The first `sid` cookie of the request.
fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .find_map(|pair| {
            pair.trim()
                .strip_prefix(COOKIE_NAME)
                .and_then(|rest| rest.strip_prefix('='))
                .map(str::to_owned)
        })
}

/// sid=..; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=..
pub fn session_cookie(token: &SessionToken, max_age_s: u64) -> HeaderValue {
    let value = format!(
        "{COOKIE_NAME}={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={max_age_s}",
        token.0
    );
    // A token is base64url, which a header value always holds; anything else clears the cookie.
    HeaderValue::from_str(&value).unwrap_or_else(|_| clear_session_cookie())
}

pub fn clear_session_cookie() -> HeaderValue {
    HeaderValue::from_static("sid=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0")
}

/// Seconds from now until `expires_at`, zero once it has passed.
pub(crate) fn max_age_until(expires_at: Timestamp) -> u64 {
    u64::try_from((expires_at - time::OffsetDateTime::now_utc()).whole_seconds()).unwrap_or(0)
}

/// The User-Agent header cut to the length the sessions table keeps.
pub(crate) fn user_agent(headers: &HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|ua| ua.chars().take(USER_AGENT_CHARS).collect())
        .unwrap_or_default()
}

/// Inserts session `id`, which ends `absolute_days` after now.
pub(crate) async fn insert_session(
    conn: &mut sqlx::PgConnection,
    id: Id,
    user_id: Id,
    token: &SessionToken,
    absolute_days: u32,
    user_agent: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at, user_agent) \
         VALUES ($1, $2, $3, now() + make_interval(days => $4), $5)",
    )
    .bind(id.as_i64())
    .bind(user_id.as_i64())
    .bind(token_hash(&token.0))
    .bind(clamp_i32(absolute_days))
    .bind(user_agent)
    .execute(conn)
    .await?;
    Ok(())
}

fn clamp_i32(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

impl Accounts {
    /// Steps 2 to 4 of DESIGN 4.4.4. Every statement runs on its own on the pool, so no
    /// connection or lock is held between them.
    pub(crate) async fn authenticate_session(
        &self,
        token: &str,
    ) -> Result<Option<Authenticated>, ApiError> {
        if !well_formed(token) {
            return Ok(None);
        }
        let hash = token_hash(token);
        let Some(mut row) = self.find_session(&hash).await? else {
            return Ok(None);
        };
        let state = match row.10 {
            0 => UserState::Active,
            2 => UserState::PendingDeletion,
            // Suspended, or a state this build does not know: not signed in.
            _ => return Ok(None),
        };

        let mut rotated = None;
        let (current, due, stale) = (row.5, row.6, row.7);
        if current && due {
            let new = new_token()?;
            let updated = sqlx::query(
                "UPDATE sessions SET prev_token_hash = token_hash, \
                 prev_valid_until = now() + interval '60 seconds', token_hash = $3, \
                 rotated_at = now(), last_seen_at = now() \
                 WHERE id = $1 AND token_hash = $2",
            )
            .bind(row.0)
            .bind(&hash)
            .bind(token_hash(&new.0))
            .execute(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("rotating a session", e))?;
            if updated.rows_affected() == 1 {
                rotated = Some(new);
            } else {
                // A concurrent request rotated first; this token is now the previous one and
                // works through its grace period, without a new cookie.
                match self.find_session(&hash).await? {
                    Some(again) => row = again,
                    None => return Ok(None),
                }
            }
        } else if stale {
            sqlx::query(
                "UPDATE sessions SET last_seen_at = now() \
                 WHERE id = $1 AND last_seen_at < now() - interval '1 minute'",
            )
            .bind(row.0)
            .execute(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("marking a session seen", e))?;
        }

        let user = CurrentUser {
            user_id: Id::from_i64(row.1),
            dense_id: u32::try_from(row.8).unwrap_or(0),
            session_id: Id::from_i64(row.0),
            session_created_at: row.2,
            role: Role::from_i16(row.9).unwrap_or(Role::User),
            is_minor: age::is_minor(row.11, age::today()),
            state,
        };
        Ok(Some(Authenticated {
            user,
            rotated,
            expires_at: row.4,
            seen_before: row.3,
        }))
    }

    /// The live session whose current token, or previous token within its grace, hashes to
    /// `hash`: not ended, not past its absolute expiry, seen within the idle limit.
    async fn find_session(&self, hash: &[u8]) -> Result<Option<SessionRow>, ApiError> {
        let cfg = &self.inner.cfg;
        sqlx::query_as(concat!(
            "SELECT s.id, s.user_id, s.created_at, s.last_seen_at, s.expires_at, \
                    s.token_hash = $1, \
                    s.rotated_at < now() - make_interval(hours => $2), \
                    s.last_seen_at < now() - interval '1 minute', \
                    u.dense_id, u.role, u.state, u.adult_from \
             FROM sessions s JOIN users u ON u.id = s.user_id \
             WHERE (s.token_hash = $1 OR (s.prev_token_hash = $1 AND s.prev_valid_until > now())) \
               AND ",
            live_session!("$3"),
            " LIMIT 1"
        ))
        .bind(hash)
        .bind(clamp_i32(cfg.session_rotate_hours))
        .bind(clamp_i32(cfg.session_idle_days))
        .fetch_optional(&self.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("looking up a session", e))
    }
}

/// The middleware, mounted by sn-api around every /api/v1 route (section 4.4.4 gives the steps):
/// reads the sid cookie, authenticates and rotates, enforces the pending deletion allowlist, runs the handler,
/// and appends Set-Cookie for a rotated token unless the handler already set sid.
pub async fn session_layer(
    State(accounts): State<Accounts>,
    mut req: Request,
    next: Next,
) -> Response {
    let mut rotated = None;
    let user = match cookie_token(req.headers()) {
        None => None,
        Some(token) => match accounts.authenticate_session(&token).await {
            Ok(Some(found)) => {
                req.extensions_mut().insert(SeenBefore(found.seen_before));
                rotated = found.rotated.map(|t| (t, found.expires_at));
                Some(found.user)
            }
            Ok(None) => None,
            Err(e) => return e.into_response(),
        },
    };

    let refused = user
        .as_ref()
        .is_some_and(|u| u.state == UserState::PendingDeletion && !allowed_while_pending(&req));
    let mut response = if refused {
        ApiError::new(
            ErrorCode::Forbidden,
            "this account is scheduled for deletion; restore it first",
        )
        .into_response()
    } else {
        req.extensions_mut().insert(SessionContext { user });
        next.run(req).await
    };

    // The rotated token reaches the browser even on a refusal, because the old one stops working
    // after its grace period.
    if let Some((token, expires_at)) = rotated
        && !sets_sid(&response)
    {
        response.headers_mut().append(
            header::SET_COOKIE,
            session_cookie(&token, max_age_until(expires_at)),
        );
        // A response that carries a session cookie is never cached.
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// The method and full path against PENDING_DELETION_ALLOWED. A router nested under /api/v1 sees
/// its own path without the prefix, so the original URI is read when there is one.
fn allowed_while_pending(req: &Request) -> bool {
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| req.uri().path(), |original| original.0.path());
    let method = req.method().as_str();
    PENDING_DELETION_ALLOWED
        .iter()
        .any(|(m, p)| *m == method && *p == path)
}

fn sets_sid(response: &Response) -> bool {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .any(|v| v.as_bytes().starts_with(b"sid="))
}
