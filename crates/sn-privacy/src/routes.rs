//! The four routes of DESIGN 4.4.3 "Privacy". Statuses: `POST /me/export` 202 or 409;
//! `GET /me/export/{export_id}` 200 or 404 (the same for an id that is unknown and for
//! another user's); `DELETE /me` 202, 401, 403 `step_up_required` or 422; `POST /me/restore`
//! 200 or 404.

use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde_json::json;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, RateLimiter};

use crate::{Privacy, not_found, rfc3339};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Privacy: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/me/export", post(request_export))
        .route("/me/export/{export_id}", get(export_status))
        .route("/me", delete(delete_me))
        .route("/me/restore", post(restore))
}

/// The body of `POST /me/export` and `POST /me/restore`: the empty object, nothing else.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteBody {
    confirm_username: String,
    #[serde(default)]
    password: Option<String>,
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn request_export(
    State(privacy): State<Privacy>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(_): Json<Empty>,
) -> Result<Response, ApiError> {
    let id = privacy.request_export(&user, &limiter).await?;
    Ok(no_store(
        (
            StatusCode::ACCEPTED,
            Json(json!({ "export_id": id, "state": "queued" })),
        )
            .into_response(),
    ))
}

/// The id of the path as the server wrote it, or the same 404 as for an unknown one.
async fn export_status(
    State(privacy): State<Privacy>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id: Id = id.parse().map_err(|_| not_found())?;
    let status = privacy
        .export_status(&user, id)
        .await?
        .ok_or_else(not_found)?;
    // The answer holds a capability link, so no cache keeps it.
    Ok(no_store(Json(status).into_response()))
}

/// The username is checked first, as a name confirmation costs nothing and a wrong one must not
/// spend a try of the password; the step up is checked again in the transaction that writes.
async fn delete_me(
    State(privacy): State<Privacy>,
    user: CurrentUser,
    Json(body): Json<DeleteBody>,
) -> Result<Response, ApiError> {
    let name = privacy.username(user.user_id).await?;
    if body.confirm_username.is_empty() || !body.confirm_username.eq_ignore_ascii_case(&name) {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "confirm_username must be the username of this account",
        ));
    }
    let due = privacy
        .schedule_deletion(&user, body.password.as_deref())
        .await?;
    let mut r = no_store(
        (
            StatusCode::ACCEPTED,
            Json(json!({ "purge_at": rfc3339(due) })),
        )
            .into_response(),
    );
    r.headers_mut()
        .append(header::SET_COOKIE, sn_accounts::clear_session_cookie());
    Ok(r)
}

async fn restore(
    State(privacy): State<Privacy>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(_): Json<Empty>,
) -> Result<Response, ApiError> {
    let me = privacy.restore(&user, &limiter).await?;
    Ok(no_store(Json(me).into_response()))
}
