//! `GET /stream/counters` (DESIGN 4.5.2): counts of visible posts within 3 s of a change, the
//! caps of THREAT-MODEL T39, and the end of every stream at its lifetime and on shutdown.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::time::{Duration, Instant};

use axum::body::Body;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use support::*;
use tower::ServiceExt;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, app(db).await)
    }};
}

/// An open counter stream and the text read from it that no event used yet.
struct Stream {
    body: Body,
    buf: String,
}

/// What a stream sent: a counts event, a keepalive comment, or its end.
#[derive(Debug, PartialEq)]
enum Sent {
    Counts(Value),
    Keepalive,
    End,
}

fn stream_path(ids: &[i64]) -> String {
    let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
    format!("/api/v1/stream/counters?post_ids={}", ids.join(","))
}

/// Opens a stream; the answer when it is not 200.
async fn open(app: &App, path: &str, who: &User) -> Result<Stream, Resp> {
    let resp = app
        .router
        .clone()
        .oneshot(request("GET", path, None, Some(&who.sid)))
        .await
        .unwrap();
    if resp.status() != 200 {
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        return Err(Resp {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        });
    }
    assert_eq!(
        resp.headers()["content-type"].to_str().unwrap(),
        "text/event-stream"
    );
    Ok(Stream {
        body: resp.into_body(),
        buf: String::new(),
    })
}

impl Stream {
    /// The next thing the stream sends, or None when nothing came within `limit`.
    async fn next(&mut self, limit: Duration) -> Option<Sent> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..end + 2).collect();
                if block.starts_with(": keepalive") {
                    return Some(Sent::Keepalive);
                }
                let mut lines = block.lines();
                assert_eq!(lines.next(), Some("event: counts"), "{block:?}");
                let data = lines.next().unwrap().strip_prefix("data: ").unwrap();
                return Some(Sent::Counts(serde_json::from_str(data).unwrap()));
            }
            match tokio::time::timeout_at(deadline, self.body.frame()).await {
                Err(_) => return None,
                Ok(None) => return Some(Sent::End),
                Ok(Some(frame)) => {
                    if let Ok(data) = frame.unwrap().into_data() {
                        self.buf.push_str(std::str::from_utf8(&data).unwrap());
                    }
                }
            }
        }
    }

    /// The counts events of the next `window`.
    async fn counts_for(&mut self, window: Duration) -> Vec<Value> {
        let end = Instant::now() + window;
        let mut out = Vec::new();
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match self.next(left).await {
                Some(Sent::Counts(v)) => out.push(v),
                Some(Sent::Keepalive) => {}
                Some(Sent::End) | None => break,
            }
        }
        out
    }
}

