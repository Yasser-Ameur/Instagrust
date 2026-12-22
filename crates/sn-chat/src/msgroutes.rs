//! The messaging routes (DESIGN 4.4.3, 4.10.4). Every conversation or device that
//! is not the caller's answers as one that does not exist: the same status and the same body.

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use serde::Deserialize;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, RateAction, RateKey, RateLimiter};

use crate::messaging::{self, SendFields, missing};
use crate::{Chat, adds, attachments};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Chat: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route(
            "/conversations/{conversation_id}/messages",
            post(send).get(fetch),
        )
        .route("/conversations/{conversation_id}/ack", post(ack))
        .route("/devices/{device_id}/welcomes", get(welcomes))
        .route(
            "/devices/{device_id}/welcomes/{welcome_id}",
            delete(delete_welcome),
        )
        .route("/devices/{device_id}/pending-adds", get(pending_adds))
        .route(
            "/conversations/{conversation_id}/pending-adds/{device_id}/claim",
            post(claim),
        )
        .route("/conversations/{conversation_id}/rejoin", post(rejoin))
        .route("/attachments", post(attachment))
}

/// A path id; anything that is not one names something that does not exist.
fn path_id(text: &str) -> Result<Id, ApiError> {
    text.parse::<Id>().map_err(|_| missing())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
    adds: Vec<Id>,
    removes: Vec<Id>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendBody {
    device_id: Id,
    client_msg_id: String,
    mls_message: String,
    #[serde(default)]
    declared: Option<Declared>,
    #[serde(default)]
    welcome: Option<String>,
}

#[derive(serde::Serialize)]
struct Sent {
    seq: i64,
    epoch: i64,
}

/// `chat_send`, spent after the body is valid and before any database work.
fn spend(chat: &Chat, limiter: &RateLimiter, user: &CurrentUser) -> Result<(), ApiError> {
    limiter
        .check(RateAction::ChatSend, &RateKey::User(user.user_id))
        .map_err(|e| {
            chat.inner.send_limited.inc();
            e.with_extra(serde_json::json!({ "limit": "rate" }))
        })
}

async fn send(
    State(chat): State<Chat>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(body): Json<SendBody>,
) -> Result<(StatusCode, Json<Sent>), ApiError> {
    let conversation = path_id(&conversation)?;
    let prepared = messaging::prepare(
        &chat,
        SendFields {
            device: body.device_id,
            client_msg_id: body.client_msg_id,
            mls_message: body.mls_message,
            declared: body.declared.map(|d| (d.adds, d.removes)),
            welcome: body.welcome,
        },
    )?;
    spend(&chat, &limiter, &user)?;
    let sent = messaging::send(&chat, user.user_id, conversation, prepared).await?;
    let status = if sent.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(Sent {
            seq: sent.seq,
            epoch: sent.epoch,
        }),
    ))
}

/// The most messages a fetch returns, and its default.
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

fn bad_query(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, message)
}

async fn fetch(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<serde_json::Value>, ApiError> {
    let conversation = path_id(&conversation)?;
    let (mut device, mut after, mut limit) = (None, 0_i64, DEFAULT_LIMIT);
    for (key, value) in url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "device_id" => device = Some(value.parse::<Id>().map_err(|_| missing())?),
            "after_seq" => {
                after = value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0)
                    .ok_or_else(|| bad_query("after_seq must be a whole number"))?;
            }
            "limit" => {
                limit = value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| bad_query("limit must be a whole number"))?
                    .min(MAX_LIMIT);
            }
            _ => {}
        }
    }
    let device = device.ok_or_else(|| bad_query("device_id is required"))?;
    let window = messaging::fetch(&chat, user.user_id, conversation, device, after, limit).await?;
    Ok(Json(serde_json::json!({
        "items": window.items,
        "last_seq": window.last_seq,
        "gap": window.gap.map(|(from, to)| serde_json::json!({ "from": from, "to": to })),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AckBody {
    device_id: Id,
    seq: i64,
}

async fn ack(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(body): Json<AckBody>,
) -> Result<StatusCode, ApiError> {
    let conversation = path_id(&conversation)?;
    messaging::ack(&chat, user.user_id, conversation, body.device_id, body.seq).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn welcomes(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(device): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    adds::welcomes(&chat, user.user_id, path_id(&device)?)
        .await
        .map(Json)
}

async fn delete_welcome(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path((device, welcome)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    adds::delete_welcome(&chat, user.user_id, path_id(&device)?, path_id(&welcome)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pending_adds(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(device): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    adds::listing(&chat, user.user_id, path_id(&device)?)
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {
    claimer_device_id: Id,
}

async fn claim(
    State(chat): State<Chat>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path((conversation, target)): Path<(String, String)>,
    Json(body): Json<ClaimBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let conversation = path_id(&conversation)?;
    let target = path_id(&target)?;
    // A claim takes a key package of someone else's device: the per user rule of that action.
    limiter
        .check(RateAction::KeyPackageClaim, &RateKey::User(user.user_id))
        .map_err(|e| e.with_extra(serde_json::json!({ "limit": "rate" })))?;
    adds::claim(
        &chat,
        user.user_id,
        conversation,
        body.claimer_device_id,
        target,
    )
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RejoinBody {
    device_id: Id,
}

async fn rejoin(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(body): Json<RejoinBody>,
) -> Result<StatusCode, ApiError> {
    adds::rejoin(&chat, user.user_id, path_id(&conversation)?, body.device_id).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentBody {
    blob: String,
}

async fn attachment(
    State(chat): State<Chat>,
    user: CurrentUser,
    Json(body): Json<AttachmentBody>,
) -> Result<StatusCode, ApiError> {
    attachments::register(&chat, user.user_id, &body.blob).await?;
    Ok(StatusCode::NO_CONTENT)
}
