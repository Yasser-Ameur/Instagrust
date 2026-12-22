//! The routes of DESIGN 4.4.3 "Safety" built here: the public notice and its status, the user
//! report, and the user's statements of reasons; and the `/mod` routes of `mod_routes`.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::Router;
use axum::extract::{ConnectInfo, FromRef, FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, Json, Page, RateAction, RateKey, RateLimiter};
use sn_social::TargetType;

use crate::intake::{
    EXPLANATION_MAX, NewNotice, NewReport, PLAINTEXT_MAX, ReportTarget, check_email, check_name,
    check_text, check_url, check_written, invalid, not_found, parse_category,
};
use crate::{Safety, mod_routes};

/// Pages of statements hold 20 entries by default and at most 50 (DESIGN 4.4.1).
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Safety: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/notices", post(new_notice))
        .route("/notices/{notice_id}", get(notice_status))
        .route("/reports", post(new_report))
        .route("/me/statements", get(statements))
        .route("/me/statements/{statement_id}", get(statement))
        .route("/mod/queue", get(mod_routes::queue))
        .route(
            "/mod/reports/{report_id}/target",
            post(mod_routes::map_target),
        )
        .route("/mod/posts/{post_id}", get(mod_routes::post))
        .route("/mod/instants/{instant_id}", get(mod_routes::instant))
        .route("/mod/actions", post(mod_routes::action))
        .route("/mod/audit", get(mod_routes::audit))
}

/// The body of `POST /notices`. No other field is accepted; the nullable ones may be left out.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeBody {
    target_url: String,
    category: String,
    explanation: String,
    #[serde(default)]
    reporter_name: Option<String>,
    #[serde(default)]
    reporter_email: Option<String>,
    #[serde(default)]
    good_faith: Option<bool>,
}

/// The body of `POST /reports`. No other field is accepted; the nullable ones may be left out.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportBody {
    target_type: String,
    #[serde(default)]
    target_id: Option<Id>,
    category: String,
    explanation: String,
    #[serde(default)]
    conversation_id: Option<Id>,
    #[serde(default)]
    message_seq: Option<i64>,
    #[serde(default)]
    message_plaintext: Option<String>,
}

#[derive(Serialize)]
struct Created {
    id: Id,
}

/// The client address of DESIGN 4.4.1, the key of the `notice` rule. Without connection info
/// there is no address to limit, and the request fails rather than share one key.
struct ClientAddr(IpAddr);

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
        Ok(ClientAddr(sn_core::client_ip(&parts.headers, peer)))
    }
}

/// A response that must stay in no cache: it carries a status token, or what one unlocks.
fn no_store(status: StatusCode, body: Value) -> Response {
    let mut r = (status, Json(body)).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn check_rate(
    safety: &Safety,
    limiter: &RateLimiter,
    action: RateAction,
    key: &RateKey,
) -> Result<(), ApiError> {
    limiter.check(action, key).map_err(|e| {
        safety.count_limited(action == RateAction::Notice);
        e.with_extra(json!({"limit": "rate"}))
    })
}

fn validate_notice(body: NoticeBody) -> Result<NewNotice, ApiError> {
    let url = check_url(&body.target_url)?;
    let category = parse_category(&body.category)?;
    check_written(&body.explanation, EXPLANATION_MAX, true, "explanation")?;
    if let Some(name) = &body.reporter_name {
        check_name(name)?;
    }
    if let Some(email) = &body.reporter_email {
        check_email(email)?;
    }
    if body.good_faith != Some(true) {
        return Err(invalid(
            "good_faith must be true: the notice is submitted in good faith",
        ));
    }
    Ok(NewNotice {
        url_text: body.target_url,
        url,
        category,
        explanation: body.explanation,
        reporter_name: body.reporter_name,
        reporter_email: body.reporter_email,
    })
}

/// The key of the `notice` rule: an IPv4 address whole, an IPv6 address as its /48, the
/// allocation of one site, wider than the /64 the limiter keeps.
fn notice_key(ip: IpAddr) -> RateKey {
    RateKey::Ip(match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 80))),
        v4 => v4,
    })
}

/// `POST /notices`: anyone, signed in or not. The body is checked before the `notice` rate rule,
/// so a refused body spends nothing, and the rule before `notice_ceiling`, so one sender over
/// its budget spends nothing of everyone's; 201 with the receipt, which no cache may keep.
async fn new_notice(
    State(safety): State<Safety>,
    State(limiter): State<RateLimiter>,
    ClientAddr(ip): ClientAddr,
    Json(body): Json<NoticeBody>,
) -> Result<Response, ApiError> {
    let notice = validate_notice(body)?;
    check_rate(&safety, &limiter, RateAction::Notice, &notice_key(ip))?;
    safety.notice_ceiling()?;
    let receipt = safety.notice(notice).await?;
    Ok(no_store(StatusCode::CREATED, json!(receipt)))
}