fn counts(post: i64, likes: i64, comments: i64) -> Value {
    json!({"post_id": post.to_string(), "likes": likes, "comments": comments})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sse_counts_within_3s() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let mut s = open(&app, &stream_path(&[post]), &ana).await.unwrap();
    // The counts at connect come first.
    assert_eq!(
        s.next(Duration::from_secs(3)).await,
        Some(Sent::Counts(counts(post, 0, 0)))
    );
    let at = Instant::now();
    let r = put_json(
        &app,
        &format!("/api/v1/posts/{post}/like"),
        &json!({"request_id": null}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 204);
    assert_eq!(
        s.next(Duration::from_secs(3)).await,
        Some(Sent::Counts(counts(post, 1, 0)))
    );
    assert!(at.elapsed() <= Duration::from_secs(3), "{:?}", at.elapsed());
    let at = Instant::now();
    let r = post_json(
        &app,
        &format!("/api/v1/posts/{post}/comments"),
        &json!({"body": "hi", "request_id": null}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 201);
    assert_eq!(
        s.next(Duration::from_secs(3)).await,
        Some(Sent::Counts(counts(post, 1, 1)))
    );
    assert!(at.elapsed() <= Duration::from_secs(3), "{:?}", at.elapsed());
    // Nothing changed: nothing is sent.
    assert!(s.counts_for(Duration::from_millis(2500)).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sse_drops_invisible_ids() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let ana = seed(&app, "ana").await;
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let blocker = seed(&app, "blocker").await;
    let blocked = seed(&app, "blocked").await;
    let gone = seed(&app, "gone").await;
    let visible = published(&app, &ana).await;
    let hidden = [
        published(&app, &private).await,
        published(&app, &blocker).await,
        published(&app, &blocked).await,
        published(&app, &gone).await,
    ];
    let (_, r) = create_with(&app, &gone, "uploaded").await;
    let waiting = r.id();
    block(&app, &blocker, &viewer).await;
    block(&app, &viewer, &blocked).await;
    let likers = [&private, &blocker, &blocked, &gone];
    // Counts that would show if the rule failed: each author likes their own post.
    for (post, who) in hidden.iter().zip(likers) {
        let r = put_json(
            &app,
            &format!("/api/v1/posts/{post}/like"),
            &json!({"request_id": null}),
            who,
        )
        .await;
        assert_eq!(r.status, 204);
    }
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{}", hidden[3]), &gone)
            .await
            .status,
        204
    );
    let mut ids = vec![visible, waiting, 999_999_999];
    ids.extend(hidden);
    let mut s = open(&app, &stream_path(&ids), &viewer).await.unwrap();
    let first = s.counts_for(Duration::from_millis(500)).await;
    assert_eq!(first, vec![counts(visible, 0, 0)]);
    // Changes to the hidden posts after connect never come either.
    for (post, who) in hidden[..3].iter().zip(likers) {
        let r = post_json(
            &app,
            &format!("/api/v1/posts/{post}/comments"),
            &json!({"body": "mine", "request_id": null}),
            who,
        )
        .await;
        assert_eq!(r.status, 201);
    }
    let r = put_json(
        &app,
        &format!("/api/v1/posts/{visible}/like"),
        &json!({"request_id": null}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 204);
    let later = s.counts_for(Duration::from_millis(4500)).await;
    assert_eq!(later, vec![counts(visible, 1, 0)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sse_stream_cap() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let one = stream_path(&[post]);
    let mut open_streams = Vec::new();
    for _ in 0..3 {
        open_streams.push(open(&app, &one, &ana).await.unwrap());
    }
    // A session holds at most 3 streams.
    let refused = open(&app, &one, &ana).await.err().unwrap();
    assert_eq!(
        (refused.status, refused.body["error"]["code"].as_str()),
        (429, Some("rate_limited")),
        "{}",
        refused.body
    );
    assert!(refused.headers.contains_key("retry-after"));
    // A closed stream gives its place back.
    drop(open_streams.pop());
    let mut again = None;
    for _ in 0..50 {
        if let Ok(s) = open(&app, &one, &ana).await {
            again = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(again.is_some(), "the place came back");
    drop(again);
    drop(open_streams);
    // At most 50 ids; every id must be one; at least one.
    let fifty: Vec<i64> = (1..=50).collect();
    let fifty_one: Vec<i64> = (1..=51).collect();
    let mut ok = None;
    for _ in 0..50 {
        if let Ok(s) = open(&app, &stream_path(&fifty), &ana).await {
            ok = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ok.is_some(), "50 ids are accepted");
    drop(ok);
    for path in [
        stream_path(&fifty_one),
        "/api/v1/stream/counters".to_owned(),
        "/api/v1/stream/counters?post_ids=".to_owned(),
        "/api/v1/stream/counters?post_ids=1,abc".to_owned(),
        "/api/v1/stream/counters?post_ids=1,,2".to_owned(),
    ] {
        let r = open(&app, &path, &ana).await.err().unwrap();
        assert_eq!(
            (r.status, r.body["error"]["code"].as_str()),
            (422, Some("validation_failed")),
            "{path}"
        );
    }
}

/// Every stream ends at its lifetime and when the counter flusher is told to stop, and gives
/// its place back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_end_at_their_lifetime_and_on_shutdown() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let one = stream_path(&[post]);
    app.social.set_stream_timing(
        Duration::from_millis(100),
        Duration::from_millis(150),
        Duration::from_millis(800),
    );
    let at = Instant::now();
    let mut s = open(&app, &one, &ana).await.unwrap();
    let mut keepalives = 0;
    // Keepalives come every 150 ms, so the bound is on the whole read, not on each piece.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match s.next(left).await {
            Some(Sent::Keepalive) => keepalives += 1,
            Some(Sent::Counts(_)) => {}
            Some(Sent::End) => break,
            None => panic!("the stream outlived its lifetime"),
        }
    }
    assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
    assert!(keepalives >= 3, "{keepalives} keepalives");
    app.social.set_stream_timing(
        Duration::from_millis(100),
        Duration::from_secs(20),
        Duration::from_secs(600),
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(50), stopped);
    let mut streams = Vec::new();
    for _ in 0..3 {
        streams.push(open(&app, &one, &ana).await.unwrap());
    }
    stop.send(true).unwrap();
    for mut s in streams {
        let ended = loop {
            match s.next(Duration::from_secs(2)).await {
                Some(Sent::End) => break true,
                None => break false,
                Some(_) => {}
            }
        };
        assert!(ended, "a stream outlived the shutdown");
    }
    flusher.await.unwrap();
    // A stream opened after the stop ends at once.
    let mut late = open(&app, &one, &ana).await.unwrap();
    let mut ended = false;
    for _ in 0..3 {
        if late.next(Duration::from_secs(2)).await == Some(Sent::End) {
            ended = true;
            break;
        }
    }
    assert!(ended, "a stream opened after the stop");
}

/// Scenario L6: a client that never reads still loses its stream at the lifetime. A timer
/// independent of the body frees the session's place and marks the stream ended, so a later
/// read gets nothing more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_stream_ends_at_its_lifetime() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let one = stream_path(&[post]);
    app.social.set_stream_timing(
        Duration::from_millis(100),
        Duration::from_millis(100),
        Duration::from_millis(600),
    );
    let mut stalled = Vec::new();
    for _ in 0..3 {
        stalled.push(open(&app, &one, &ana).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let fresh = open(&app, &one, &ana).await;
    assert!(
        fresh.is_ok(),
        "the stalled streams kept their places: {:?}",
        fresh.err()
    );
    for mut s in stalled {
        assert_eq!(s.next(Duration::from_secs(1)).await, Some(Sent::End));
    }
}

/// Scenario a2: visibility is checked again while a stream is open. A post whose author the
/// viewer unfollowed (private), who blocked the viewer, who left, or that was deleted, sends
/// nothing after the next check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_drop_posts_that_stop_being_visible() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let ana = seed(&app, "ana").await;
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let blocker = seed(&app, "blocker").await;
    let leaver = seed(&app, "leaver").await;
    let deleter = seed(&app, "deleter").await;
    follow_row(&app, &viewer, &private).await;
    let visible = published(&app, &ana).await;
    let hidden = [
        published(&app, &private).await,
        published(&app, &blocker).await,
        published(&app, &leaver).await,
        published(&app, &deleter).await,
    ];
    app.social.set_stream_timing(
        Duration::from_millis(100),
        Duration::from_secs(20),
        Duration::from_secs(600),
    );
    app.social.set_stream_recheck(Duration::from_millis(300));
    let mut ids = vec![visible];
    ids.extend(hidden);
    let mut s = open(&app, &stream_path(&ids), &viewer).await.unwrap();
    assert_eq!(s.counts_for(Duration::from_millis(400)).await.len(), 5);
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            viewer.id, private.id
        ),
    )
    .await;
    block(&app, &blocker, &viewer).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", leaver.id),
    )
    .await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{}", hidden[3]), &deleter)
            .await
            .status,
        204
    );
    // Past the next check, the rows of a like on each post appear and the reconcile counts them.
    tokio::time::sleep(Duration::from_millis(700)).await;
    for post in hidden {
        exec(
            &app,
            &format!(
                "INSERT INTO likes (post_id, user_id) VALUES ({post}, {})",
                ana.id
            ),
        )
        .await;
    }
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    let r = put_json(
        &app,
        &format!("/api/v1/posts/{visible}/like"),
        &json!({"request_id": null}),
        &viewer,
    )
    .await;
    assert_eq!(r.status, 204);
    let later = s.counts_for(Duration::from_millis(1500)).await;
    assert_eq!(later, vec![counts(visible, 1, 0)]);
}

/// The 50 cap counts distinct ids; the raw list holds at most 200 entries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_id_cap_applies_after_repeats_are_removed() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let mut fifty: Vec<i64> = (1..=49).collect();
    fifty.push(post);
    let mut with_repeat = fifty.clone();
    with_repeat.push(post);
    let s = open(&app, &stream_path(&with_repeat), &ana).await;
    assert!(s.is_ok(), "50 distinct ids and a repeat: {:?}", s.err());
    drop(s);
    let s = open(&app, &stream_path(&[post; 200]), &ana).await;
    assert!(s.is_ok(), "200 entries of one id: {:?}", s.err());
    drop(s);
    for ids in [vec![post; 201], (1..=51).collect::<Vec<i64>>()] {
        let r = open(&app, &stream_path(&ids), &ana).await.err().unwrap();
        assert_eq!(
            (r.status, r.body["error"]["code"].as_str()),
            (422, Some("validation_failed")),
            "{} entries",
            ids.len()
        );
    }
}

