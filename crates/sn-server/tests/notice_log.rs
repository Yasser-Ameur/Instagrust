#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! The status token of a notice travels as `?token=` on `GET /notices/{id}` and must reach no
//! log line and no span field (THREAT-MODEL T56, DECISIONS Revision 40).

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Buffer;
    fn make_writer(&'a self) -> Buffer {
        self.clone()
    }
}

/// One thread runs the whole test, so a subscriber set for this thread sees every event of the
/// request, the span fields of the request included.
#[tokio::test(flavor = "current_thread")]
async fn the_status_token_reaches_no_log_line() {
    let Some(env) = Env::new("notice-log").await else {
        return;
    };
    let app = env.app().clone();
    let receipt = call(
        &app,
        "POST",
        "/api/v1/notices",
        None,
        Some(json!({
            "target_url": "https://app.test/p/1",
            "category": "terms_spam",
            "explanation": "spam",
            "good_faith": true,
        })),
    )
    .await;
    assert_eq!(receipt.status, 201, "{}", receipt.body);
    let id = receipt.body["id"].as_str().unwrap().to_owned();
    // The status URL holds the token in its fragment, which the page turns into `?token=`.
    let token = receipt.body["status_url"]
        .as_str()
        .and_then(|url| url.split_once('#'))
        .map(|(_, token)| token.to_owned())
        .expect("the receipt holds a status URL with a token");
    assert!(token.len() >= 32, "{token}");

    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(FmtSpan::FULL)
        .with_ansi(false)
        .with_writer(buffer.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let path = format!("/api/v1/notices/{id}?token={token}");
    let found = call(&app, "GET", &path, None, None).await;
    let wrong = call(
        &app,
        "GET",
        &format!("/api/v1/notices/{id}?token=wrong{token}"),
        None,
        None,
    )
    .await;
    let none = call(&app, "GET", &format!("/api/v1/notices/{id}"), None, None).await;
    drop(guard);
    assert_eq!((found.status, wrong.status, none.status), (200, 404, 404));
    let logged = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("request_id"),
        "the capture saw no request span: {logged}"
    );
    assert!(
        !logged.contains(&token),
        "the token is in the log:\n{logged}"
    );
    assert!(
        !logged.contains("token="),
        "a query string is in the log:\n{logged}"
    );
    env.finish().await;
}
