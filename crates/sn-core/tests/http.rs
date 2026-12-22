#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use axum::Router;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_core::{ApiError, ErrorCode, Json};
use tower::ServiceExt;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Caption {
    caption: String,
}

async fn echo(Json(body): Json<Caption>) -> Json<Caption> {
    Json(body)
}

fn app() -> Router {
    Router::new()
        .route("/echo", post(echo))
        .layer(DefaultBodyLimit::max(64))
}

async fn send(content_type: Option<&str>, body: &str) -> Response {
    let mut request = Request::post("/echo");
    if let Some(value) = content_type {
        request = request.header(header::CONTENT_TYPE, value);
    }
    app()
        .oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap()
}

async fn body_json(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).expect("error body is JSON")
}

#[tokio::test]
async fn json_extractor_errors() {
    let ok = send(Some("application/json"), r#"{"caption":"hi"}"#).await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(
        ok.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "application/json"
    );
    assert_eq!(body_json(ok).await, json!({"caption": "hi"}));

    let charset = send(
        Some("application/json; charset=utf-8"),
        r#"{"caption":"hi"}"#,
    )
    .await;
    assert_eq!(charset.status(), StatusCode::OK);

    for content_type in [None, Some("text/plain"), Some("application/jsonx")] {
        let wrong = send(content_type, r#"{"caption":"hi"}"#).await;
        assert_eq!(
            wrong.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{content_type:?}"
        );
        assert_eq!(
            body_json(wrong).await["error"]["code"],
            "unsupported_media_type"
        );
    }

    let large = format!(r#"{{"caption":"{}"}}"#, "x".repeat(100));
    let too_large = send(Some("application/json"), &large).await;
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        body_json(too_large).await["error"]["code"],
        "payload_too_large"
    );

    let unknown = send(
        Some("application/json"),
        r#"{"caption":"hi","role":"admin"}"#,
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    let unknown = body_json(unknown).await;
    assert_eq!(unknown["error"]["code"], "bad_request");
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown field `role`"),
        "{unknown}"
    );

    // A body that fails while it is read answers a fixed message, never the transport's error.
    let failing = futures_util::stream::iter([Err::<axum::body::Bytes, _>(std::io::Error::other(
        "transport internals",
    ))]);
    let broken = app()
        .oneshot(
            Request::post("/echo")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(failing))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(broken.status(), StatusCode::BAD_REQUEST);
    let broken = body_json(broken).await;
    assert_eq!(
        broken,
        json!({"error": {"code": "bad_request", "message": "the request body could not be read"}})
    );

    let syntax = send(Some("application/json"), r#"{"caption":"#).await;
    assert_eq!(syntax.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(syntax).await["error"]["code"], "bad_request");

    let missing = send(Some("application/json"), "{}").await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(missing).await["error"]["code"], "bad_request");
}

#[tokio::test]
async fn error_body_shape() {
    let plain = ApiError::new(ErrorCode::NotFound, "no such post").into_response();
    assert_eq!(plain.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        plain.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "application/json"
    );
    assert!(plain.headers().get(header::RETRY_AFTER).is_none());
    assert_eq!(
        body_json(plain).await,
        json!({"error": {"code": "not_found", "message": "no such post"}})
    );

    let extra = ApiError::new(ErrorCode::EpochConflict, "epoch moved")
        .with_extra(json!({"current_epoch": 7}))
        .into_response();
    assert_eq!(extra.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(extra).await,
        json!({"error": {"code": "epoch_conflict", "message": "epoch moved", "extra": {"current_epoch": 7}}})
    );

    // DESIGN 4.4.3, PUT /uploads/{upload_id}: the body carries extra.offset and the header repeats it.
    let offset = ApiError::new(ErrorCode::OffsetMismatch, "upload offset is 1048576")
        .with_extra(json!({"offset": 1_048_576}))
        .into_response();
    assert_eq!(offset.status(), StatusCode::CONFLICT);
    assert_eq!(
        offset.headers()["upload-offset"].to_str().unwrap(),
        "1048576"
    );
    assert_eq!(
        body_json(offset).await,
        json!({"error": {"code": "offset_mismatch", "message": "upload offset is 1048576", "extra": {"offset": 1_048_576}}})
    );

    // A 429 always carries Retry-After (DESIGN 4.4.1): 1 second unless a value is given.
    let default_wait = ApiError::new(ErrorCode::RateLimited, "slow down");
    assert_eq!(default_wait.retry_after_s, Some(1));
    let default_wait = default_wait.into_response();
    assert_eq!(
        default_wait.headers()[header::RETRY_AFTER]
            .to_str()
            .unwrap(),
        "1"
    );
    let unset = ApiError {
        code: ErrorCode::RateLimited,
        message: "slow down".to_owned(),
        retry_after_s: None,
        extra: None,
    }
    .into_response();
    assert_eq!(unset.headers()[header::RETRY_AFTER].to_str().unwrap(), "1");

    // Every 503 tells the client when to try again, 1 s unless set.
    let busy = ApiError::new(ErrorCode::Unavailable, "try again shortly").into_response();
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(busy.headers()[header::RETRY_AFTER].to_str().unwrap(), "1");
    let mut full = ApiError::new(ErrorCode::Unavailable, "low on storage");
    full.retry_after_s = Some(60);
    assert_eq!(
        full.into_response().headers()[header::RETRY_AFTER]
            .to_str()
            .unwrap(),
        "60"
    );

    let mut limited = ApiError::new(ErrorCode::RateLimited, "slow down");
    limited.retry_after_s = Some(30);
    let limited = limited.into_response();
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        limited.headers()[header::RETRY_AFTER].to_str().unwrap(),
        "30"
    );
    assert_eq!(body_json(limited).await["error"]["code"], "rate_limited");

    let internal = ApiError::internal("loading a post", &"disk on fire").into_response();
    assert_eq!(internal.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body_json(internal).await,
        json!({"error": {"code": "internal", "message": "internal error"}})
    );

    // The code table of DESIGN 4.4.1.
    let table = [
        (ErrorCode::BadRequest, "bad_request", 400),
        (ErrorCode::ValidationFailed, "validation_failed", 422),
        (ErrorCode::Unauthenticated, "unauthenticated", 401),
        (ErrorCode::InvalidCredentials, "invalid_credentials", 401),
        (ErrorCode::Forbidden, "forbidden", 403),
        (ErrorCode::StepUpRequired, "step_up_required", 403),
        (ErrorCode::QuotaExceeded, "quota_exceeded", 403),
        (ErrorCode::UnderMinimumAge, "under_minimum_age", 403),
        (ErrorCode::AccountRestricted, "account_restricted", 403),
        (ErrorCode::NotFound, "not_found", 404),
        (ErrorCode::Conflict, "conflict", 409),
        (ErrorCode::UsernameTaken, "username_taken", 409),
        (ErrorCode::EpochConflict, "epoch_conflict", 409),
        (ErrorCode::RemovalPending, "removal_pending", 409),
        (ErrorCode::OffsetMismatch, "offset_mismatch", 409),
        (ErrorCode::PayloadTooLarge, "payload_too_large", 413),
        (
            ErrorCode::UnsupportedMediaType,
            "unsupported_media_type",
            415,
        ),
        (ErrorCode::RateLimited, "rate_limited", 429),
        (ErrorCode::Gone, "gone", 410),
        (ErrorCode::Unavailable, "unavailable", 503),
        (ErrorCode::Internal, "internal", 500),
    ];
    for (code, name, status) in table {
        assert_eq!(code.as_str(), name);
        assert_eq!(code.status(), status);
        let response = ApiError::new(code, "x").into_response();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(body_json(response).await["error"]["code"], name);
    }
}

/// A body is a JSON object: an array, a string, a number or null is refused with 400 even when
/// serde could read the type from it (a struct reads from an array of its fields in order).
#[tokio::test]
async fn json_extractor_takes_objects_only() {
    for body in [r#"["hi"]"#, r#""hi""#, "1", "null", "true", " \n [\"hi\"]"] {
        let refused = send(Some("application/json"), body).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body_json(refused).await["error"]["code"], "bad_request");
    }
    let spaced = send(Some("application/json"), " \t\r\n{\"caption\":\"hi\"}").await;
    assert_eq!(spaced.status(), StatusCode::OK);
}