/// `Social::end_streams` ends every open stream before it returns, so none sends anything
/// after it, and a stream opened after it ends without sending anything: the server calls it
/// before the HTTP drain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn end_streams_ends_every_stream_at_once() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let one = stream_path(&[post]);
    let mut streams = Vec::new();
    for _ in 0..2 {
        streams.push(open(&app, &one, &ana).await.unwrap());
    }
    let mut read = open(&app, &one, &ana).await.unwrap();
    assert!(matches!(
        read.next(Duration::from_secs(2)).await,
        Some(Sent::Counts(_))
    ));
    streams.push(read);
    app.social.end_streams();
    for mut s in streams {
        assert_eq!(s.next(Duration::from_millis(100)).await, Some(Sent::End));
    }
    // The ended streams gave their places back: a whole session's worth opens, and ends.
    for _ in 0..3 {
        let mut late = open(&app, &one, &ana).await.unwrap();
        assert_eq!(late.next(Duration::from_millis(100)).await, Some(Sent::End));
    }
}

/// Scenario n7b: the flusher's stop calls `end_streams` and then runs the last flush, which
/// here waits on a locked counter row and so holds the flush gate. A stream ends within 100 ms
/// of the stop whatever it is doing: idle with its counts cached, inside a tick that reloads
/// evicted counts and waits for that gate, or never read before the stop.
async fn a_stream_ends_within_100_ms_of_the_stop(variant: &str) {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let reloads = variant == "ticks reload";
    app.social
        .set_counts_capacity(if reloads { 0 } else { 10_000 });
    app.social.set_stream_timing(
        Duration::from_millis(20),
        Duration::from_secs(20),
        Duration::from_secs(600),
    );
    let mut s = open(&app, &stream_path(&[post]), &ana).await.unwrap();
    if variant != "never read" {
        let _ = s.counts_for(Duration::from_millis(300)).await;
    }
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_secs(3600), stopped);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let like = format!("/api/v1/posts/{post}/like");
    assert_eq!(
        put_json(&app, &like, &json!({"request_id": null}), &bob)
            .await
            .status,
        204
    );
    app.social.set_last_flush_limit(Duration::from_millis(300));
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
        .bind(post)
        .execute(&mut *locker)
        .await
        .unwrap();
    let t0 = Instant::now();
    stop.send(true).unwrap();
    let mut ended = None;
    while t0.elapsed() < Duration::from_secs(3) {
        match s.next(Duration::from_secs(3)).await {
            Some(Sent::End) => {
                ended = Some(t0.elapsed());
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    let joined = tokio::time::timeout(Duration::from_secs(5), flusher).await;
    locker.rollback().await.unwrap();
    eprintln!("STREAM END {variant}: {ended:?} after the stop");
    let ended = ended.unwrap_or_else(|| panic!("{variant}: the stream did not end within 3 s"));
    assert!(
        ended < Duration::from_millis(100),
        "{variant}: the stream ended {ended:?} after the stop"
    );
    assert!(joined.is_ok(), "{variant}: the flusher did not join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_stream_ends_within_100_ms_of_the_stop() {
    a_stream_ends_within_100_ms_of_the_stop("idle").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_waiting_on_the_flush_gate_ends_within_100_ms_of_the_stop() {
    a_stream_ends_within_100_ms_of_the_stop("ticks reload").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_never_read_ends_within_100_ms_of_the_stop() {
    a_stream_ends_within_100_ms_of_the_stop("never read").await;
}
