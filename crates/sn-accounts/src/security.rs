//! The user security routes of DESIGN 4.4.3 (recovery, password change, recovery codes,
//! sessions, security events) and the security methods of DESIGN 4.2.5 (step up, the identity
//! reset rule, identity replacement, roles and invites).
//!
//! The conventions of the crate hold here too: a place in the hashing gate is held only around a
//! hash, never across a query; no hash runs while a connection or a transaction is held; every
//! transaction ends with an explicit commit or rollback; codes are stored as SHA-256 only and
//! never logged; a known and an unknown username get the same answer after the same work.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sn_core::{ApiError, ErrorCode, Id, Json, Page, RateAction, RateKey, Role, Timestamp};
use sqlx::{Postgres, Transaction};

use crate::routes::{
    ClientAddr, PASSWORD_MAX_BYTES, PASSWORD_MIN_BYTES, id_error, invalid, rfc3339, role_name,
    signed_in, valid_username,
};
use crate::session::{insert_session, new_token, user_agent};
use crate::{Accounts, CurrentUser, IdentityRow, clear_session_cookie, codes};

/// AES-256-GCM of the 32 byte seed with its tag (DESIGN 4.4.2 IdentityUpload).
const ESCROW_BYTES: usize = 48;
/// The most invite codes one call creates.
const MAX_INVITES: u32 = 10_000;
/// `GET /me/security-events` pages: 20 by default, at most 50 (DESIGN 4.4.1).
const EVENTS_DEFAULT_LIMIT: u32 = 20;
const EVENTS_MAX_LIMIT: u32 = 50;

/// A user's security events after the event ($2, $3), newest first ($1 the user): older, or as
/// old with a smaller id. Every page runs this one statement, the first page bound to the
/// largest cursor, so a generic plan made for one page serves all of them.
const EVENTS_SQL: &str = concat!(
    "SELECT id, action, at FROM audit_log \
     WHERE object_type = 'user' AND object_id = $1 AND action IN (",
    security_event_list!(),
    ") AND (at, id) < ($2, $3) ORDER BY at DESC, id DESC LIMIT "
);

/// The cursor of the first page: after every event that can exist (the audit trigger refuses a
/// row more than 60 s ahead of the clock, and no id exceeds i64::MAX).
fn first_cursor() -> (Timestamp, i64) {
    let last = time::PrimitiveDateTime::new(time::Date::MAX, time::Time::MIDNIGHT).assume_utc();
    (last, i64::MAX)
}

/// The statement of `GET /me/security-events` for `fetch` rows and the cursor it binds as $2 and
/// $3: the one given, or for the first page the largest. The row count is an integer literal, so
/// a generic plan cannot misjudge it.
pub(crate) fn events_statement(
    fetch: u32,
    cursor: Option<(Timestamp, i64)>,
) -> (String, (Timestamp, i64)) {
    (
        format!("{EVENTS_SQL}{fetch}"),
        cursor.unwrap_or_else(first_cursor),
    )
}

// Request bodies. None derives Debug, so a password or a code cannot reach a log line by
// formatting.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoverBody {
    username: String,
    recovery_code: String,
    new_password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangePasswordBody {
    current_password: Option<String>,
    new_password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegenerateBody {
    password: Option<String>,
}

// Response shapes of DESIGN 4.4.2.

#[derive(Serialize)]
pub(crate) struct RecoveryCodes {
    recovery_codes: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct SessionView {
    id: Id,
    created_at: Option<String>,
    last_seen_at: Option<String>,
    user_agent: String,
    current: bool,
}

#[derive(Serialize)]
pub(crate) struct SecurityEvent {
    action: String,
    at: Option<String>,
}

/// One answer for every recovery that fails on its name or code, so none tells them apart.
fn wrong_recovery() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidCredentials,
        "wrong username or recovery code",
    )
}

fn wrong_password() -> ApiError {
    ApiError::new(ErrorCode::InvalidCredentials, "wrong password")
}

fn step_up_required() -> ApiError {
    ApiError::new(
        ErrorCode::StepUpRequired,
        "confirm with your password or a passkey first",
    )
}

pub(crate) fn session_ended() -> ApiError {
    ApiError::new(
        ErrorCode::Unauthenticated,
        "this session has ended, sign in again",
    )
}

/// What a step up rested on, checked again inside the transaction that writes.
pub(crate) enum Proof {
    /// The stored password hash the password was verified against; the write requires it
    /// unchanged, so a verification made before a concurrent change authorises nothing.
    Password(String),
    /// A passkey assertion on this session within the window.
    Passkey,
}

/// A step up that passed, for a crate whose write must check it again inside its own
/// transaction (the credential write rule of DESIGN 4.4.3). It holds no secret a caller can read.
pub struct StepUp(Proof);

fn suspended() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "this account is suspended")
}

fn no_session() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such session")
}

fn bad_cursor() -> ApiError {
    ApiError::new(
        ErrorCode::BadRequest,
        "the cursor is not one this server handed out",
    )
}

