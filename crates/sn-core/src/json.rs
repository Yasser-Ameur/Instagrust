//! The one JSON extractor and response every crate uses.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::{ApiError, ErrorCode};

/// A JSON request body or response. As an extractor it answers 415 `unsupported_media_type`
/// for a Content-Type other than `application/json`, 413 `payload_too_large` for a body over the
/// route's limit, 400 `bad_request` for a body that is not a JSON object, and 400 `bad_request`
/// with the serde message for a syntax error, a missing field or an unknown field (request types
/// use `#[serde(deny_unknown_fields)]`).
pub struct Json<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> FromRequest<S> for Json<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !is_json(req.headers().get(header::CONTENT_TYPE)) {
            return Err(ApiError::new(
                ErrorCode::UnsupportedMediaType,
                "expected Content-Type: application/json",
            ));
        }
        let bytes = Bytes::from_request(req, state).await.map_err(|rejection| {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                ApiError::new(ErrorCode::PayloadTooLarge, "request body is too large")
            } else {
                // The rejection's own text can carry transport details, so it stays out.
                ApiError::new(ErrorCode::BadRequest, "the request body could not be read")
            }
        })?;
        // Every request body of DESIGN 4.4 is an object: an array would fill a struct by field
        // position, so it is refused before serde sees it.
        let first = bytes
            .iter()
            .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        if first != Some(&b'{') {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                "the request body must be a JSON object",
            ));
        }
        serde_json::from_slice(&bytes)
            .map(Json)
            .map_err(|err| ApiError::new(ErrorCode::BadRequest, err.to_string()))
    }
}

/// True when the media type, ignoring parameters such as `charset`, is `application/json`.
fn is_json(content_type: Option<&HeaderValue>) -> bool {
    content_type
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/json"))
}

impl<T: serde::Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(body) => (
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )],
                body,
            )
                .into_response(),
            Err(err) => ApiError::internal("serialising a response", &err).into_response(),
        }
    }
}
