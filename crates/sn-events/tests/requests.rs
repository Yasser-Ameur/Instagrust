//! The in-memory request map: a fresh id is never refused or evicted by admission policy, one
//! session holds at most 1,000 live ids, and a request is profiled only once its impressions are
//! logged profiled (DESIGN 4.2.9).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use sn_accounts::CurrentUser;
use sn_core::{FeedMode, Id, Metrics, PostKind, Surface};
use sn_events::{EventLog, ImpressionItem, RequestInfo};
use support::*;

/// The map's total size and one session's cap, as DESIGN 4.2.9 states them.
const MAX_REQUESTS: usize = 400_000;
const MAX_PER_SESSION: usize = 1_000;

fn log_ranked(log: &EventLog, who: &CurrentUser, req: &RequestInfo, post: Id) {
    log.log_impressions(
        who,
        req,
        Surface::Home,
        FeedMode::Ranked,
        "ranked-0",
        &[ImpressionItem {
            post_id: post,
            author_id: Id::from_i64(42),
            post_kind: PostKind::Photo,
            position: 0,
            score: None,
            features: None,
        }],
    );
}

/// With the map at its full size, a freshly issued id is kept: issuing more ids afterwards
/// evicts the oldest, never the fresh one, and its impressions make it profiled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_id_kept_when_full() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let first_session = viewer(&ids, false);
    let first = log.issue_request(&first_session, true);
    log_ranked(&log, &first_session, &first, Id::from_i64(1));
    assert!(log.is_profiled_request(first_session.user_id, &first.request_id));
    for _ in 0..MAX_REQUESTS / MAX_PER_SESSION {
        let session = viewer(&ids, false);
        for _ in 0..MAX_PER_SESSION - 1 {
            log.issue_request(&session, true);
        }
    }
    let v = viewer(&ids, false);
    let fresh = log.issue_request(&v, true);
    for _ in 0..2_000 {
        log.issue_request(&viewer(&ids, false), false);
    }
    log_ranked(&log, &v, &fresh, Id::from_i64(2));
    assert!(
        log.is_profiled_request(v.user_id, &fresh.request_id),
        "the fresh id was evicted"
    );
    assert!(
        !log.is_profiled_request(first_session.user_id, &first.request_id),
        "the oldest id goes first"
    );
}

/// A session past 1,000 live ids loses its own oldest; another session's ids stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_session_cap_evicts_its_oldest() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (v, w) = (viewer(&ids, false), viewer(&ids, false));
    let other = log.issue_request(&w, true);
    log_ranked(&log, &w, &other, Id::from_i64(1));
    let oldest = log.issue_request(&v, true);
    log_ranked(&log, &v, &oldest, Id::from_i64(2));
    let second = log.issue_request(&v, true);
    log_ranked(&log, &v, &second, Id::from_i64(3));
    for _ in 0..MAX_PER_SESSION - 2 {
        log.issue_request(&v, true);
    }
    assert!(log.is_profiled_request(v.user_id, &oldest.request_id));
    let newest = log.issue_request(&v, true);
    log_ranked(&log, &v, &newest, Id::from_i64(4));

    assert!(!log.is_profiled_request(v.user_id, &oldest.request_id));
    assert!(log.is_profiled_request(v.user_id, &second.request_id));
    assert!(log.is_profiled_request(v.user_id, &newest.request_id));
    assert!(log.is_profiled_request(w.user_id, &other.request_id));
}

/// A request issued profiled is not profiled until its impressions are logged profiled, for the
/// viewer they were logged for; issued profiled and never served, it never is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profiled_only_after_impressions_logged() {
    let (_slot, db) = db!();
    let log = EventLog::new(db.app.clone(), &feed_cfg(), Metrics::new());
    let ids = ids();
    let (v, w) = (viewer(&ids, false), viewer(&ids, false));
    let req = log.issue_request(&v, true);
    assert!(req.profiled, "issued wanting a profiled page");
    assert!(!log.is_profiled_request(v.user_id, &req.request_id));
    log_ranked(&log, &v, &req, Id::from_i64(1));
    assert!(log.is_profiled_request(v.user_id, &req.request_id));
    assert!(!log.is_profiled_request(w.user_id, &req.request_id));

    // Served to another session, the id is not that session's, so nothing becomes profiled.
    let stolen = log.issue_request(&v, true);
    log_ranked(&log, &w, &stolen, Id::from_i64(2));
    assert!(!log.is_profiled_request(w.user_id, &stolen.request_id));
    assert!(!log.is_profiled_request(v.user_id, &stolen.request_id));
}
