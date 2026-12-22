//! `POST /events/views` mounted as sn-api mounts it: under /api/v1, behind the body limit and
//! the session middleware (DESIGN 4.4.3).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

#[macro_use]
mod support;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRef};
use axum::http::{Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, CurrentUser, UserState, session_layer};
use sn_core::{Config, FeedMode, Id, IdGen, Metrics, PostKind, RateLimiter, Role, Surface};
use sn_db::testing::TestDb;
use sn_events::{EventLog, ImpressionItem};
use support::*;
use tower::ServiceExt;

#[derive(Clone)]
struct State {
    accounts: Accounts,
    events: EventLog,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for EventLog {
    fn from_ref(s: &State) -> EventLog {
        s.events.clone()
    }
}

struct App {
    db: TestDb,
    events: EventLog,
    metrics: Metrics,
    router: Router,
    seeds: Arc<IdGen>,
}

fn app(db: TestDb) -> App {
    let ids = support::ids();
    let accounts = Accounts::new(
        db.app.clone(),
        ids,
        &Config::for_tests().auth,
        RateLimiter::new(&Config::for_tests().limits),
        "http://localhost/m/",
        Metrics::new(),
    )
    .unwrap();
    let metrics = Metrics::new();
    let events = EventLog::new(db.app.clone(), &feed_cfg(), metrics.clone());
    let router = Router::new()
        .nest("/api/v1", sn_events::router::<State>())
        .layer(DefaultBodyLimit::max(65_536))
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts,
            events: events.clone(),
        });
    App {
        db,
        events,
        metrics,
        router,
        seeds: support::ids(),
    }
}

/// A seeded user, the cookie token of a live session of theirs, and that session as the
/// session layer hands it to a handler.
struct User {
    sid: String,
    current: CurrentUser,
}

async fn seed(app: &App, name: &str) -> User {
    let id = app.seeds.next_id().unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
         state, feed_mode_default, reels_mode_default, terms_version, created_at) \
         VALUES ($1, $2, $2, false, true, current_date - 3650, 0, 1, 2, 1, now() - interval '30 days')",
    )
    .bind(id.as_i64())
    .bind(name)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let session = app.seeds.next_id().unwrap();
    let sid = format!("tok{:040}", session.as_i64());
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
         VALUES ($1, $2, $3, now() + interval '30 days')",
    )
    .bind(session.as_i64())
    .bind(id.as_i64())
    .bind(Sha256::digest(sid.as_bytes()).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    User {
        sid,
        current: CurrentUser {
            user_id: id,
            dense_id: 1,
            session_id: session,
            session_created_at: time::OffsetDateTime::now_utc(),
            role: Role::User,
            is_minor: false,
            state: UserState::Active,
        },
    }
}

async fn post_views(app: &App, body: &Value, sid: Option<&str>) -> (u16, Value) {
    let (status, body, _) = post_views_full(app, body, sid).await;
    (status, body)
}

/// The status, the body and the Retry-After header of one `POST /events/views`.
async fn post_views_full(
    app: &App,
    body: &Value,
    sid: Option<&str>,
) -> (u16, Value, Option<String>) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/events/views")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("sid={sid}"));
    }
    let mut req = builder.body(Body::from(body.to_string())).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 40_000))));
    let resp = app.router.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(header::RETRY_AFTER)
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body, retry_after)
}

fn view(request_id: &str, post: Id) -> Value {
    json!({
        "request_id": request_id,
        "post_id": post.to_string(),
        "position": 0,
        "dwell_ms": 1500,
        "watch_ms": null,
        "video_duration_ms": null,
        "completed": false
    })
}

