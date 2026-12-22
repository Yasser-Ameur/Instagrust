//! The middleware sn-api mounts around the routes: the origin check, the request id and the
//! request metrics (DESIGN 4.4.1, 4.14).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sn_core::{ApiError, Config, ErrorCode, Metrics};
use tracing::Instrument;

/// The one path whose GET is checked, and only when it carries an Origin (DESIGN 4.4.1).
const COUNTER_STREAM: &str = "/api/v1/stream/counters";

/// Origin check for every request whose method is not GET, HEAD or OPTIONS, and for GET /api/v1/stream/counters when Origin is present.
///
/// The request must carry exactly one Origin header, equal to `http.public_origin`; anything
/// else answers 403 `forbidden` before any inner layer runs, the session layer included.
pub async fn origin_layer(State(cfg): State<Arc<Config>>, req: Request, next: Next) -> Response {
    let method = req.method();
    let safe = method == Method::GET || method == Method::HEAD || method == Method::OPTIONS;
    let origins: Vec<&HeaderValue> = req.headers().get_all(header::ORIGIN).iter().collect();
    let stream = method == Method::GET && req.uri().path() == COUNTER_STREAM;
    let checked = !safe || (stream && !origins.is_empty());
    if checked {
        let allowed = matches!(origins.as_slice(), [only] if only.as_bytes() == cfg.http.public_origin.as_bytes());
        if !allowed {
            return ApiError::new(ErrorCode::Forbidden, "the request's origin is not allowed")
                .into_response();
        }
    }
    next.run(req).await
}

/// The limits of `body_deadline`: how long a body may take and how large it may be.
#[derive(Clone, Copy)]
pub(crate) struct BodyDeadline {
    pub(crate) timeout: Duration,
    pub(crate) max_bytes: usize,
    /// `chat.message_body_limit_bytes`, the limit of `POST /conversations/{id}/messages`.
    pub(crate) message_max_bytes: usize,
}

/// The characters sn-safety accepts in a message report's plaintext and in a report's explanation
/// (`PLAINTEXT_MAX` and `EXPLANATION_MAX` of its `intake` module, DESIGN 4.3.8).
const REPORT_TEXT_CHARS: usize = 20_000 + 5_000;
/// The most bytes JSON can spend on one of those characters: a character outside the basic
/// plane written as two \u escapes of 6 bytes each. A browser writes controls as 6 bytes and
/// everything else raw (at most 4), so this is the bound of any encoder, not of the usual one.
const JSON_BYTES_PER_CHAR: usize = 12;
/// What the other fields of a report and the braces take, with room to spare.
const REPORT_FIELDS_BYTES: usize = 4 * 1024;
/// The body of `POST /reports`: a message report at the character limits of sn-safety fits
/// whatever its encoder wrote (DECISIONS Revision 52). Every other JSON route keeps
/// `http.max_json_body_bytes`.
pub(crate) const REPORT_BODY_MAX: usize =
    REPORT_TEXT_CHARS * JSON_BYTES_PER_CHAR + REPORT_FIELDS_BYTES;

/// The most bytes a body may have on the route `matched` (the pattern under `/api/v1`), given
/// the general limit `default`: `POST /reports` has its own, and `POST /conversations/{id}/messages`
/// has `message_max` (`chat.message_body_limit_bytes`, DESIGN 4.4).
pub(crate) fn body_limit(
    method: &Method,
    matched: Option<&str>,
    default: usize,
    message_max: usize,
) -> usize {
    let route = matched.map(|p| p.strip_prefix("/api/v1").unwrap_or(p));
    if method != Method::POST {
        default
    } else if route == Some("/reports") {
        default.max(REPORT_BODY_MAX)
    } else if route == Some("/conversations/{conversation_id}/messages") {
        message_max
    } else {
        default
    }
}