/// The rule of sign up for a new password: 12 to 128 bytes.
fn check_new_password(password: &str) -> Result<(), ApiError> {
    if (PASSWORD_MIN_BYTES..=PASSWORD_MAX_BYTES).contains(&password.len()) {
        Ok(())
    } else {
        Err(invalid("new_password must be 12 to 128 bytes"))
    }
}

/// Starts a transaction on its own pooled connection.
pub(crate) async fn begin(
    pool: &sqlx::PgPool,
    context: &str,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    pool.begin().await.map_err(|e| sn_db::map_err(context, e))
}

/// Commits when `out` is Ok and rolls back otherwise, so every path ends the transaction
/// explicitly. The first error is the one reported; a failed rollback closes the connection.
pub(crate) async fn finish<T>(
    tx: Transaction<'static, Postgres>,
    out: Result<T, ApiError>,
    context: &str,
) -> Result<T, ApiError> {
    match out {
        Ok(value) => {
            tx.commit().await.map_err(|e| sn_db::map_err(context, e))?;
            Ok(value)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// The same for the methods that answer sqlx errors.
pub(crate) async fn finish_sqlx<T>(
    tx: Transaction<'static, Postgres>,
    out: Result<T, sqlx::Error>,
) -> Result<T, sqlx::Error> {
    match out {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// An audit row about `user_id`, written in the caller's transaction.
pub(crate) async fn audit_user(
    conn: &mut sqlx::PgConnection,
    ids: &sn_core::IdGen,
    actor: Option<Id>,
    action: &'static str,
    user_id: Id,
    detail: serde_json::Value,
) -> Result<Id, sqlx::Error> {
    sn_db::audit::append(
        conn,
        ids,
        sn_db::audit::AuditEntry {
            actor_id: actor,
            action,
            object_type: "user",
            object_id: user_id,
            detail,
        },
    )
    .await
}

/// Writes or replaces the user's password hash.
async fn set_password(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
    phc: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO password_credentials (user_id, phc) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET phc = EXCLUDED.phc, updated_at = now()",
    )
    .bind(user_id.as_i64())
    .bind(phc)
    .execute(conn)
    .await?;
    Ok(())
}

/// Marks one of the user's unused recovery codes used; false when `hash` is none of them.
async fn consume_code(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
    hash: &[u8],
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE recovery_codes SET used_at = now() \
         WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
    )
    .bind(user_id.as_i64())
    .bind(hash)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// `count` fresh codes of `len` characters: as shown to the user, and canonical, which the
/// caller hashes for storage.
pub(crate) fn fresh_codes(
    count: usize,
    len: usize,
) -> Result<(Vec<String>, Vec<String>), getrandom::Error> {
    let mut shown = Vec::with_capacity(count);
    let mut canonical = Vec::with_capacity(count);
    for _ in 0..count {
        let code = codes::generate(len)?;
        shown.push(codes::display(&code));
        canonical.push(code);
    }
    Ok((shown, canonical))
}

/// Locks the user row, the first statement of every transaction that changes how the user signs
/// in, so such writes for one user run one after the other. Returns the user's state, None for
/// an unknown user.
pub(crate) async fn lock_user(
    conn: &mut sqlx::PgConnection,
    user_id: Id,
) -> Result<Option<i16>, sqlx::Error> {
    sqlx::query_scalar("SELECT state FROM users WHERE id = $1 FOR UPDATE")
        .bind(user_id.as_i64())
        .fetch_optional(conn)
        .await
}

/// `POST /auth/recover`: a recovery code and the username set a new password. Every other
/// session of the user ends and `auth.recovery_used` is audited, in the transaction that
/// consumes the code.
pub(crate) async fn recover(
    State(accounts): State<Accounts>,
    ClientAddr(ip): ClientAddr,
    headers: HeaderMap,
    Json(body): Json<RecoverBody>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    // A malformed body says nothing about any user, and spends no rate budget.
    let code = codes::normalize(&body.recovery_code, codes::RECOVERY_LEN)
        .ok_or_else(|| invalid("recovery_code must be the 12 characters of a recovery code"))?;
    check_new_password(&body.new_password)?;
    // Both keys or neither, before any statement or hash.
    inner.limiter.check_all(
        RateAction::Recover,
        &[RateKey::Ip(ip), RateKey::Name(body.username.clone())],
    )?;

    // The same two statements for a known and an unknown username: the user's id, then the code
    // under that id, or under the id 0, which no user has, so both get the same answer after the
    // same work. A name that cannot be a username skips them, as login does.
    let checked = if valid_username(&body.username) {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT id FROM users WHERE username_lower = lower($1)")
                .bind(&body.username)
                .fetch_optional(&inner.pool)
                .await
                .map_err(|e| sn_db::map_err("looking up a recovery", e))?;
        let probe = Id::from_i64(found.unwrap_or(0));
        let unused: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM recovery_codes \
             WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL)",
        )
        .bind(probe.as_i64())
        .bind(codes::recovery_hash(probe, &code))
        .fetch_one(&inner.pool)
        .await
        .map_err(|e| sn_db::map_err("looking up a recovery code", e))?;
        found.filter(|_| unused)
    } else {
        None
    };
    let Some(user_id) = checked.map(Id::from_i64) else {
        return Err(wrong_recovery());
    };
    let hash = codes::recovery_hash(user_id, &code);

    // The hash runs before the transaction, holding a gate place and no connection.
    let phc = inner.hasher.admit()?.hash(body.new_password).await?;
    let token = new_token()?;
    let session_id = inner.ids.next_id().map_err(id_error)?;
    let agent = user_agent(&headers);
    let mut tx = begin(&inner.pool, "starting a recovery").await?;
    let out = async {
        let failed = |e| sn_db::map_err("recovering an account", e);
        // The user row first, as every credential write takes it; then the code, which of two
        // recoveries with one code only the first finds unused.
        let state = lock_user(&mut tx, user_id).await.map_err(failed)?;
        if !consume_code(&mut tx, user_id, &hash)
            .await
            .map_err(failed)?
        {
            return Err(wrong_recovery());
        }
        // Only the holder of a valid code learns that the account is suspended, and the code
        // is kept (the rollback undoes its use).
        if !matches!(state, Some(0 | 2)) {
            return Err(suspended());
        }
        set_password(&mut tx, user_id, &phc).await.map_err(failed)?;
        sqlx::query("UPDATE sessions SET ended_at = now() WHERE user_id = $1 AND ended_at IS NULL")
            .bind(user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        insert_session(
            &mut tx,
            session_id,
            user_id,
            &token,
            inner.cfg.session_absolute_days,
            &agent,
        )
        .await
        .map_err(failed)?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user_id),
            "auth.recovery_used",
            user_id,
            serde_json::json!({}),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a recovery").await?;

    let me = accounts.load_me(user_id, None).await?;
    Ok(signed_in(me, &token, inner.cfg.session_absolute_days))
}

/// `POST /me/password`: step up, then the new password; every other session of the user ends.
pub(crate) async fn change_password(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(body): Json<ChangePasswordBody>,
) -> Result<StatusCode, ApiError> {
    let inner = &accounts.inner;
    check_new_password(&body.new_password)?;
    // A user without a password passes step up with a passkey assertion on this session, so a
    // stolen session cannot set a first password and gain a step up with it.
    let proof = accounts
        .step_up_proof(&user, body.current_password.as_deref())
        .await?;
    let phc = inner.hasher.admit()?.hash(body.new_password).await?;
    let mut tx = begin(&inner.pool, "starting a password change").await?;
    let out = async {
        accounts
            .lock_for_credential_write(&mut tx, &user, &proof)
            .await?;
        let failed = |e| sn_db::map_err("changing a password", e);
        set_password(&mut tx, user.user_id, &phc)
            .await
            .map_err(failed)?;
        sqlx::query(
            "UPDATE sessions SET ended_at = now() \
             WHERE user_id = $1 AND id <> $2 AND ended_at IS NULL",
        )
        .bind(user.user_id.as_i64())
        .bind(user.session_id.as_i64())
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.password_changed",
            user.user_id,
            serde_json::json!({}),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a password change").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /me/recovery-codes`: step up, then ten new codes that replace the old set at once.
/// They are shown in this answer only, which no cache may keep.
pub(crate) async fn regenerate_codes(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Json(body): Json<RegenerateBody>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    let proof = accounts
        .step_up_proof(&user, body.password.as_deref())
        .await?;
    let (shown, canonical) = fresh_codes(codes::RECOVERY_COUNT, codes::RECOVERY_LEN)
        .map_err(|e| ApiError::internal("drawing recovery codes", &e))?;
    let hashes: Vec<Vec<u8>> = canonical
        .iter()
        .map(|code| codes::recovery_hash(user.user_id, code))
        .collect();
    let mut tx = begin(&inner.pool, "starting a recovery code change").await?;
    let out = async {
        // The user row lock orders concurrent regenerations and recoveries, so the second
        // deletes the first's set and exactly one set remains.
        accounts
            .lock_for_credential_write(&mut tx, &user, &proof)
            .await?;
        let failed = |e| sn_db::map_err("replacing recovery codes", e);
        sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(
            "INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, unnest($2::bytea[])",
        )
        .bind(user.user_id.as_i64())
        .bind(&hashes)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.recovery_codes_regenerated",
            user.user_id,
            serde_json::json!({}),
        )
        .await
        .map_err(failed)?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a recovery code change").await?;
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(RecoveryCodes {
            recovery_codes: shown,
        }),
    )
        .into_response())
}

/// `GET /me/sessions`: the user's live sessions, newest first, without any token material.
pub(crate) async fn list_sessions(
    State(accounts): State<Accounts>,
    user: CurrentUser,
) -> Result<Json<Vec<SessionView>>, ApiError> {
    let inner = &accounts.inner;
    let rows: Vec<(i64, Timestamp, Timestamp, String)> = sqlx::query_as(
        "SELECT id, created_at, last_seen_at, user_agent FROM sessions \
         WHERE user_id = $1 AND ended_at IS NULL AND expires_at > now() \
           AND last_seen_at > now() - make_interval(days => $2) \
         ORDER BY id DESC",
    )
    .bind(user.user_id.as_i64())
    .bind(i32::try_from(inner.cfg.session_idle_days).unwrap_or(i32::MAX))
    .fetch_all(&inner.pool)
    .await
    .map_err(|e| sn_db::map_err("listing sessions", e))?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, created_at, last_seen_at, user_agent)| SessionView {
                id: Id::from_i64(id),
                created_at: rfc3339(created_at),
                last_seen_at: rfc3339(last_seen_at),
                user_agent,
                current: id == user.session_id.as_i64(),
            })
            .collect(),
    ))
}