/// A view report is accepted only for a request id issued to the caller's own session, naming
/// a post shown under that id; anything else is 422 and stores nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_events_need_issued_request_id() {
    let (_slot, db) = db!();
    let app = app(db);
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let author = app.seeds.next_id().unwrap();
    let (shown, other) = (app.seeds.next_id().unwrap(), app.seeds.next_id().unwrap());
    let req = app.events.issue_request(&ana.current, false);
    app.events.log_impressions(
        &ana.current,
        &req,
        Surface::Home,
        FeedMode::Chronological,
        "chrono-1",
        &[ImpressionItem {
            post_id: shown,
            author_id: author,
            post_kind: PostKind::Photo,
            position: 0,
            score: None,
            features: None,
        }],
    );
    let rid = hex(&req.request_id);
    let unissued = hex(&[5; 16]);

    let refused = [
        (
            "unknown request id",
            json!({"items": [view(&unissued, shown)]}),
            &ana,
        ),
        (
            "another session's request id",
            json!({"items": [view(&rid, shown)]}),
            &bob,
        ),
        (
            "a post not shown under the id",
            json!({"items": [view(&rid, other)]}),
            &ana,
        ),
        (
            "one bad item in a batch",
            json!({"items": [view(&rid, shown), view(&unissued, shown)]}),
            &ana,
        ),
        (
            "not hex",
            json!({"items": [view(&"zz".repeat(16), shown)]}),
            &ana,
        ),
        (
            "too short",
            json!({"items": [view(&rid[..30], shown)]}),
            &ana,
        ),
        (
            "negative dwell",
            json!({"items": [{
                "request_id": rid, "post_id": shown.to_string(), "position": 0, "dwell_ms": -1,
                "watch_ms": null, "video_duration_ms": null, "completed": false
            }]}),
            &ana,
        ),
        (
            "over 100 items",
            json!({"items": vec![view(&rid, shown); 101]}),
            &ana,
        ),
    ];
    for (case, body, who) in &refused {
        let (status, answer) = post_views(&app, body, Some(&who.sid)).await;
        assert_eq!(status, 422, "{case}: {answer}");
        assert_eq!(answer["error"]["code"], "validation_failed", "{case}");
    }

    let (status, _) = post_views(&app, &json!({"items": [view(&rid, shown)]}), None).await;
    assert_eq!(status, 401, "a view report needs a session");
    let (status, _) = post_views(
        &app,
        &json!({"items": [view(&rid, shown)], "viewer_id": "1"}),
        Some(&ana.sid),
    )
    .await;
    assert_eq!(status, 400, "unknown fields are refused");

    let (status, answer) = post_views(
        &app,
        &json!({"items": [view(&rid.to_uppercase(), shown)]}),
        Some(&ana.sid),
    )
    .await;
    assert_eq!(status, 204, "{answer}");

    four_more_users(&app, 8);
    flush(&app.events).await;
    let viewed: Vec<i64> = totals(&app.db).await.iter().map(|t| t.4).collect();
    assert_eq!(
        viewed,
        vec![5],
        "only the accepted batch is counted: 1 view and 8 padding"
    );
}

/// Four more users each shown two chronological posts on home, so the hour's home
/// chronological cell has the 5 users a cell of the totals is written with, and `views` of
/// their eight posts viewed. The written counts are rounded down to a multiple of 5, so a test
/// pads its expected views to 9 with these: the cell then holds 5, and one view too many
/// would write 10.
fn four_more_users(app: &App, views: usize) {
    let others = ids();
    for k in 0..4 {
        let other = viewer(&others, false);
        let page = app.events.issue_request(&other, false);
        let posts = [app.seeds.next_id().unwrap(), app.seeds.next_id().unwrap()];
        let items: Vec<ImpressionItem> = posts
            .iter()
            .map(|p| ImpressionItem {
                post_id: *p,
                author_id: Id::from_i64(42),
                post_kind: PostKind::Photo,
                position: 0,
                score: None,
                features: None,
            })
            .collect();
        app.events.log_impressions(
            &other,
            &page,
            Surface::Home,
            FeedMode::Chronological,
            "chrono-1",
            &items,
        );
        let reports = posts
            .iter()
            .take(views.saturating_sub(2 * k).min(2))
            .map(|p| sn_events::ViewReport {
                request_id: page.request_id,
                post_id: *p,
                position: 0,
                dwell_ms: 10,
                watch_ms: None,
                video_duration_ms: None,
                completed: false,
            })
            .collect();
        app.events.record_views(&other, reports).unwrap();
    }
}

/// Logs `posts` as one chronological page for `who` and returns its request id in hex.
fn shown_page(app: &App, who: &User, posts: &[Id]) -> String {
    let req = app.events.issue_request(&who.current, false);
    let items: Vec<ImpressionItem> = posts
        .iter()
        .map(|p| ImpressionItem {
            post_id: *p,
            author_id: Id::from_i64(42),
            post_kind: PostKind::Photo,
            position: 0,
            score: None,
            features: None,
        })
        .collect();
    app.events.log_impressions(
        &who.current,
        &req,
        Surface::Home,
        FeedMode::Chronological,
        "chrono-1",
        &items,
    );
    hex(&req.request_id)
}

