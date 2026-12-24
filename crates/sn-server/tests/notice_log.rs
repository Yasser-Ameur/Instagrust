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

use common::*;
use serde_json::json;

#[tokio::test]
async fn the_status_token_reaches_no_log_line() {
    let logs = common::logs::capture();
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

    let before = logs.text().len();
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
    assert_eq!((found.status, wrong.status, none.status), (200, 404, 404));
    let logged = logs.text();
    // The capture saw the three reads at work: their request spans and the token lookup.
    for known in ["request_id", "status_token_hash = $2"] {
        assert!(
            logged[before..].contains(known),
            "the capture saw no {known:?}: {logged}"
        );
    }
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
