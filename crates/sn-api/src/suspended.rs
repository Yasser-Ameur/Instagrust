//! The statement a suspended user can read at sign in (DECISIONS Revision 48).
//!
//! A suspended user has no session, so cannot reach `GET /me/statements`. The sign in routes of
//! sn-accounts refuse them with 403 `forbidden` only once the secret verified (DECISIONS
//! Revision 44), so that refusal reveals the suspension to nobody who does not hold the secret.
//! This layer wraps those routes, and when the answer is that refusal it adds the user's
//! `Safety::suspension_statement` as `error.extra.statement`: the decision, its duration and the
//! redress (DSA Article 17). It reads the request body only to find who signed in, and the answer
//! only to find the refusal; sn-accounts does not change.

use axum::body::Body;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sn_core::Id;

use crate::AppState;

/// The sign in routes whose refusal of a suspended account carries the statement, as their
/// patterns read under `/api/v1`: the password sign in, the passkey sign in and the recovery,
/// which also starts a session.
const SIGN_INS: &[&str] = &[
    "/auth/login/password",
    "/auth/login/passkey/finish",
    "/auth/recover",
];

/// The message sn-accounts refuses a suspended account with, after the secret verified. A test
/// signs a suspended user in on each route, so a change of the text fails there and not silently.
const SUSPENDED_MESSAGE: &str = "this account is suspended";

/// The most bytes of an answer this layer reads: a refusal is a few hundred.
const ANSWER_MAX: usize = 16 * 1024;

pub(crate) async fn carry_statement(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let sign_in = req.method() == Method::POST
        && req.extensions().get::<MatchedPath>().is_some_and(|p| {
            let path = p.as_str();
            SIGN_INS.contains(&path.strip_prefix("/api/v1").unwrap_or(path))
        });
    if !sign_in {
        return next.run(req).await;
    }
    // The body was read whole, under its limit, by the layer outside this one.
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, state.cfg.http.max_json_body_bytes).await else {
        return next.run(Request::from_parts(parts, Body::empty())).await;
    };
    let resp = next
        .run(Request::from_parts(parts, Body::from(bytes.clone())))
        .await;
    if resp.status() != StatusCode::FORBIDDEN {
        return resp;
    }
    let (head, body) = resp.into_parts();
    let Ok(answer) = axum::body::to_bytes(body, ANSWER_MAX).await else {
        return Response::from_parts(head, Body::empty());
    };
    match with_statement(&state, &bytes, &answer).await {
        Some(changed) => {
            let mut head = head;
            head.headers.remove(header::CONTENT_LENGTH);
            Response::from_parts(head, Body::from(changed))
        }
        None => Response::from_parts(head, Body::from(answer)),
    }
}

/// `answer` with the statement of the user that `request` signed in as, when `answer` is the
/// refusal of a suspended account and that user has one.
async fn with_statement(state: &AppState, request: &[u8], answer: &[u8]) -> Option<Vec<u8>> {
    let mut refusal: Value = serde_json::from_slice(answer).ok()?;
    let error = refusal.get_mut("error")?;
    if error.get("code")?.as_str()? != "forbidden"
        || error.get("message")?.as_str()? != SUSPENDED_MESSAGE
    {
        return None;
    }
    let user = signed_in_as(state, request).await?;
    let statement = match state.safety.suspension_statement(user).await {
        Ok(Some(statement)) => statement,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(error = %e, "reading the statement of a suspended sign in");
            return None;
        }
    };
    error["extra"] = json!({ "statement": statement });
    serde_json::to_vec(&refusal).ok()
}

/// Who the request signed in as: the user named by `username` on the password routes, and the
/// owner of the passkey the assertion names on the passkey route. Only a request whose secret
/// verified got a suspended refusal, so naming the user here shows the caller nothing new.
async fn signed_in_as(state: &AppState, request: &[u8]) -> Option<Id> {
    let body: Value = serde_json::from_slice(request).ok()?;
    if let Some(username) = body.get("username").and_then(Value::as_str) {
        return state.accounts.id_by_username(username).await.ok().flatten();
    }
    let credential = body.get("credential")?;
    let id = credential
        .get("rawId")
        .or_else(|| credential.get("id"))?
        .as_str()?;
    owner_of_passkey(&state.pool, &URL_SAFE_NO_PAD.decode(id).ok()?).await
}

/// The user a passkey belongs to.
pub(crate) async fn owner_of_passkey(pool: &sqlx::PgPool, credential_id: &[u8]) -> Option<Id> {
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM passkeys WHERE credential_id = $1")
            .bind(credential_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    owner.map(Id::from_i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The patterns this layer matches are routes of sn-accounts, so a rename there fails here
    /// and not silently, with a sign in left unwrapped.
    #[test]
    fn the_sign_in_routes_are_the_ones_sn_accounts_mounts() {
        let source = include_str!("../../sn-accounts/src/routes.rs");
        for pattern in SIGN_INS {
            assert!(
                source.contains(&format!("\"{pattern}\"")),
                "{pattern} is not a route of sn-accounts"
            );
        }
    }
}
