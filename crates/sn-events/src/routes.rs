//! `POST /events/views` (DESIGN 4.4.3): the client's view reports for posts a feed page showed.

use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde::Deserialize;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, Id, Json};

use crate::{EventLog, MAX_VIEWS, ViewReport, invalid};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    EventLog: FromRef<S>,
{
    Router::new().route("/events/views", post(views))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewsBody {
    items: Vec<ViewItem>,
}

/// One report. `watch_ms` and `video_duration_ms` are null for a photo, and a missing one
/// counts as null.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewItem {
    request_id: String,
    post_id: Id,
    position: i16,
    dwell_ms: i32,
    watch_ms: Option<i32>,
    video_duration_ms: Option<i32>,
    completed: bool,
}

/// 32 hex digits, either case, as the feed page's `request_id` gives them.
fn parse_request_id(s: &str) -> Option<[u8; 16]> {
    fn nibble(b: u8) -> Option<u8> {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    }
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (byte, [hi, lo]) in out.iter_mut().zip(s.as_bytes().as_chunks::<2>().0) {
        *byte = (nibble(*hi)? << 4) | nibble(*lo)?;
    }
    Some(out)
}

/// The order of checks: the session layer (401) and the body limit (413) run before this
/// handler, and the JSON body is read and parsed (400 when malformed) before the session's rate
/// (`EventLog::check_view_rate`, 429). Then at most 100 reports and well formed request ids
/// (422), then `EventLog::record_views`. 204 when the batch is served; 422 when any report names
/// a request id this session was not issued, a post that request did not show (one past its
/// cap of remembered posts is ignored instead), or a negative number, and then nothing is
/// stored.
async fn views(
    State(events): State<EventLog>,
    user: CurrentUser,
    Json(body): Json<ViewsBody>,
) -> Result<StatusCode, ApiError> {
    events.check_view_rate(user.session_id)?;
    if body.items.len() > MAX_VIEWS {
        return Err(invalid("at most 100 view reports per request"));
    }
    let reports = body
        .items
        .into_iter()
        .map(|it| {
            let request_id =
                parse_request_id(&it.request_id).ok_or_else(|| invalid("unknown request id"))?;
            Ok(ViewReport {
                request_id,
                post_id: it.post_id,
                position: it.position,
                dwell_ms: it.dwell_ms,
                watch_ms: it.watch_ms,
                video_duration_ms: it.video_duration_ms,
                completed: it.completed,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    events.record_views(&user, reports)?;
    Ok(StatusCode::NO_CONTENT)
}
