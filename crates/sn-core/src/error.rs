//! The API error and its response body (DESIGN 4.4.1).

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

/// The Retry-After of a rate limited answer that names no wait of its own.
const DEFAULT_RETRY_AFTER_S: u32 = 1;
/// The value of `retry_after_s` that stands for "no `Retry-After` header" (`without_retry_after`).
const NO_RETRY_AFTER_S: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest,
    ValidationFailed,
    Unauthenticated,
    InvalidCredentials,
    Forbidden,
    StepUpRequired,
    QuotaExceeded,
    NotFound,
    Conflict,
    UsernameTaken,
    EpochConflict,
    RemovalPending,
    OffsetMismatch,
    PayloadTooLarge,
    UnsupportedMediaType,
    RateLimited,
    UnderMinimumAge,
    AccountRestricted,
    Gone,
    Unavailable,
    Internal,
}

impl ErrorCode {
    /// The `code` string of the error body.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::ValidationFailed => "validation_failed",
            ErrorCode::Unauthenticated => "unauthenticated",
            ErrorCode::InvalidCredentials => "invalid_credentials",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::StepUpRequired => "step_up_required",
            ErrorCode::QuotaExceeded => "quota_exceeded",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Conflict => "conflict",
            ErrorCode::UsernameTaken => "username_taken",
            ErrorCode::EpochConflict => "epoch_conflict",
            ErrorCode::RemovalPending => "removal_pending",
            ErrorCode::OffsetMismatch => "offset_mismatch",
            ErrorCode::PayloadTooLarge => "payload_too_large",
            ErrorCode::UnsupportedMediaType => "unsupported_media_type",
            ErrorCode::RateLimited => "rate_limited",
            ErrorCode::UnderMinimumAge => "under_minimum_age",
            ErrorCode::AccountRestricted => "account_restricted",
            ErrorCode::Gone => "gone",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::Internal => "internal",
        }
    }

    /// The HTTP status the code answers with.
    pub const fn status(self) -> u16 {
        match self {
            ErrorCode::BadRequest => 400,
            ErrorCode::ValidationFailed => 422,
            ErrorCode::Unauthenticated | ErrorCode::InvalidCredentials => 401,
            ErrorCode::Forbidden
            | ErrorCode::StepUpRequired
            | ErrorCode::QuotaExceeded
            | ErrorCode::UnderMinimumAge
            | ErrorCode::AccountRestricted => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::Conflict
            | ErrorCode::UsernameTaken
            | ErrorCode::EpochConflict
            | ErrorCode::RemovalPending
            | ErrorCode::OffsetMismatch => 409,
            ErrorCode::PayloadTooLarge => 413,
            ErrorCode::UnsupportedMediaType => 415,
            ErrorCode::RateLimited => 429,
            ErrorCode::Gone => 410,
            ErrorCode::Unavailable => 503,
            ErrorCode::Internal => 500,
        }
    }
}

/// An error answered to the client as `{"error":{"code","message","extra"?}}`.
#[derive(Debug)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    pub retry_after_s: Option<u32>,
    pub extra: Option<serde_json::Value>,
}

impl ApiError {
    /// A `RateLimited` error starts with `retry_after_s = Some(1)`, so every 429 tells the client
    /// when to retry; set the field for a longer wait.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ApiError {
        let retry_after_s = (code == ErrorCode::RateLimited).then_some(DEFAULT_RETRY_AFTER_S);
        ApiError {
            code,
            message: message.into(),
            retry_after_s,
            extra: None,
        }
    }

    /// A 429 that waiting does not lift (a limit on a thing, not on time) names no wait: the
    /// answer carries no `Retry-After`, so a client that obeys the header does not retry in vain.
    pub fn without_retry_after(self) -> ApiError {
        ApiError {
            retry_after_s: Some(NO_RETRY_AFTER_S),
            ..self
        }
    }

    /// Adds the object serialised as `error.extra`.
    pub fn with_extra(self, extra: serde_json::Value) -> ApiError {
        ApiError {
            extra: Some(extra),
            ..self
        }
    }

    /// Logs `err` with its context and answers a bare "internal error", so no detail reaches
    /// the client.
    pub fn internal(context: &str, err: &dyn std::fmt::Display) -> ApiError {
        tracing::error!(context, error = %err, "internal error");
        ApiError::new(ErrorCode::Internal, "internal error")
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

        // offset_mismatch repeats extra.offset in the Upload-Offset header, so a client resumes
        // from the header alone.
        let upload_offset = match (self.code, &self.extra) {
            (ErrorCode::OffsetMismatch, Some(extra)) => extra.get("offset").and_then(Value::as_u64),
            _ => None,
        };

        let mut error = Map::new();
        error.insert("code".to_owned(), Value::from(self.code.as_str()));
        error.insert("message".to_owned(), Value::from(self.message));
        if let Some(extra) = self.extra {
            error.insert("extra".to_owned(), extra);
        }
        let body = json!({ "error": error }).to_string();

        let mut response = (
            status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            body,
        )
            .into_response();
        let headers = response.headers_mut();
        // DESIGN 4.4.1: a 429 and a 503 always carry Retry-After, even when the field was left
        // unset.
        let retry_after = match (self.code, self.retry_after_s) {
            (_, Some(NO_RETRY_AFTER_S)) => None,
            (_, Some(seconds)) => Some(seconds),
            (ErrorCode::RateLimited | ErrorCode::Unavailable, None) => Some(DEFAULT_RETRY_AFTER_S),
            _ => None,
        };
        if let Some(seconds) = retry_after {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        if let Some(offset) = upload_offset {
            headers.insert(
                HeaderName::from_static("upload-offset"),
                HeaderValue::from(offset),
            );
        }
        response
    }
}
