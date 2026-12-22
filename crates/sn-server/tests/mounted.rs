#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! What mounting sn-safety and sn-devices wires besides their routes: the
//! client address behind the proxy, the audit gauge and anchor, and no forwarded header read
//! by a handler of the new crates.

mod common;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::header;
use common::*;
use http_body_util::BodyExt;
use serde_json::json;
use sn_core::RateAction;
use tower::ServiceExt;

fn notice() -> serde_json::Value {
    json!({
        "target_url": "https://app.test/p/1",
        "category": "terms_spam",
        "explanation": "spam",
        "good_faith": true,
    })
}

async fn notice_from(app: &sn_api::App, peer: SocketAddr, forwarded: Option<&str>) -> u16 {
    let mut headers = vec![("content-type", "application/json")];
    if let Some(forwarded) = forwarded {
        headers.push(("x-forwarded-for", forwarded));
    }
    call_from(
        app,
        peer,
        "POST",
        "/api/v1/notices",
        None,
        &headers,
        Body::from(notice().to_string()),
    )
    .await
    .status
}

/// `POST /notices` is limited by client address, and the address behind the local proxy is the
/// rightmost entry it wrote: two clients behind it have two budgets, one client has one, and a
/// peer that is not the proxy cannot choose its address with a header.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notices_are_limited_by_the_address_behind_the_proxy() {
    let Some(env) = Env::with("notice-addr", |cfg| {
        for rule in &mut cfg.limits {
            if rule.action == RateAction::Notice {
                rule.burst = 1;
                rule.per_hour = 1;
            }
        }
    })
    .await
    else {
        return;
    };
    let app = env.app().clone();
    let proxy = LOOPBACK;
    // Two clients behind the proxy, each with a budget of one.
    assert_eq!(notice_from(&app, proxy, Some("203.0.113.1")).await, 201);
    assert_eq!(notice_from(&app, proxy, Some("203.0.113.2")).await, 201);
    assert_eq!(notice_from(&app, proxy, Some("203.0.113.1")).await, 429);
    // A client's own forwarded header is to the left of the proxy's entry.
    assert_eq!(
        notice_from(&app, proxy, Some("198.18.0.9, 203.0.113.1")).await,
        429
    );
    // A peer that is not the proxy is its own address whatever it sends.
    let stranger: SocketAddr = "198.51.100.7:5000".parse().unwrap();
    assert_eq!(notice_from(&app, stranger, Some("203.0.113.50")).await, 201);
    assert_eq!(notice_from(&app, stranger, Some("203.0.113.51")).await, 429);
    // Without connection info there is no address to limit: the request fails, never shares a key.
    let mut req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/notices")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(notice().to_string()))
        .unwrap();
    req.extensions_mut().clear();
    let resp = app.clone().into_service().oneshot(req).await.unwrap();
    assert_eq!(resp.status().as_u16(), 500);
    let _ = resp.into_body().collect().await;
    env.finish().await;
}

/// No handler of the new crates or of the wiring reads a forwarded header: the address comes
/// from `sn_core::client_ip` alone, which trusts only the local proxy.
#[test]
fn no_new_handler_reads_a_forwarded_header() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for krate in ["sn-safety", "sn-devices", "sn-api", "sn-server"] {
        let mut stack = vec![base.join(krate).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap().to_lowercase();
                    // This test's own words are not in src; any hit there is a handler.
                    assert!(
                        !text.contains("forwarded"),
                        "{} mentions a forwarded header",
                        path.display()
                    );
                }
            }
        }
    }
}

/// `sn_audit_chain_broken` is on the metrics page from the start and reads 0 once the first
/// `audit.verify` found the empty log intact; the anchor file is written under the storage root.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_audit_gauge_and_anchor_are_wired() {
    let Some(env) = Env::new("audit-gauge").await else {
        return;
    };
    let metrics = env.built.metrics_app.clone();
    let read = || async {
        let req = axum::http::Request::builder()
            .uri("/metrics")
            .body(Body::empty())
            .unwrap();
        let resp = metrics.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("sn_audit_chain_broken ").map(str::to_owned))
    };
    assert!(
        read().await.is_some(),
        "the gauge is not on the metrics page"
    );
    let end = Instant::now() + Duration::from_secs(60);
    while read().await.as_deref() != Some("0") {
        assert!(Instant::now() < end, "the first audit.verify never ran");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        env.root.join(sn_safety::ANCHOR_FILE).exists(),
        "no {} under the storage root",
        sn_safety::ANCHOR_FILE
    );
    env.finish().await;
}
