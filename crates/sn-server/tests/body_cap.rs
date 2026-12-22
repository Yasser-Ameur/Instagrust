#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! The body caps of the new routes (DECISIONS Revisions 40 and 52): `POST /reports` takes what
//! sn-safety accepts, a message report at its character limits however its encoder wrote them,
//! and every other JSON route keeps `http.max_json_body_bytes`.

mod common;

use axum::body::Body;
use common::*;
use serde_json::json;

/// The cap of `POST /reports`: (20,000 + 5,000) characters at 12 bytes, and 4 KiB for the rest.
const REPORT_CAP: usize = 25_000 * 12 + 4 * 1024;
/// The cap everywhere else, as the example configuration sets it.
const GENERAL_CAP: usize = 65_536;

fn message_report(plaintext: &str, explanation: &str) -> String {
    json!({
        "target_type": "message",
        "category": "terms_harassment",
        "explanation": explanation,
        "conversation_id": "1",
        "message_seq": 1,
        "message_plaintext": plaintext,
    })
    .to_string()
}

async fn post(app: &sn_api::App, sid: &str, path: &str, body: String) -> u16 {
    call_from(
        app,
        LOOPBACK,
        "POST",
        path,
        Some(sid),
        &[("content-type", "application/json")],
        Body::from(body),
    )
    .await
    .status
}

/// `body` padded with spaces, which JSON ignores, to exactly `len` bytes.
fn padded(body: &str, len: usize) -> String {
    assert!(body.len() <= len);
    format!("{body}{}", " ".repeat(len - body.len()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_report_body_limit_matches_what_safety_accepts() {
    let Some(env) = Env::new("body-cap").await else {
        return;
    };
    let app = env.app().clone();
    let sid = signup(&app, "ana").await;
    let url = "/api/v1/reports";
    // A message report answers 404 while chat does not exist: it got past every body check.
    let four_bytes = "\u{1F600}".repeat(20_000);
    let raw = message_report(&four_bytes, "x");
    assert!(raw.len() > 80_000 && raw.len() < 81_000, "{}", raw.len());
    assert_eq!(
        post(&app, &sid, url, raw).await,
        404,
        "20,000 four byte characters, raw"
    );
    // Controls the plaintext may hold, written as 6 byte escapes by a browser: 120,000 bytes.
    let controls = "\u{1}".repeat(20_000);
    let raw = message_report(&controls, "x");
    assert!(raw.len() > 120_000);
    assert_eq!(
        post(&app, &sid, url, raw).await,
        404,
        "20,000 escaped controls"
    );
    // The widest any encoder writes: every character outside the basic plane as two escapes,
    // the plaintext and the explanation at their limits together.
    let escaped = |chars: usize| "\\ud83d\\ude00".repeat(chars);
    let raw = format!(
        "{{\"target_type\":\"message\",\"category\":\"terms_harassment\",\"explanation\":\"{}\",\
         \"conversation_id\":\"1\",\"message_seq\":1,\"message_plaintext\":\"{}\"}}",
        escaped(5_000),
        escaped(20_000)
    );
    assert!(
        raw.len() > 300_000 && raw.len() <= REPORT_CAP,
        "{}",
        raw.len()
    );
    assert_eq!(post(&app, &sid, url, raw).await, 404, "the widest report");
    // One character over the limit of sn-safety is its own refusal, not the body limit's.
    let raw = message_report(&"a".repeat(20_001), "x");
    assert_eq!(post(&app, &sid, url, raw).await, 422, "20,001 characters");
    // The boundary of the route: exactly the cap passes, one byte more is 413.
    let base = message_report("hello", "x");
    assert_eq!(post(&app, &sid, url, padded(&base, REPORT_CAP)).await, 404);
    assert_eq!(
        post(&app, &sid, url, padded(&base, REPORT_CAP + 1)).await,
        413
    );
    // Every other JSON route keeps the general cap, the notice route included, signed out or in.
    let notice = json!({
        "target_url": "https://app.test/p/1", "category": "terms_spam", "explanation": "spam",
        "good_faith": true,
    })
    .to_string();
    assert_eq!(
        post(&app, &sid, "/api/v1/notices", padded(&notice, GENERAL_CAP)).await,
        201
    );
    assert_eq!(
        post(
            &app,
            &sid,
            "/api/v1/notices",
            padded(&notice, GENERAL_CAP + 1)
        )
        .await,
        413
    );
    assert_eq!(
        post(
            &app,
            &sid,
            "/api/v1/mod/actions",
            padded("{}", GENERAL_CAP + 1)
        )
        .await,
        413
    );
    env.finish().await;
}