/// `GET /notices/{notice_id}?token=<b64url>`: the notice's status for the holder of its token;
/// 404 alike for an unknown id, a wrong, missing or malformed token, and a report that is not a
/// notice.
async fn notice_status(
    State(safety): State<Safety>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let id: Id = id.parse().map_err(|_| not_found())?;
    let token = query_value(query.as_deref(), "token").ok_or_else(not_found)?;
    let status = safety
        .notice_status(id, &token)
        .await?
        .ok_or_else(not_found)?;
    Ok(no_store(StatusCode::OK, json!(status)))
}

fn validate_report(body: ReportBody) -> Result<NewReport, ApiError> {
    let category = parse_category(&body.category)?;
    check_written(&body.explanation, EXPLANATION_MAX, false, "explanation")?;
    let target = match body.target_type.as_str() {
        "post" | "comment" | "user" | "note" | "instant" => {
            let kind = match body.target_type.as_str() {
                "post" => TargetType::Post,
                "comment" => TargetType::Comment,
                "note" => TargetType::Note,
                "instant" => TargetType::Instant,
                _ => TargetType::User,
            };
            if body.conversation_id.is_some()
                || body.message_seq.is_some()
                || body.message_plaintext.is_some()
            {
                return Err(invalid(
                    "conversation_id, message_seq and message_plaintext are for message reports",
                ));
            }
            let id = body
                .target_id
                .ok_or_else(|| invalid("target_id is required"))?;
            ReportTarget::Content(kind, id)
        }
        "message" => {
            if body.target_id.is_some() {
                return Err(invalid("a message report names no target_id"));
            }
            let (Some(conversation_id), Some(seq), Some(plaintext)) = (
                body.conversation_id,
                body.message_seq,
                body.message_plaintext,
            ) else {
                return Err(invalid(
                    "a message report needs conversation_id, message_seq and message_plaintext",
                ));
            };
            if seq < 0 {
                return Err(invalid("message_seq cannot be negative"));
            }
            check_text(&plaintext, PLAINTEXT_MAX, true, "message_plaintext")?;
            ReportTarget::Message {
                conversation_id,
                seq,
                plaintext,
            }
        }
        _ => {
            return Err(invalid(
                "target_type must be post, comment, user, note, instant or message",
            ));
        }
    };
    Ok(NewReport {
        target,
        category,
        explanation: body.explanation,
    })
}

/// `POST /reports`: 201 `{"id"}`. The body is checked before the `report` rate rule, so a
/// refused body spends nothing; a target the reporter may not see answers 404.
async fn new_report(
    State(safety): State<Safety>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<ReportBody>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    let report = validate_report(body)?;
    check_rate(
        &safety,
        &limiter,
        RateAction::Report,
        &RateKey::User(user.user_id),
    )?;
    let id = safety.report(&user, report).await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

/// The value of `key` in a query string, decoded; the first when it repeats.
fn query_value(query: Option<&str>, key: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// `GET /me/statements?cursor&limit`: the statements the user received, newest first. The cursor
/// is the decimal id of the last statement shown; anything else is 400, as is a limit that is not
/// a whole number.
async fn statements(
    State(safety): State<Safety>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<Value>>, ApiError> {
    let bad = |m: &str| ApiError::new(ErrorCode::BadRequest, m);
    let limit = query_value(query.as_deref(), "limit")
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| bad("limit must be a whole number"))
        })
        .transpose()?;
    let cursor = query_value(query.as_deref(), "cursor")
        .map(|v| {
            v.parse::<Id>()
                .map_err(|_| bad("the cursor is not one this server handed out"))
        })
        .transpose()?;
    let limit = sn_core::clamp_limit(limit, DEFAULT_LIMIT, MAX_LIMIT);
    let (items, next) = safety.statements(user.user_id, cursor, limit).await?;
    Ok(Json(Page {
        items,
        next_cursor: next.map(|id| id.to_string()),
    }))
}

/// `GET /me/statements/{statement_id}`: 404 for a missing statement and for another user's.
async fn statement(
    State(safety): State<Safety>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id: Id = id.parse().map_err(|_| not_found())?;
    safety
        .statement(user.user_id, id)
        .await?
        .map(Json)
        .ok_or_else(not_found)
}
