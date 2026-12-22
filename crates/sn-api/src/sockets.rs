//! Closes the hub's sockets of the sessions a request ended, once its handler has committed
//! (DESIGN 4.2.11, 4.5.1). The routes that end sessions live in sn-accounts, which cannot name
//! the hub (sn-hub depends on it), so this layer watches their answers: a success means the
//! commit is done, and the sockets close at once with 4002 rather than at the hub's next
//! session check; a request for a deletion closes every socket of the user with 4005.

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::{OriginalUri, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use sn_accounts::{CurrentUser, SessionContext};
use sn_core::Id;
use sn_hub::{CloseCode, Hub};

use crate::AppState;

/// The largest answer body read back for the account it names: a `{"me":Me}` is far below it.
const ME_BODY_LIMIT: usize = 64 * 1024;

/// What a successful request ended.
enum Ends {
    /// The caller's own session (logout).
    Own,
    /// One session named in the path (`DELETE /me/sessions/{id}`).
    Session(Id),
    /// Every session of the caller but the one making the request (a password change, a
    /// passkey removal), read once the handler has committed.
    Others,
    /// Every session of the account the answer names (a recovery, a sign up resume): the new
    /// session the answer carries has no socket yet.
    Account,
    /// Every socket of the caller, whatever its session: an account that asked to be deleted
    /// (`DELETE /me`) closes with 4005, and its client goes to the restore page.
    Pending,
}

/// Which sessions `method path` ends when it succeeds; `path` is below `/api/v1`.
fn ends(method: &Method, path: &str) -> Option<Ends> {
    match (method.as_str(), path) {
        ("POST", "/auth/logout") => Some(Ends::Own),
        ("POST", "/me/password") => Some(Ends::Others),
        ("POST", "/auth/recover" | "/auth/signup/password") => Some(Ends::Account),
        ("DELETE", "/me") => Some(Ends::Pending),
        ("DELETE", _) => {
            if let Some(id) = path.strip_prefix("/me/sessions/") {
                return id.parse().ok().map(Ends::Session);
            }
            path.strip_prefix("/me/passkeys/")
                .filter(|rest| !rest.is_empty() && !rest.contains('/'))
                .map(|_| Ends::Others)
        }
        _ => None,
    }
}

/// The sessions of `user` other than the caller's that ended lately, read after a change that
/// ended them committed: a read before it would miss a session signed in meanwhile. A change
/// stamps its transaction's start, so the window holds any change a request can make; a socket
/// of a session that ended before it was closed by the hub's 30 s check already, and closing one
/// again is harmless.
const OTHERS_ENDED_SQL: &str = "SELECT id FROM sessions WHERE user_id = $1 AND id <> $2 \
     AND ended_at > now() - interval '10 minutes'";

/// The layer: runs the request, and after a success closes the sockets of what it ended. A
/// failure to read the sessions is logged and loses only the push; the hub's 30 s check still
/// closes them.
pub(crate) async fn close_ended(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map_or_else(|| req.uri().path().to_owned(), |u| u.path().to_owned());
    let path = path.strip_prefix("/api/v1").unwrap_or(&path).to_owned();
    let Some(ends) = ends(req.method(), &path) else {
        return next.run(req).await;
    };
    let caller: Option<CurrentUser> = req
        .extensions()
        .get::<SessionContext>()
        .and_then(|ctx| ctx.user.clone());
    let resp = next.run(req).await;
    if !resp.status().is_success() {
        return resp;
    }
    let hub = &state.hub;
    match ends {
        Ends::Own => {
            if let Some(user) = caller {
                hub.close_session(user.session_id);
            }
        }
        Ends::Session(id) => {
            hub.close_session(id);
        }
        Ends::Others => {
            if let Some(user) = caller {
                let ended = sqlx::query_scalar::<_, i64>(OTHERS_ENDED_SQL)
                    .bind(user.user_id.as_i64())
                    .bind(user.session_id.as_i64())
                    .fetch_all(&state.pool)
                    .await;
                match ended {
                    Ok(ids) => {
                        for id in ids {
                            hub.close_session(Id::from_i64(id));
                        }
                    }
                    Err(e) => tracing::error!(
                        error = %e,
                        "reading the sessions a change ended; their sockets wait for the check"
                    ),
                }
            }
        }
        Ends::Pending => {
            if let Some(user) = caller {
                hub.close_user_with(user.user_id, CloseCode::ACCOUNT_PENDING);
                // The counter streams go with the sockets (DESIGN 4.5.2): they would otherwise
                // run on to their lifetime of 10 minutes.
                state.social.end_streams_of(user.user_id);
            }
        }
        Ends::Account => return close_account(hub, resp).await,
    }
    resp
}

/// Reads the account a `{"me":Me}` answer names, closes all its sockets, and gives the answer
/// back unchanged.
async fn close_account(hub: &Hub, resp: Response) -> Response {
    let (resp, user) = read_back(resp).await;
    if let Some(user) = user {
        hub.close_user(user);
    }
    resp
}

/// The answer, unchanged, and the account it names when it is a `{"me":Me}` that can be read.
/// An answer of no known size or over the limit is given back unread: reading it would spend it.
async fn read_back(resp: Response) -> (Response, Option<Id>) {
    let fits = resp
        .body()
        .size_hint()
        .exact()
        .is_some_and(|n| n <= ME_BODY_LIMIT as u64);
    if !fits {
        tracing::warn!(
            "an account answer is too large to read back; its sockets wait for the check"
        );
        return (resp, None);
    }
    let (parts, body) = resp.into_parts();
    let bytes = match to_bytes(body, ME_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(e) => {
            // An in memory body of a known size does not fail; one that did is broken already.
            tracing::error!(error = %e, "an account answer failed as it was read back");
            return (Response::from_parts(parts, Body::empty()), None);
        }
    };
    let user = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.pointer("/me/user/id")?.as_str()?.parse::<Id>().ok());
    (Response::from_parts(parts, Body::from(bytes)), user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_read_back_is_given_back_whole() {
        let me = br#"{"me":{"user":{"id":"42"}}}"#.to_vec();
        let (resp, user) = read_back(Response::new(Body::from(me.clone()))).await;
        assert_eq!(user, Some(Id::from_i64(42)));
        assert_eq!(to_bytes(resp.into_body(), usize::MAX).await.unwrap(), me);
        // Too large to read back: no account, and the answer still whole.
        let big = vec![b' '; ME_BODY_LIMIT + 1];
        let (resp, user) = read_back(Response::new(Body::from(big.clone()))).await;
        assert_eq!(user, None);
        let back = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(back == big, "{} bytes of {}", back.len(), big.len());
    }

    #[test]
    fn only_the_routes_that_end_sessions_are_watched() {
        let post = Method::POST;
        let delete = Method::DELETE;
        assert!(matches!(ends(&post, "/auth/logout"), Some(Ends::Own)));
        assert!(matches!(ends(&post, "/me/password"), Some(Ends::Others)));
        assert!(matches!(ends(&post, "/auth/recover"), Some(Ends::Account)));
        assert!(matches!(
            ends(&post, "/auth/signup/password"),
            Some(Ends::Account)
        ));
        assert!(matches!(ends(&delete, "/me"), Some(Ends::Pending)));
        assert!(matches!(
            ends(&delete, "/me/sessions/42"),
            Some(Ends::Session(id)) if id == Id::from_i64(42)
        ));
        assert!(matches!(
            ends(&delete, "/me/passkeys/AAAA"),
            Some(Ends::Others)
        ));
        for (method, path) in [
            (&Method::GET, "/auth/logout"),
            (&post, "/auth/login/password"),
            (&delete, "/me/sessions/x"),
            (&delete, "/me/passkeys/"),
            (&delete, "/posts/1"),
            (&Method::GET, "/me/sessions"),
        ] {
            assert!(ends(method, path).is_none(), "{method} {path}");
        }
    }
}
