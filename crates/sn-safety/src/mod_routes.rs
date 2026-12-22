//! The `/mod` routes of DESIGN 4.4.3 "Safety". Each answers 401 without a session and, to a
//! signed in user who is not a moderator, 403 with one body before it reads its path, its query
//! or its body and before any statement: nothing a non moderator sends can tell an existing id
//! from a missing one. The role comes from the session's user row, read by the session layer on
//! every request (THREAT-MODEL T9); only `snd` on the command line grants it.

use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::Value;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, Page, Role};
use sn_social::TargetType;

use crate::Safety;
use crate::intake::{EXPLANATION_MAX, check_written, invalid, not_found};
use crate::moderation::{ActionDone, ActionTarget, Decision, Ground, NewAction, check_combination};

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;
/// The longest `reference` (moderation_actions.reference).
const REFERENCE_MAX: usize = 500;
/// Reports one action decides at most.
const MAX_REPORTS: usize = 100;

/// A signed in moderator or admin; 401 without a session, 403 for anyone else, with the same
/// body whatever the route and its arguments.
pub(crate) struct Moderator(pub(crate) CurrentUser);

impl<S: Send + Sync> FromRequestParts<S> for Moderator {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let user = CurrentUser::from_request_parts(parts, state).await?;
        if matches!(user.role, Role::Moderator | Role::Admin) {
            Ok(Moderator(user))
        } else {
            Err(ApiError::new(ErrorCode::Forbidden, "forbidden"))
        }
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, message)
}

/// The value of `key` in a query string, decoded; the first when it repeats.
fn query_value(query: Option<&str>, key: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn limit_of(query: Option<&str>) -> Result<u32, ApiError> {
    let limit = query_value(query, "limit")
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| bad("limit must be a whole number"))
        })
        .transpose()?;
    Ok(sn_core::clamp_limit(limit, DEFAULT_LIMIT, MAX_LIMIT))
}

fn cursor_error() -> ApiError {
    bad("the cursor is not one this server handed out")
}

/// A JSON body read after the role check, so a non moderator's malformed body is still 403.
/// The error names the kind of fault and its place, never the value sent, which serde's own
/// message would quote.
fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|e| {
        let kind = match e.classify() {
            serde_json::error::Category::Io => "unreadable",
            serde_json::error::Category::Syntax => "not JSON",
            serde_json::error::Category::Data => "not of the expected shape",
            serde_json::error::Category::Eof => "cut short",
        };
        bad(&format!(
            "the body is {kind} (line {}, column {})",
            e.line(),
            e.column()
        ))
    })
}

/// `GET /mod/queue?cursor&limit`: open reports, urgent first, then oldest first. The cursor is
/// `<rank>.<id>` of the last item shown.
pub(crate) async fn queue(
    Moderator(user): Moderator,
    State(safety): State<Safety>,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<Value>>, ApiError> {
    let limit = limit_of(query.as_deref())?;
    let after = query_value(query.as_deref(), "cursor")
        .map(|c| {
            let (rank, id) = c.split_once('.').ok_or_else(cursor_error)?;
            let rank: i16 = rank
                .parse()
                .ok()
                .filter(|r| (0..=1).contains(r))
                .ok_or_else(cursor_error)?;
            Ok::<_, ApiError>((rank, id.parse::<Id>().map_err(|_| cursor_error())?))
        })
        .transpose()?;
    let (items, next_cursor) = safety.queue(&user, after, limit).await?;
    Ok(Json(Page { items, next_cursor }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetBody {
    target_type: String,
    target_id: Id,
}

/// `POST /mod/reports/{report_id}/target`: 204.
pub(crate) async fn map_target(
    Moderator(user): Moderator,
    State(safety): State<Safety>,
    Path(report): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let report: Id = report.parse().map_err(|_| not_found())?;
    let body: TargetBody = parse(&body)?;
    let target = match body.target_type.as_str() {
        "post" => TargetType::Post,
        "comment" => TargetType::Comment,
        "user" => TargetType::User,
        _ => return Err(invalid("target_type must be post, comment or user")),
    };
    safety
        .map_target(&user, report, target, body.target_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /mod/posts/{post_id}`: the post in any state but deleted.
pub(crate) async fn post(
    Moderator(user): Moderator,
    State(safety): State<Safety>,
    Path(post): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let post: Id = post.parse().map_err(|_| not_found())?;
    safety
        .mod_post(&user, post)
        .await?
        .map(Json)
        .ok_or_else(not_found)
}

/// `GET /mod/instants/{instant_id}`: the instant in any state, whoever its author is, with its
/// photo as base 64 in a `no-store` answer: the photo has no address.
pub(crate) async fn instant(
    Moderator(user): Moderator,
    State(safety): State<Safety>,
    Path(instant): Path<String>,
) -> Result<Response, ApiError> {
    let instant: Id = instant.parse().map_err(|_| not_found())?;
    let view = safety
        .mod_instant(&user, instant)
        .await?
        .ok_or_else(not_found)?;
    let mut response = Json(view).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionBody {
    target_type: String,
    target_id: Id,
    action: String,
    ground: String,
    reference: String,
    facts: String,
    #[serde(default)]
    report_ids: Vec<Id>,
    #[serde(default)]
    block_reupload: bool,
    #[serde(default)]
    preserve: bool,
}

fn validate_action(b: ActionBody) -> Result<NewAction, ApiError> {
    let target = ActionTarget::from_name(&b.target_type).ok_or_else(|| {
        invalid("target_type must be post, comment, user, note, instant, message or unknown")
    })?;
    let decision = Decision::from_name(&b.action).ok_or_else(|| {
        invalid("action must be remove, restrict, suspend_user, dismiss or close_gone")
    })?;
    let ground = Ground::from_name(&b.ground)
        .ok_or_else(|| invalid("ground must be illegal_content or terms"))?;
    check_written(&b.reference, REFERENCE_MAX, true, "reference")?;
    check_written(&b.facts, EXPLANATION_MAX, true, "facts")?;
    let mut report_ids = b.report_ids;
    report_ids.sort_unstable();
    report_ids.dedup();
    if report_ids.len() > MAX_REPORTS {
        return Err(invalid("report_ids holds at most 100 reports"));
    }
    let a = NewAction {
        target,
        target_id: b.target_id,
        decision,
        ground,
        reference: b.reference,
        facts: b.facts,
        report_ids,
        block_reupload: b.block_reupload,
        preserve: b.preserve,
    };
    check_combination(&a)?;
    Ok(a)
}

/// `POST /mod/actions`: 201 `{"action_id","statement_id"}`.
pub(crate) async fn action(
    Moderator(user): Moderator,
    State(safety): State<Safety>,
    body: Bytes,
) -> Result<(StatusCode, Json<ActionDone>), ApiError> {
    let a = validate_action(parse(&body)?)?;
    let done = safety.act(&user, a).await?;
    Ok((StatusCode::CREATED, Json(done)))
}

/// `GET /mod/audit?cursor&limit`: the audit log, newest first; the cursor is the decimal id of
/// the last row shown.
pub(crate) async fn audit(
    Moderator(_user): Moderator,
    State(safety): State<Safety>,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<Value>>, ApiError> {
    let limit = limit_of(query.as_deref())?;
    let before = query_value(query.as_deref(), "cursor")
        .map(|v| v.parse::<Id>().map_err(|_| cursor_error()))
        .transpose()?;
    let (items, next) = safety.audit_page(before, limit).await?;
    Ok(Json(Page {
        items,
        next_cursor: next.map(|id| id.to_string()),
    }))
}