/// A post counts once per request id: a repeat, in the same batch or a later one, is answered
/// 204 and leaves no row and no hook call. The same post under another request id counts again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_counted_once_per_request() {
    let (_slot, db) = db!();
    let app = app(db);
    let calls: Arc<std::sync::Mutex<Vec<(Id, bool)>>> = Arc::default();
    let sink = calls.clone();
    app.events.set_on_view(Arc::new(move |post, completed| {
        sink.lock().unwrap().push((post, completed));
    }));
    let ana = seed(&app, "ana").await;
    let (p, q) = (app.seeds.next_id().unwrap(), app.seeds.next_id().unwrap());
    let first = shown_page(&app, &ana, &[p, q]);
    let second = shown_page(&app, &ana, &[p]);

    let batches = [
        json!({"items": [view(&first, p), view(&first, p), view(&first, q)]}),
        json!({"items": [view(&first, p)]}),
        json!({"items": [view(&first, q), view(&first, p)]}),
        json!({"items": [view(&second, p), view(&second, p)]}),
    ];
    for body in &batches {
        let (status, answer) = post_views(&app, body, Some(&ana.sid)).await;
        assert_eq!(status, 204, "{answer}");
    }
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(p, false), (q, false), (p, false)],
        "the hook is called once per request id and post"
    );
    four_more_users(&app, 6);
    flush(&app.events).await;
    let viewed: Vec<i64> = totals(&app.db).await.iter().map(|t| t.4).collect();
    assert_eq!(viewed, vec![5], "3 views and 6 padding");
}

/// `POST /events/views` admits 30 requests at once per session, then one every 2 s (1,800 an
/// hour), answering 429 with Retry-After past that. A client sending one batch every 10 s never
/// meets it; another session keeps its own budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn views_rate_limited() {
    let (_slot, db) = db!();
    let app = app(db);
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = app.seeds.next_id().unwrap();
    let rid = shown_page(&app, &ana, &[post]);
    let body = json!({"items": [view(&rid, post)]});
    for i in 0..30 {
        let (status, answer, _) = post_views_full(&app, &body, Some(&ana.sid)).await;
        assert_eq!(status, 204, "request {i}: {answer}");
    }
    let (status, answer, retry_after) = post_views_full(&app, &body, Some(&ana.sid)).await;
    assert_eq!(status, 429, "{answer}");
    assert_eq!(answer["error"]["code"], "rate_limited");
    let wait: u32 = retry_after.expect("Retry-After").parse().unwrap();
    assert!((1..=2).contains(&wait), "Retry-After {wait}");

    let bobs = shown_page(&app, &bob, &[post]);
    let (status, answer, _) =
        post_views_full(&app, &json!({"items": [view(&bobs, post)]}), Some(&bob.sid)).await;
    assert_eq!(status, 204, "{answer}");
}

/// A request id remembers at most 1,000 posts. A report naming a post shown past that cap
/// cannot be checked, so it is ignored and counted, and the rest of its batch is served as
/// usual; a post never shown under an id that is not full is still refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_beyond_post_cap_ignored() {
    let (_slot, db) = db!();
    let app = app(db);
    let calls: Arc<std::sync::Mutex<Vec<(Id, bool)>>> = Arc::default();
    let sink = calls.clone();
    app.events.set_on_view(Arc::new(move |post, completed| {
        sink.lock().unwrap().push((post, completed));
    }));
    let ana = seed(&app, "ana").await;
    let posts: Vec<Id> = (0..1_001).map(|_| app.seeds.next_id().unwrap()).collect();
    let rid = shown_page(&app, &ana, &posts);
    let (status, answer) = post_views(
        &app,
        &json!({"items": [view(&rid, posts[1_000]), view(&rid, posts[0])]}),
        Some(&ana.sid),
    )
    .await;
    assert_eq!(status, 204, "{answer}");
    assert_eq!(*calls.lock().unwrap(), vec![(posts[0], false)]);
    let rendered = app.metrics.render();
    assert!(
        rendered.contains("sn_events_views_ignored_total{reason=\"post_cap\"} 1"),
        "{rendered}"
    );

    let small = shown_page(&app, &ana, &posts[..2]);
    let (status, _) = post_views(
        &app,
        &json!({"items": [view(&small, posts[0]), view(&small, posts[5])]}),
        Some(&ana.sid),
    )
    .await;
    assert_eq!(status, 422, "an id below the cap knows what it showed");
}
