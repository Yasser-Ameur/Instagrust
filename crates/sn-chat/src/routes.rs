//! The conversation routes of DESIGN 4.4.3 that this crate serves.

use std::collections::HashSet;

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, Page, RateAction, RateKey, RateLimiter};

use crate::conversations::{self, NewConversation};
use crate::view::{ConversationView, views};
use crate::{Chat, db, not_found};

/// Conversations a page of the list holds: the default and the most.
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Chat: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .merge(crate::msgroutes::router())
        .route("/conversations", post(create).get(list))
        .route("/conversations/{conversation_id}", get(show))
        .route("/conversations/{conversation_id}/reopen", post(reopen))
        .route(
            "/conversations/{conversation_id}/members",
            post(add_members),
        )
        .route(
            "/conversations/{conversation_id}/members/{user_id}/remove",
            post(remove_member),
        )
        .route("/conversations/{conversation_id}/accept", post(accept))
        .route("/conversations/{conversation_id}/decline", post(decline))
        .route("/conversations/{conversation_id}/leave", post(leave))
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

/// A path id; anything that is not one names a conversation or user that does not exist.
fn path_id(text: &str) -> Result<Id, ApiError> {
    text.parse::<Id>().map_err(|_| not_found())
}

/// The group id of MLS, 16 to 64 bytes, as standard base64 with padding.
fn group_id(text: &str) -> Result<Vec<u8>, ApiError> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| invalid("group_id must be base64"))?;
    if (16..=64).contains(&bytes.len()) {
        Ok(bytes)
    } else {
        Err(invalid("group_id must be 16 to 64 bytes"))
    }
}

/// `conversation_create`, spent after the body is valid and before any database work.
fn check_rate(chat: &Chat, limiter: &RateLimiter, user: &CurrentUser) -> Result<(), ApiError> {
    limiter
        .check(RateAction::ConversationCreate, &RateKey::User(user.user_id))
        .map_err(|e| {
            chat.inner.limited.inc();
            e.with_extra(serde_json::json!({ "limit": "rate" }))
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    device_id: Id,
    member_user_ids: Vec<Id>,
    group_id: String,
    is_direct: bool,
}

async fn create(
    State(chat): State<Chat>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<ConversationView>), ApiError> {
    let group_id = group_id(&body.group_id)?;
    let others = body.member_user_ids.len();
    // The creator is one of the 64 at most.
    if others == 0 || others >= chat.inner.max_group_members {
        return Err(invalid("a conversation names 1 to 63 other members"));
    }
    if body.is_direct && others != 1 {
        return Err(invalid(
            "a direct conversation names exactly one other user",
        ));
    }
    let distinct: HashSet<Id> = body.member_user_ids.iter().copied().collect();
    if distinct.len() != others || distinct.contains(&user.user_id) {
        return Err(invalid("member_user_ids must be other users, each once"));
    }
    check_rate(&chat, &limiter, &user)?;
    let made = conversations::create(
        &chat,
        user.user_id,
        NewConversation {
            device_id: body.device_id,
            members: body.member_user_ids,
            group_id,
            is_direct: body.is_direct,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(made)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReopenBody {
    device_id: Id,
    group_id: String,
}

async fn reopen(
    State(chat): State<Chat>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(body): Json<ReopenBody>,
) -> Result<Json<ConversationView>, ApiError> {
    let conversation = path_id(&conversation)?;
    let group_id = group_id(&body.group_id)?;
    check_rate(&chat, &limiter, &user)?;
    conversations::reopen(&chat, user.user_id, conversation, body.device_id, group_id)
        .await
        .map(Json)
}

/// The page size and the id to continue after, from `?cursor=..&limit=..`. A cursor is the
/// decimal id of the last conversation of the previous page; anything else is 400, as is a
/// limit that is not a whole number.
fn page_query(query: Option<&str>) -> Result<(u32, Option<i64>), ApiError> {
    let mut limit = None;
    let mut cursor = None;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "limit" => {
                limit = Some(value.parse::<u32>().map_err(|_| {
                    ApiError::new(ErrorCode::BadRequest, "limit must be a whole number")
                })?);
            }
            "cursor" => {
                let id: Id = value.parse().map_err(|_| {
                    ApiError::new(
                        ErrorCode::BadRequest,
                        "the cursor is not one this server handed out",
                    )
                })?;
                cursor = Some(id.as_i64());
            }
            _ => {}
        }
    }
    Ok((
        sn_core::clamp_limit(limit, DEFAULT_LIMIT, MAX_LIMIT),
        cursor,
    ))
}

/// The conversations the caller is a requested or accepted member of, newest first.
async fn list(
    State(chat): State<Chat>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<ConversationView>>, ApiError> {
    let (limit, cursor) = page_query(query.as_deref())?;
    let mut ids: Vec<i64> = sqlx::query_scalar(
        "SELECT c.id FROM conversation_members m JOIN conversations c ON c.id = m.conversation_id \
         WHERE m.user_id = $1 AND m.state IN (0, 1) AND ($2::bigint IS NULL OR c.id < $2) \
         ORDER BY c.id DESC LIMIT $3",
    )
    .bind(user.user_id.as_i64())
    .bind(cursor)
    .bind(i64::from(limit) + 1)
    .fetch_all(&chat.inner.pool)
    .await
    .map_err(db("listing conversations"))?;
    let more = ids.len() > usize::try_from(limit).unwrap_or(usize::MAX);
    ids.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next_cursor = more.then(|| ids.last().map(ToString::to_string)).flatten();
    let items = views(&chat, user.user_id, &ids).await?;
    Ok(Json(Page { items, next_cursor }))
}

async fn show(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
) -> Result<Json<ConversationView>, ApiError> {
    let conversation = path_id(&conversation)?;
    let found = crate::view::view(&chat, user.user_id, conversation)
        .await?
        .filter(|v| v.my_state == "accepted" || v.my_state == "requested")
        .ok_or_else(not_found)?;
    Ok(Json(found))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MembersBody {
    device_id: Id,
    user_ids: Vec<Id>,
}

async fn add_members(
    State(chat): State<Chat>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(body): Json<MembersBody>,
) -> Result<StatusCode, ApiError> {
    let conversation = path_id(&conversation)?;
    let count = body.user_ids.len();
    if count == 0 || count >= chat.inner.max_group_members {
        return Err(invalid("user_ids names 1 to 63 users"));
    }
    let distinct: HashSet<Id> = body.user_ids.iter().copied().collect();
    if distinct.len() != count || distinct.contains(&user.user_id) {
        return Err(invalid("user_ids must be other users, each once"));
    }
    // No rule of its own exists in sn-core: adding members spends `conversation_create`.
    check_rate(&chat, &limiter, &user)?;
    conversations::add_members(
        &chat,
        user.user_id,
        conversation,
        body.device_id,
        body.user_ids,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_member(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path((conversation, target)): Path<(String, String)>,
    Json(_): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    let conversation = path_id(&conversation)?;
    let target = path_id(&target)?;
    conversations::remove_member(&chat, user.user_id, conversation, target).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(_): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    conversations::accept(&chat, user.user_id, path_id(&conversation)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decline(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(_): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    conversations::leave_or_decline(&chat, user.user_id, path_id(&conversation)?, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave(
    State(chat): State<Chat>,
    user: CurrentUser,
    Path(conversation): Path<String>,
    Json(_): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    conversations::leave_or_decline(&chat, user.user_id, path_id(&conversation)?, false).await?;
    Ok(StatusCode::NO_CONTENT)
}