/// Reads the whole body of every request but the upload `PUT` within `timeout`, so a client
/// that stops sending holds no handler and no connection past it (DESIGN 4.15): a late body
/// answers 400 `bad_request`, a body over `max_bytes` 413 `payload_too_large`. The upload `PUT`
/// streams and keeps its own idle timeout (`media.upload_idle_timeout_ms`).
pub(crate) async fn body_deadline(
    State(limits): State<BodyDeadline>,
    req: Request,
    next: Next,
) -> Response {
    let upload = req.method() == Method::PUT
        && req
            .extensions()
            .get::<MatchedPath>()
            .is_some_and(|p| p.as_str().ends_with("/uploads/{upload_id}"));
    if upload {
        return next.run(req).await;
    }
    let max_bytes = body_limit(
        req.method(),
        req.extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str),
        limits.max_bytes,
        limits.message_max_bytes,
    );
    let (parts, body) = req.into_parts();
    let bytes =
        match tokio::time::timeout(limits.timeout, axum::body::to_bytes(body, max_bytes)).await {
            Ok(Ok(bytes)) => bytes,
            // Over the length limit; the other error, a broken connection, leaves no one to answer.
            Ok(Err(_)) => {
                return ApiError::new(ErrorCode::PayloadTooLarge, "the request body is too large")
                    .into_response();
            }
            Err(_) => {
                return ApiError::new(
                    ErrorCode::BadRequest,
                    "the request body did not arrive in time",
                )
                .into_response();
            }
        };
    next.run(Request::from_parts(parts, axum::body::Body::from(bytes)))
        .await
}

/// Gives every request a request id of 16 random bytes in hex, in a span around the request and
/// in the `X-Request-Id` response header (DESIGN 4.14).
pub(crate) async fn request_id(req: Request, next: Next) -> Response {
    let id = new_request_id();
    let span = tracing::info_span!("request", request_id = %id, method = %req.method());
    let mut resp = next.run(req).instrument(span).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        resp.headers_mut().insert("x-request-id", value);
    }
    resp
}

fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    // Without randomness the id is still a well formed, if constant, value; it identifies log
    // lines and is no secret.
    if getrandom::fill(&mut bytes).is_err() {
        tracing::warn!("no random bytes for a request id");
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The request metrics of DESIGN 4.14: `sn_http_requests_total{route,status}` and
/// `sn_http_request_duration_us{route}`, the route being the matched path pattern (never the
/// raw path, whose ids would make a series per object) or `unmatched`.
#[derive(Clone)]
pub(crate) struct RequestMetrics {
    metrics: Metrics,
    /// The registry takes `'static` label values; each route pattern and status text is leaked
    /// once and reused, so the set is bounded by the routes times the statuses.
    labels: Arc<Mutex<HashMap<String, &'static str>>>,
}

impl RequestMetrics {
    pub(crate) fn new(metrics: Metrics) -> RequestMetrics {
        RequestMetrics {
            metrics,
            labels: Arc::default(),
        }
    }

    fn label(&self, text: &str) -> &'static str {
        let mut labels = self.labels.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(label) = labels.get(text) {
            return label;
        }
        let label: &'static str = Box::leak(text.to_owned().into_boxed_str());
        labels.insert(text.to_owned(), label);
        label
    }
}

/// Copies the matched route pattern onto the response, inside the router, so `record`, which
/// wraps the whole router, can label the request with it.
pub(crate) async fn mark_route(req: Request, next: Next) -> Response {
    let route = req.extensions().get::<MatchedPath>().cloned();
    let mut resp = next.run(req).await;
    if let Some(route) = route {
        resp.extensions_mut().insert(route);
    }
    resp
}

pub(crate) async fn record(State(m): State<RequestMetrics>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let resp = next.run(req).await;
    let route = resp
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", |p| m.label(p.as_str()));
    let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let status = m.label(resp.status().as_str());
    m.metrics
        .counter(
            "sn_http_requests_total",
            &[("route", route), ("status", status)],
        )
        .inc();
    m.metrics
        .histogram("sn_http_request_duration_us", &[("route", route)])
        .observe_us(micros);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_32_lower_hex_digits_and_differ() {
        let a = new_request_id();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, new_request_id());
    }

    #[test]
    fn labels_are_interned_once() {
        let m = RequestMetrics::new(Metrics::new());
        let a = m.label("/api/v1/posts/{post_id}");
        let b = m.label("/api/v1/posts/{post_id}");
        assert!(std::ptr::eq(a, b));
        assert_eq!(m.labels.lock().unwrap().len(), 1);
    }
}