/// `DELETE /me/sessions/{session_id}`: ends one of the user's live sessions, those `GET
/// /me/sessions` lists. Another user's session, an ended, expired or idle one, an unknown id and
/// text that is no id all answer the same 404.
pub(crate) async fn end_session(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    Path(session_id): Path<String>,
) -> Result<Response, ApiError> {
    let inner = &accounts.inner;
    let Ok(session_id) = session_id.parse::<Id>() else {
        return Err(no_session());
    };
    let mut tx = begin(&inner.pool, "starting to end a session").await?;
    let out = async {
        let ended = sqlx::query(
            "UPDATE sessions SET ended_at = now() \
             WHERE id = $1 AND user_id = $2 AND ended_at IS NULL AND expires_at > now() \
               AND last_seen_at > now() - make_interval(days => $3)",
        )
        .bind(session_id.as_i64())
        .bind(user.user_id.as_i64())
        .bind(i32::try_from(inner.cfg.session_idle_days).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(|e| sn_db::map_err("ending a session", e))?;
        if ended.rows_affected() != 1 {
            return Err(no_session());
        }
        audit_user(
            &mut tx,
            &inner.ids,
            Some(user.user_id),
            "auth.session_ended",
            user.user_id,
            serde_json::json!({ "session_id": session_id }),
        )
        .await
        .map_err(|e| sn_db::map_err("auditing a session end", e))?;
        Ok(())
    }
    .await;
    finish(tx, out, "committing a session end").await?;
    if session_id == user.session_id {
        Ok((
            StatusCode::NO_CONTENT,
            [
                (header::SET_COOKIE, clear_session_cookie()),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
        )
            .into_response())
    } else {
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

/// The page size and the event to continue after, read from `?cursor=..&limit=..`. The cursor is
/// `<microseconds since the Unix epoch>_<audit id>` of the last event of the previous page.
fn events_query(query: Option<&str>) -> Result<(u32, Option<(Timestamp, i64)>), ApiError> {
    let mut limit = None;
    let mut cursor = None;
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        if let Some(v) = pair.strip_prefix("limit=") {
            limit = Some(v.parse::<u32>().map_err(|_| {
                ApiError::new(ErrorCode::BadRequest, "limit must be a whole number")
            })?);
        } else if let Some(v) = pair.strip_prefix("cursor=") {
            let (micros, id) = v.split_once('_').ok_or_else(bad_cursor)?;
            let micros: i64 = micros.parse().map_err(|_| bad_cursor())?;
            let id: i64 = id.parse().map_err(|_| bad_cursor())?;
            let at = Timestamp::from_unix_timestamp_nanos(i128::from(micros) * 1000)
                .map_err(|_| bad_cursor())?;
            cursor = Some((at, id));
        }
    }
    Ok((
        sn_core::clamp_limit(limit, EVENTS_DEFAULT_LIMIT, EVENTS_MAX_LIMIT),
        cursor,
    ))
}

/// `GET /me/security-events`: the security events about the user, newest first.
pub(crate) async fn security_events(
    State(accounts): State<Accounts>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<SecurityEvent>>, ApiError> {
    let (limit, cursor) = events_query(query.as_deref())?;
    let (sql, (at, id)) = events_statement(limit + 1, cursor);
    let mut rows = sqlx::query_as::<_, (i64, String, Timestamp)>(sqlx::AssertSqlSafe(sql))
        .bind(user.user_id.as_i64())
        .bind(at)
        .bind(id)
        .fetch_all(&accounts.inner.pool)
        .await
        .map_err(|e| sn_db::map_err("listing security events", e))?;
    let more = rows.len() > usize::try_from(limit).unwrap_or(usize::MAX);
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next_cursor = more
        .then(|| rows.last())
        .flatten()
        .map(|(id, _, at)| format!("{}_{id}", at.unix_timestamp_nanos() / 1000));
    Ok(Json(Page {
        items: rows
            .into_iter()
            .map(|(_, action, at)| SecurityEvent {
                action,
                at: rfc3339(at),
            })
            .collect(),
        next_cursor,
    }))
}

impl Accounts {
    /// One try of a step up: first the calling session's own budget, then the account's. A
    /// session that has used its tries is refused without spending the account's, so one session
    /// cannot lock the person's other sessions out; the account's budget (five at once, then one
    /// in 6 minutes) still bounds every guess made through all sessions together.
    pub(crate) fn spend_step_up(&self, user: &CurrentUser) -> Result<(), ApiError> {
        let inner = &self.inner;
        inner
            .session_tries
            .check(RateAction::StepUp, &RateKey::User(user.session_id))?;
        inner
            .limiter
            .check(RateAction::StepUp, &RateKey::User(user.user_id))
    }

    /// Step up (CONTEXT): Ok when `password` is the user's password, or when this session
    /// completed a passkey assertion within `auth.step_up_window_minutes`
    /// (`sessions.stepped_up_at`). A fresh session alone never counts. A password check spends the
    /// user's `step_up` rate budget before its hash; a wrong one is 401 invalid_credentials, and
    /// no password without a recent passkey assertion is 403 step_up_required.
    pub async fn step_up(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
    ) -> Result<(), ApiError> {
        self.step_up_proof(user, password).await.map(|_| ())
    }

    /// `step_up`, returning what it rested on, so the transaction that writes can check that it
    /// still holds.
    pub(crate) async fn step_up_proof(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
    ) -> Result<Proof, ApiError> {
        let inner = &self.inner;
        let Some(password) = password else {
            let fresh: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND user_id = $2 \
                 AND stepped_up_at > now() - make_interval(mins => $3))",
            )
            .bind(user.session_id.as_i64())
            .bind(user.user_id.as_i64())
            .bind(i32::try_from(inner.cfg.step_up_window_minutes).unwrap_or(i32::MAX))
            .fetch_one(&inner.pool)
            .await
            .map_err(|e| sn_db::map_err("reading a step up", e))?;
            return if fresh {
                Ok(Proof::Passkey)
            } else {
                Err(step_up_required())
            };
        };
        self.spend_step_up(user)?;
        // The lookup returns its connection before the hash; a user without a password verifies
        // the dummy hash and fails like a wrong password.
        let phc: Option<String> =
            sqlx::query_scalar("SELECT phc FROM password_credentials WHERE user_id = $1")
                .bind(user.user_id.as_i64())
                .fetch_optional(&inner.pool)
                .await
                .map_err(|e| sn_db::map_err("reading a password hash", e))?;
        let verified = inner
            .hasher
            .admit()?
            .verify(password.to_owned(), phc.clone())
            .await?;
        match phc {
            Some(phc) if verified => Ok(Proof::Password(phc)),
            _ => Err(wrong_password()),
        }
    }

    /// The first statements of every transaction that changes how the user signs in, after its
    /// hashes: the user row lock, then the caller's session still live (not ended, not expired,
    /// not idle), then the step up still valid: the verified password hash unchanged, or the
    /// passkey assertion still within its window, read by `clock_timestamp()` after the lock, so
    /// time spent waiting for the lock does not extend it. Else 401 (session ended, or the password
    /// changed since it was verified) or 403, and the caller rolls back.
    pub(crate) async fn lock_for_credential_write(
        &self,
        conn: &mut sqlx::PgConnection,
        user: &CurrentUser,
        proof: &Proof,
    ) -> Result<(), ApiError> {
        let stepped_up = self.lock_live_session(conn, user).await?;
        match proof {
            Proof::Passkey if stepped_up => Ok(()),
            Proof::Passkey => Err(step_up_required()),
            Proof::Password(verified) => {
                let current: Option<String> =
                    sqlx::query_scalar("SELECT phc FROM password_credentials WHERE user_id = $1")
                        .bind(user.user_id.as_i64())
                        .fetch_optional(&mut *conn)
                        .await
                        .map_err(|e| sn_db::map_err("checking a session", e))?;
                if current.as_deref() == Some(verified.as_str()) {
                    Ok(())
                } else {
                    Err(wrong_password())
                }
            }
        }
    }

    /// The user row lock, then the caller's session still live (not ended, not expired, not
    /// idle), else 401 unauthenticated. Returns whether a passkey step up on the session is still
    /// within its window by `clock_timestamp()`, read after the lock. Other crates call it first in
    /// every transaction that writes a user's identity or devices (DESIGN 4.4.3 lock order).
    pub async fn lock_live_session(
        &self,
        conn: &mut sqlx::PgConnection,
        user: &CurrentUser,
    ) -> Result<bool, ApiError> {
        let cfg = &self.inner.cfg;
        let failed = |e| sn_db::map_err("checking a session", e);
        lock_user(conn, user.user_id).await.map_err(failed)?;
        let session: Option<(bool, bool)> = sqlx::query_as(
            "SELECT ended_at IS NULL AND expires_at > now() \
                    AND last_seen_at > now() - make_interval(days => $3), \
                    coalesce(stepped_up_at > clock_timestamp() - make_interval(mins => $4), false) \
             FROM sessions WHERE id = $1 AND user_id = $2",
        )
        .bind(user.session_id.as_i64())
        .bind(user.user_id.as_i64())
        .bind(i32::try_from(cfg.session_idle_days).unwrap_or(i32::MAX))
        .bind(i32::try_from(cfg.step_up_window_minutes).unwrap_or(i32::MAX))
        .fetch_optional(&mut *conn)
        .await
        .map_err(failed)?;
        let Some((true, stepped_up)) = session else {
            return Err(session_ended());
        };
        Ok(stepped_up)
    }

    /// The device the caller's session is bound to (`sessions.device_id`), read inside the
    /// caller's transaction after `lock_live_session` or `lock_for_step_up_write`. A session is
    /// bound when it registers a device (sn-devices) and never rebound to another.
    pub async fn bound_device(
        &self,
        conn: &mut sqlx::PgConnection,
        user: &CurrentUser,
    ) -> Result<Option<Id>, ApiError> {
        let device: Option<Option<i64>> =
            sqlx::query_scalar("SELECT device_id FROM sessions WHERE id = $1 AND user_id = $2")
                .bind(user.session_id.as_i64())
                .bind(user.user_id.as_i64())
                .fetch_optional(&mut *conn)
                .await
                .map_err(|e| sn_db::map_err("reading a session's device", e))?;
        Ok(device.flatten().map(Id::from_i64))
    }

    /// Binds the caller's session to `device_id`, or unbinds it with None, inside the caller's
    /// transaction (the users row held first).
    pub async fn bind_device(
        &self,
        conn: &mut sqlx::PgConnection,
        user: &CurrentUser,
        device_id: Option<Id>,
    ) -> Result<(), ApiError> {
        sqlx::query("UPDATE sessions SET device_id = $3 WHERE id = $1 AND user_id = $2")
            .bind(user.session_id.as_i64())
            .bind(user.user_id.as_i64())
            .bind(device_id.map(Id::as_i64))
            .execute(&mut *conn)
            .await
            .map_err(|e| sn_db::map_err("binding a session to a device", e))?;
        Ok(())
    }

    /// Ends every live session of the user bound to one of `devices` and clears its step up, in
    /// the caller's transaction, which holds the user's row and not yet the audit lock (the hook
    /// order of DECISIONS Revision 36). Returns the sessions ended; the caller closes their
    /// sockets after its commit (`Hub::close_session`).
    pub async fn end_device_sessions(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        devices: &[Id],
    ) -> Result<Vec<Id>, ApiError> {
        if devices.is_empty() {
            return Ok(Vec::new());
        }
        let raw: Vec<i64> = devices.iter().map(|d| d.as_i64()).collect();
        let ended: Vec<i64> = sqlx::query_scalar(
            "UPDATE sessions SET ended_at = now(), stepped_up_at = NULL \
             WHERE user_id = $1 AND device_id = ANY($2) AND ended_at IS NULL RETURNING id",
        )
        .bind(user_id.as_i64())
        .bind(&raw)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| sn_db::map_err("ending a device's sessions", e))?;
        Ok(ended.into_iter().map(Id::from_i64).collect())
    }

    /// The identity reset rule (ADR-49): step up, and either the session is older than
    /// `auth.identity_reset_session_hours` (counted from its creation, whatever its token
    /// rotations) or `recovery_code` is one of the user's unused recovery codes.
    ///
    /// The code is consumed and `auth.recovery_used` is audited (detail
    /// `{"for":"identity_reset"}`) in a transaction of this call, under the user lock with the
    /// session and the step up checked again, before the caller's reset runs. A code is
    /// therefore spent even if the caller's reset then fails: callers validate everything else
    /// (the identity upload, the request body) before calling. A missing code on a young session
    /// is 403 step_up_required; a code that is not one of them is 401. The call spends one unit
    /// of the user's `step_up` budget: the password check's, or, after a passkey step up, the
    /// code check's.
    pub async fn step_up_for_reset(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
        recovery_code: Option<&str>,
    ) -> Result<(), ApiError> {
        self.step_up_for_reset_checked(user, password, recovery_code)
            .await
            .map(|_| ())
    }

    /// `step_up`, returning the step up for `lock_for_step_up_write` in the caller's transaction.
    pub async fn step_up_checked(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
    ) -> Result<StepUp, ApiError> {
        self.step_up_proof(user, password).await.map(StepUp)
    }

    /// `step_up_for_reset`, returning the step up for `lock_for_step_up_write` in the caller's
    /// transaction. Everything `step_up_for_reset` says holds: a code is spent here.
    pub async fn step_up_for_reset_checked(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
        recovery_code: Option<&str>,
    ) -> Result<StepUp, ApiError> {
        let inner = &self.inner;
        let proof = self.step_up_proof(user, password).await?;
        let hours = i64::from(inner.cfg.identity_reset_session_hours);
        if user.session_created_at <= time::OffsetDateTime::now_utc() - time::Duration::hours(hours)
        {
            return Ok(StepUp(proof));
        }
        let Some(typed) = recovery_code else {
            return Err(ApiError::new(
                ErrorCode::StepUpRequired,
                "an older session or a recovery code is required for this",
            ));
        };
        if password.is_none() {
            self.spend_step_up(user)?;
        }
        let Some(code) = codes::normalize(typed, codes::RECOVERY_LEN) else {
            return Err(wrong_recovery());
        };
        let hash = codes::recovery_hash(user.user_id, &code);
        let mut tx = begin(&inner.pool, "starting to use a recovery code").await?;
        let out = async {
            self.lock_for_credential_write(&mut tx, user, &proof)
                .await?;
            let failed = |e| sn_db::map_err("using a recovery code", e);
            if !consume_code(&mut tx, user.user_id, &hash)
                .await
                .map_err(failed)?
            {
                return Err(wrong_recovery());
            }
            audit_user(
                &mut tx,
                &inner.ids,
                Some(user.user_id),
                "auth.recovery_used",
                user.user_id,
                serde_json::json!({ "for": "identity_reset" }),
            )
            .await
            .map_err(failed)?;
            Ok(())
        }
        .await;
        finish(tx, out, "committing a recovery code use").await?;
        Ok(StepUp(proof))
    }

    /// The first statements of a write that rests on a step up, for crates other than this one
    /// (the identity rotation and reset of sn-devices): the user row lock, the caller's session
    /// still live, and the step up still valid, as for this crate's own credential writes. Else
    /// 401 or 403, and the caller rolls back.
    pub async fn lock_for_step_up_write(
        &self,
        conn: &mut sqlx::PgConnection,
        user: &CurrentUser,
        step_up: &StepUp,
    ) -> Result<(), ApiError> {
        self.lock_for_credential_write(conn, user, &step_up.0).await
    }

    /// The identity key row written at sign up (identities table, migration 0001).
    pub async fn identity(&self, user_id: Id) -> Result<Option<IdentityRow>, sqlx::Error> {
        type Row = (
            Vec<u8>,
            Vec<u8>,
            Vec<u8>,
            i64,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            Option<Timestamp>,
            Timestamp,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT identity_key, escrow, escrow_salt, seq, rotation_signature, \
                    prev_identity_key, reset_at, created_at \
             FROM identities WHERE user_id = $1",
        )
        .bind(user_id.as_i64())
        .fetch_optional(&self.inner.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(IdentityRow {
            identity_key: fixed(&row.0)?,
            escrow: row.1,
            escrow_salt: fixed(&row.2)?,
            seq: row.3,
            rotation_signature: row.4.as_deref().map(fixed).transpose()?,
            prev_identity_key: row.5.as_deref().map(fixed).transpose()?,
            reset_at: row.6,
            created_at: row.7,
        }))
    }

    /// Replaces the identity key inside the caller's transaction; `rotation` carries the old
    /// key's signature and the new sequence number for a rotation, None for a reset.
    ///
    /// **It does not verify the rotation signature, the caller's session or device, or the reset
    /// rule.** The caller does all of that in the same transaction, in this order, so that every
    /// check holds when the write commits: lock the user row (`SELECT 1 FROM users WHERE id = $1
    /// FOR UPDATE`, the lock every credential write of this crate takes first), check that the
    /// caller's session is live, lock the identity row (`SELECT ... FROM identities WHERE user_id
    /// = $1 FOR UPDATE`), check that the caller's device is active (a revocation takes the same
    /// locks, so one that committed first is seen), verify the signature under the key it just
    /// read, then call this. For a reset, `step_up_for_reset` comes first.
    ///
    /// This method takes the same two locks again (users, then identities), which the caller
    /// already holds. A rotation must name the current seq + 1, else `InvalidArgument`; it keeps
    /// the old key as `prev_identity_key` with the signature and keeps `reset_at`. A reset takes
    /// seq + 1, clears the signature and the previous key and sets `reset_at`. Both clear
    /// `rotation_due` and audit `identity.rotated` or `identity.reset` with the new seq, so a
    /// rollback by the caller undoes the audit row too. A user without an identity is
    /// `RowNotFound`; an escrow other than 48 bytes is `InvalidArgument`.
    pub async fn replace_identity(
        &self,
        conn: &mut sqlx::PgConnection,
        user_id: Id,
        new_key: &[u8; 32],
        escrow: &[u8],
        escrow_salt: &[u8; 16],
        rotation: Option<(&[u8; 64], i64)>,
    ) -> Result<(), sqlx::Error> {
        if escrow.len() != ESCROW_BYTES {
            return Err(sqlx::Error::InvalidArgument(
                "the escrow must be 48 bytes".to_owned(),
            ));
        }
        if lock_user(&mut *conn, user_id).await?.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        let seq: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM identities WHERE user_id = $1 FOR UPDATE")
                .bind(user_id.as_i64())
                .fetch_optional(&mut *conn)
                .await?;
        let Some(seq) = seq else {
            return Err(sqlx::Error::RowNotFound);
        };
        let next = seq.checked_add(1).ok_or_else(|| {
            sqlx::Error::InvalidArgument("the identity seq is exhausted".to_owned())
        })?;
        let action = match rotation {
            Some((signature, new_seq)) => {
                if new_seq != next {
                    return Err(sqlx::Error::InvalidArgument(
                        "a rotation must name the current identity seq + 1".to_owned(),
                    ));
                }
                sqlx::query(
                    "UPDATE identities SET prev_identity_key = identity_key, identity_key = $2, \
                     escrow = $3, escrow_salt = $4, seq = $5, rotation_signature = $6, \
                     rotation_due = false WHERE user_id = $1",
                )
                .bind(user_id.as_i64())
                .bind(new_key.as_slice())
                .bind(escrow)
                .bind(escrow_salt.as_slice())
                .bind(next)
                .bind(signature.as_slice())
                .execute(&mut *conn)
                .await?;
                "identity.rotated"
            }
            None => {
                sqlx::query(
                    "UPDATE identities SET prev_identity_key = NULL, identity_key = $2, \
                     escrow = $3, escrow_salt = $4, seq = $5, rotation_signature = NULL, \
                     rotation_due = false, reset_at = now() WHERE user_id = $1",
                )
                .bind(user_id.as_i64())
                .bind(new_key.as_slice())
                .bind(escrow)
                .bind(escrow_salt.as_slice())
                .bind(next)
                .execute(&mut *conn)
                .await?;
                "identity.reset"
            }
        };
        audit_user(
            conn,
            &self.inner.ids,
            Some(user_id),
            action,
            user_id,
            serde_json::json!({ "seq": next }),
        )
        .await?;
        Ok(())
    }

    /// Sets a user's role and audits `role.granted` with no actor, in one transaction. Only the
    /// command line calls it: no route reaches it. An unknown user is `RowNotFound`.
    pub async fn grant_role(&self, user_id: Id, role: Role) -> Result<(), sqlx::Error> {
        let inner = &self.inner;
        let mut tx = inner.pool.begin().await?;
        let out = async {
            let updated = sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
                .bind(user_id.as_i64())
                .bind(role as i16)
                .execute(&mut *tx)
                .await?;
            if updated.rows_affected() != 1 {
                return Err(sqlx::Error::RowNotFound);
            }
            audit_user(
                &mut tx,
                &inner.ids,
                None,
                "role.granted",
                user_id,
                serde_json::json!({ "role": role_name(role as i16) }),
            )
            .await?;
            Ok(())
        }
        .await;
        finish_sqlx(tx, out).await
    }

    /// Creates `count` invite codes (1 to 10,000), stores only their hashes and audits
    /// `admin.invites_created` with the count and no code, in one transaction. Only the command
    /// line calls it: no route reaches it. Returns the codes as shown, four groups of four.
    pub async fn create_invites(&self, count: u32) -> Result<Vec<String>, sqlx::Error> {
        let inner = &self.inner;
        if count == 0 || count > MAX_INVITES {
            return Err(sqlx::Error::InvalidArgument(format!(
                "invites are created 1 to {MAX_INVITES} at a time"
            )));
        }
        let (shown, canonical) = fresh_codes(
            usize::try_from(count).unwrap_or(usize::MAX),
            codes::INVITE_LEN,
        )
        .map_err(|e| sqlx::Error::Protocol(format!("drawing invite codes: {e}")))?;
        // Invite codes belong to no user, so they keep the plain SHA-256 of DESIGN 4.4.3.
        let hashes: Vec<Vec<u8>> = canonical.iter().map(|code| codes::hash(code)).collect();
        let batch = inner
            .ids
            .next_id()
            .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let mut tx = inner.pool.begin().await?;
        let out = async {
            sqlx::query("INSERT INTO invite_codes (code_hash) SELECT unnest($1::bytea[])")
                .bind(&hashes)
                .execute(&mut *tx)
                .await?;
            sn_db::audit::append(
                &mut tx,
                &inner.ids,
                sn_db::audit::AuditEntry {
                    actor_id: None,
                    action: "admin.invites_created",
                    object_type: "invite_batch",
                    object_id: batch,
                    detail: serde_json::json!({ "count": count }),
                },
            )
            .await?;
            Ok(())
        }
        .await;
        finish_sqlx(tx, out).await?;
        Ok(shown)
    }

    /// The job handlers of this crate: `sessions.prune`.
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        let cfg = &self.inner.cfg;
        crate::prune::handlers(
            &self.inner.pool,
            cfg.session_idle_days,
            cfg.session_absolute_days,
        )
    }
}

/// A fixed length column read into an array; another length is a decode error.
fn fixed<const N: usize>(bytes: &[u8]) -> Result<[u8; N], sqlx::Error> {
    <[u8; N]>::try_from(bytes).map_err(|_| {
        sqlx::Error::Decode(format!("expected {N} bytes, found {}", bytes.len()).into())
    })
}
