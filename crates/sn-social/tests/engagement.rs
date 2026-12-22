//! The engagement tests, and the bar around them: counters written behind and
//! rebuilt after a crash, likes, comments, not interested, shares, their engagements and
//! notifications, the counter stream, and 404 for every post the viewer may not see.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::time::{Duration, Instant};

use sn_core::Id;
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

/// Waits until `check` holds, at most `limit`.
async fn until<F, Fut>(limit: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    while start.elapsed() < limit {
        if check().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counter_write_behind_flush() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = Id::from_i64(published(&app, &ana).await);
    app.social.record_view(post, true);
    app.social.record_view(post, false);
    // Counted at once in memory, not yet written.
    let c = counts_of(&app, post).await;
    assert_eq!((c.views, c.completions), (2, 1));
    assert_eq!(counter_row(&app, post).await, (0, 0, 0, 0));
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(50), stopped);
    assert!(
        until(Duration::from_secs(5), || async {
            counter_row(&app, post).await == (0, 0, 2, 1)
        })
        .await,
        "the flusher wrote {:?}",
        counter_row(&app, post).await
    );
    // Written once: the memory no longer adds what the table holds.
    let c = counts_of(&app, post).await;
    assert_eq!((c.views, c.completions), (2, 1));
    // A delta left when the stop comes is written by the last flush.
    app.social.record_view(post, false);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), flusher)
        .await
        .expect("the flusher stops on shutdown")
        .unwrap();
    assert_eq!(counter_row(&app, post).await, (0, 0, 3, 1));
    assert_eq!(counts_of(&app, post).await.views, 3);
}

/// A like or comment committed whose counter delta was lost with the process is counted again
/// by `counters.reconcile`, which recomputes from the rows (DESIGN 4.11).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counters_survive_a_crash_through_reconcile() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    // The rows a crashed process committed, whose deltas never reached post_counters.
    exec(
        &app,
        &format!(
            "INSERT INTO likes (post_id, user_id) VALUES ({post}, {}), ({post}, {}); \
             INSERT INTO comments (id, post_id, author_id, body) VALUES (1, {post}, {}, 'hi'); \
             INSERT INTO comments (id, post_id, author_id, body, state) VALUES (2, {post}, {}, 'gone', 3);",
            ana.id, bob.id, bob.id, bob.id
        ),
    )
    .await;
    let post = Id::from_i64(post);
    assert_eq!(counter_row(&app, post).await, (0, 0, 0, 0));
    run_handler(&app, "counters.reconcile", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(counter_row(&app, post).await, (2, 1, 0, 0));
    let c = counts_of(&app, post).await;
    assert_eq!((c.likes, c.comments), (2, 1));
    // A second run changes nothing.
    run_handler(&app, "counters.reconcile", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(counter_row(&app, post).await, (2, 1, 0, 0));
    assert!(
        sn_social::Social::periodic()
            .iter()
            .any(|p| p.kind == "counters.reconcile" && p.every == Duration::from_secs(86_400)),
        "counters.reconcile runs daily"
    );
}

/// Stored counts that drifted from the rows, both ways, are set back to the rows' count less
/// the deltas memory still holds, and a reader then sees the true value.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counters_reconcile_fixes_drift() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let drifted = published(&app, &ana).await;
    let low = published(&app, &ana).await;
    // Bob's like is committed with its delta still in memory.
    assert_eq!(like(&app, drifted, &bob).await.status, 204);
    exec(
        &app,
        &format!(
            "INSERT INTO likes (post_id, user_id) VALUES ({drifted}, {carl}); \
             INSERT INTO comments (id, post_id, author_id, body) VALUES (11, {drifted}, {carl}, 'a'); \
             INSERT INTO comments (id, post_id, author_id, body, state) VALUES (12, {drifted}, {carl}, 'b', 2); \
             INSERT INTO likes (post_id, user_id) VALUES ({low}, {carl}), ({low}, {bob}); \
             UPDATE post_counters SET like_count = 7, comment_count = 9 WHERE post_id = {drifted}; \
             UPDATE post_counters SET like_count = 0, comment_count = 0 WHERE post_id = {low};",
            carl = carl.id,
            bob = bob.id
        ),
    )
    .await;
    run_handler(&app, "counters.reconcile", serde_json::json!({}))
        .await
        .unwrap();
    // Two like rows, one of them still owed by memory; one visible comment.
    assert_eq!(counter_row(&app, Id::from_i64(drifted)).await, (1, 1, 0, 0));
    let c = counts_of(&app, Id::from_i64(drifted)).await;
    assert_eq!((c.likes, c.comments), (2, 1));
    assert_eq!(counter_row(&app, Id::from_i64(low)).await, (2, 0, 0, 0));
}

fn like_path(post: impl std::fmt::Display) -> String {
    format!("/api/v1/posts/{post}/like")
}

async fn like(app: &App, post: impl std::fmt::Display, who: &User) -> Resp {
    put_json(
        app,
        &like_path(post),
        &serde_json::json!({"request_id": null}),
        who,
    )
    .await
}

async fn unlike(app: &App, post: impl std::fmt::Display, who: &User) -> Resp {
    delete(app, &like_path(post), who).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn like_idempotent() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let mut rx = app.bus.subscribe();
    for _ in 0..2 {
        let r = like(&app, post, &bob).await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    let likes = format!("SELECT count(*) FROM likes WHERE post_id = {post}");
    assert_eq!(scalar_i64(&app, &likes).await, 1);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.likes, 1);
    let r = get(&app, &format!("/api/v1/posts/{post}"), &bob).await;
    assert_eq!(
        (
            r.body["counts"]["likes"].as_i64(),
            r.body["liked"].as_bool()
        ),
        (Some(1), Some(true)),
        "{}",
        r.body
    );
    // One engagement for the one change.
    let liked: Vec<_> = events(&mut rx)
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                sn_core::SocialEvent::Engaged {
                    kind: sn_core::EngagementKind::Like,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(liked.len(), 1, "{liked:?}");
    for _ in 0..2 {
        let r = unlike(&app, post, &bob).await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    assert_eq!(scalar_i64(&app, &likes).await, 0);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.likes, 0);
    let unliked = events(&mut rx)
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                sn_core::SocialEvent::Engaged {
                    kind: sn_core::EngagementKind::Unlike,
                    ..
                }
            )
        })
        .count();
    assert_eq!(unliked, 1);
    // 16 likes at once by one user count once.
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let (router, sid) = (app.router.clone(), bob.sid.clone());
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                request(
                    "PUT",
                    &like_path(post),
                    Some(&serde_json::json!({"request_id": null})),
                    Some(&sid),
                ),
            )
            .await
            .status
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), 204);
    }
    assert_eq!(scalar_i64(&app, &likes).await, 1);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.likes, 1);
}

/// A stored count that drifted below its rows never goes negative, in memory or in the table.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counters_never_go_negative() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    // A like whose delta was lost: the row exists and the stored count says 0.
    exec(
        &app,
        &format!(
            "INSERT INTO likes (post_id, user_id) VALUES ({post}, {})",
            bob.id
        ),
    )
    .await;
    let r = unlike(&app, post, &bob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.likes, 0);
    let r = get(&app, &format!("/api/v1/posts/{post}"), &bob).await;
    assert_eq!(r.body["counts"]["likes"], 0, "{}", r.body);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(20), stopped);
    stop.send(true).unwrap();
    flusher.await.unwrap();
    assert_eq!(counter_row(&app, Id::from_i64(post)).await, (0, 0, 0, 0));
}

/// A reconcile that runs while a like's delta waits in memory counts it once: the table takes
/// the rows less the delta, and the flush adds the delta.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconcile_counts_pending_likes_once() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let post = published(&app, &ana).await;
    let id = Id::from_i64(post);
    assert_eq!(like(&app, post, &bob).await.status, 204);
    assert_eq!(like(&app, post, &carl).await.status, 204);
    run_handler(&app, "counters.reconcile", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(counts_of(&app, id).await.likes, 2);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(20), stopped);
    stop.send(true).unwrap();
    flusher.await.unwrap();
    assert_eq!(counter_row(&app, id).await.0, 2);
    assert_eq!(counts_of(&app, id).await.likes, 2);
    // Likes racing reconciles and flushes still end equal to the rows.
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(5), stopped);
    let mut users = Vec::new();
    for i in 0..12 {
        users.push(seed(&app, &format!("user{i}")).await);
    }
    let mut tasks = Vec::new();
    for u in users {
        let (router, sid) = (app.router.clone(), u.sid.clone());
        tasks.push(tokio::spawn(async move {
            for _ in 0..3 {
                let body = serde_json::json!({"request_id": null});
                assert_eq!(
                    send(
                        &router,
                        request("PUT", &like_path(post), Some(&body), Some(&sid))
                    )
                    .await
                    .status,
                    204
                );
                assert_eq!(
                    send(
                        &router,
                        request("DELETE", &like_path(post), None, Some(&sid))
                    )
                    .await
                    .status,
                    204
                );
            }
            assert_eq!(
                send(
                    &router,
                    request(
                        "PUT",
                        &like_path(post),
                        Some(&serde_json::json!({"request_id": null})),
                        Some(&sid)
                    )
                )
                .await
                .status,
                204
            );
        }));
    }
    for _ in 0..5 {
        run_handler(&app, "counters.reconcile", serde_json::json!({}))
            .await
            .unwrap();
    }
    for t in tasks {
        t.await.unwrap();
    }
    stop.send(true).unwrap();
    flusher.await.unwrap();
    assert_eq!(counter_row(&app, id).await.0, 14);
    assert_eq!(counts_of(&app, id).await.likes, 14);
}

/// An engagement's viewer, post, author and request id.
type Engagement = (Id, Option<Id>, Id, Option<[u8; 16]>);

fn engaged(evs: &[sn_core::SocialEvent], kind: sn_core::EngagementKind) -> Vec<Engagement> {
    evs.iter()
        .filter_map(|e| match e {
            sn_core::SocialEvent::Engaged {
                viewer_id,
                post_id,
                author_id,
                kind: k,
                request_id,
            } if *k == kind => Some((*viewer_id, *post_id, *author_id, *request_id)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn share_is_engagement() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cleo = seed_with(
        &app,
        "cleo",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let post = published(&app, &ana).await;
    let hidden = published(&app, &cleo).await;
    let mut rx = app.bus.subscribe();
    let body = serde_json::json!({"request_id": null});
    for _ in 0..2 {
        let r = post_json(&app, &format!("/api/v1/posts/{post}/share"), &body, &bob).await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    // Every share is an engagement of kind share, about the post and its author.
    let shares = engaged(&events(&mut rx), sn_core::EngagementKind::Share);
    let one = (bob.id(), Some(Id::from_i64(post)), ana.id(), None);
    assert_eq!(shares, vec![one, one]);
    // A post the viewer may not see answers 404 and records nothing.
    let r = post_json(&app, &format!("/api/v1/posts/{hidden}/share"), &body, &bob).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    assert!(events(&mut rx).is_empty());
}

/// Not interested is stored once, is an engagement, changes the viewer's hidden set, and leaves
/// the post out of the viewer's home feed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn not_interested_is_engagement() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let post = published(&app, &ana).await;
    let mut rx = app.bus.subscribe();
    let body = serde_json::json!({"request_id": null});
    for _ in 0..2 {
        let r = post_json(
            &app,
            &format!("/api/v1/posts/{post}/not-interested"),
            &body,
            &bob,
        )
        .await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    let evs = events(&mut rx);
    assert_eq!(
        engaged(&evs, sn_core::EngagementKind::NotInterested),
        vec![(bob.id(), Some(Id::from_i64(post)), ana.id(), None)]
    );
    let hidden = evs
        .iter()
        .filter(|e| matches!(e, sn_core::SocialEvent::HiddenChanged { user_id } if *user_id == bob.id()))
        .count();
    assert_eq!(hidden, 1);
    assert!(
        app.social
            .not_interested(bob.id())
            .await
            .unwrap()
            .contains(u64::try_from(post).unwrap())
    );
    let r = home(&app, &bob, 20, None).await;
    assert!(r.ids().is_empty(), "{}", r.body);
}

async fn comment(app: &App, post: impl std::fmt::Display, who: &User, body: &str) -> Resp {
    post_json(
        app,
        &format!("/api/v1/posts/{post}/comments"),
        &serde_json::json!({"body": body, "request_id": null}),
        who,
    )
    .await
}

async fn comments(app: &App, post: impl std::fmt::Display, who: &User) -> Resp {
    get(app, &format!("/api/v1/posts/{post}/comments"), who).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comment_delete_by_post_author() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let post = published(&app, &ana).await;
    let r = comment(&app, post, &bob, "nice photo").await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["body"], "nice photo");
    assert_eq!(r.body["post_id"], post.to_string());
    assert_eq!(r.body["author"]["username"], "bob");
    assert!(r.body["created_at"].is_string(), "{}", r.body);
    let first = r.id();
    let second = comment(&app, post, &bob, "second").await.id();
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.comments, 2);
    // Someone who can see the comment but wrote neither it nor the post: 403.
    let r = delete(&app, &format!("/api/v1/comments/{first}"), &carl).await;
    assert_eq!((r.status, r.code()), (403, "forbidden"), "{}", r.body);
    // The post's author deletes another user's comment.
    let r = delete(&app, &format!("/api/v1/comments/{first}"), &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    // The comment's author deletes their own.
    let r = delete(&app, &format!("/api/v1/comments/{second}"), &bob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    // Gone: 404 for everyone, out of the list, out of the count, its notification removed.
    for who in [&ana, &bob, &carl] {
        let r = delete(&app, &format!("/api/v1/comments/{first}"), who).await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    }
    let r = comments(&app, post, &carl).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.ids().is_empty(), "{}", r.body);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.comments, 0);
    let notes = format!("SELECT count(*) FROM notifications WHERE kind = 2 AND post_id = {post}");
    assert_eq!(scalar_i64(&app, &notes).await, 0);
    let r = delete(&app, "/api/v1/comments/42", &ana).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    let r = delete(&app, "/api/v1/comments/x1", &ana).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
}

/// Every engagement route answers a post the viewer may not see exactly as a missing one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comment_on_invisible_post_404() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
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
    let away = seed(&app, "away").await;
    let private_post = published(&app, &private).await;
    let blocker_post = published(&app, &blocker).await;
    let blocked_post = published(&app, &blocked).await;
    let deleted_post = published(&app, &gone).await;
    let away_post = published(&app, &away).await;
    // Its author is pending deletion from here on.
    exec(
        &app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", away.id),
    )
    .await;
    let (_, r) = create_with(&app, &gone, "uploaded").await;
    let waiting_post = r.id();
    // A story that expired.
    let story = published(&app, &gone).await;
    exec(
        &app,
        &format!(
            "UPDATE posts SET kind = 4, expires_at = now() - interval '1 minute' WHERE id = {story}"
        ),
    )
    .await;
    block(&app, &blocker, &viewer).await;
    block(&app, &viewer, &blocked).await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{deleted_post}"), &gone)
            .await
            .status,
        204
    );
    // Rows that would show through if the rule failed: the authors' own likes and comments.
    for (post, who) in [
        (private_post, &private),
        (blocker_post, &blocker),
        (blocked_post, &blocked),
    ] {
        assert_eq!(like(&app, post, who).await.status, 204);
        assert_eq!(comment(&app, post, who, "mine").await.status, 201);
    }
    let missing = 999_999_999_i64;
    let expected = {
        let r = comment(&app, missing, &viewer, "hello").await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
        r.body
    };
    let body = serde_json::json!({"request_id": null});
    let mut rx = app.bus.subscribe();
    for post in [
        private_post,
        blocker_post,
        blocked_post,
        deleted_post,
        away_post,
        waiting_post,
        story,
        missing,
    ] {
        let p = |tail: &str| format!("/api/v1/posts/{post}/{tail}");
        let answers = [
            comment(&app, post, &viewer, "hello").await,
            comments(&app, post, &viewer).await,
            like(&app, post, &viewer).await,
            unlike(&app, post, &viewer).await,
            post_json(&app, &p("not-interested"), &body, &viewer).await,
            post_json(&app, &p("share"), &body, &viewer).await,
        ];
        for r in answers {
            assert_eq!((r.status, &r.body), (404, &expected), "post {post}");
        }
    }
    assert!(
        events(&mut rx).is_empty(),
        "no engagement with a hidden post"
    );
    // The comments on hidden posts cannot be deleted by the viewer either, and look missing.
    let theirs: i64 = scalar_i64(
        &app,
        &format!("SELECT id FROM comments WHERE post_id = {private_post}"),
    )
    .await;
    let r = delete(&app, &format!("/api/v1/comments/{theirs}"), &viewer).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    // Nothing was written for the viewer.
    let rows = format!(
        "SELECT (SELECT count(*) FROM likes WHERE user_id = {v}) + (SELECT count(*) FROM comments WHERE author_id = {v}) \
         + (SELECT count(*) FROM not_interested WHERE user_id = {v})",
        v = viewer.id
    );
    assert_eq!(scalar_i64(&app, &rows).await, 0);
    // The waiting post's author may not engage with it either: nothing is published yet.
    assert_eq!(like(&app, waiting_post, &gone).await.status, 404);
    // A follower of the private account sees it, a non-id path is a missing post.
    follow_row(&app, &viewer, &private).await;
    assert_eq!(comment(&app, private_post, &viewer, "hi").await.status, 201);
    let r = like(&app, "abc", &viewer).await;
    assert_eq!((r.status, &r.body), (404, &expected));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notification_on_like_comment() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let notes = |kind: i16| {
        format!(
            "SELECT count(*) FROM notifications WHERE user_id = {} AND actor_id = {} AND kind = {kind} AND post_id = {post}",
            ana.id, bob.id
        )
    };
    assert_eq!(like(&app, post, &bob).await.status, 204);
    assert_eq!(scalar_i64(&app, &notes(1)).await, 1);
    // A like, unlike and like again within 24 hours notifies once.
    assert_eq!(unlike(&app, post, &bob).await.status, 204);
    assert_eq!(like(&app, post, &bob).await.status, 204);
    assert_eq!(scalar_i64(&app, &notes(1)).await, 1);
    let c = comment(&app, post, &bob, "lovely").await;
    assert_eq!(c.status, 201, "{}", c.body);
    assert_eq!(scalar_i64(&app, &notes(2)).await, 1);
    let with_comment = format!(
        "SELECT count(*) FROM notifications WHERE kind = 2 AND comment_id = {}",
        c.id()
    );
    assert_eq!(scalar_i64(&app, &with_comment).await, 1);
    // Each comment notifies.
    assert_eq!(comment(&app, post, &bob, "again").await.status, 201);
    assert_eq!(scalar_i64(&app, &notes(2)).await, 2);
    // The author's own like and comment notify no one.
    assert_eq!(like(&app, post, &ana).await.status, 204);
    assert_eq!(comment(&app, post, &ana, "thanks").await.status, 201);
    let own = format!(
        "SELECT count(*) FROM notifications WHERE actor_id = {}",
        ana.id
    );
    assert_eq!(scalar_i64(&app, &own).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engaged_carries_request_id() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let mut rx = app.bus.subscribe();
    let hex = "00112233445566778899AABBCCDDeeff";
    let bytes: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];
    let body = serde_json::json!({"request_id": hex});
    let p = |tail: &str| format!("/api/v1/posts/{post}/{tail}");
    assert_eq!(put_json(&app, &p("like"), &body, &bob).await.status, 204);
    let c = post_json(
        &app,
        &p("comments"),
        &serde_json::json!({"body": "hey", "request_id": hex}),
        &bob,
    )
    .await;
    assert_eq!(c.status, 201, "{}", c.body);
    assert_eq!(post_json(&app, &p("share"), &body, &bob).await.status, 204);
    assert_eq!(
        post_json(&app, &p("not-interested"), &body, &bob)
            .await
            .status,
        204
    );
    assert_eq!(unlike(&app, post, &bob).await.status, 204);
    let evs = events(&mut rx);
    let with = (bob.id(), Some(Id::from_i64(post)), ana.id(), Some(bytes));
    for kind in [
        sn_core::EngagementKind::Like,
        sn_core::EngagementKind::Comment,
        sn_core::EngagementKind::Share,
        sn_core::EngagementKind::NotInterested,
    ] {
        assert_eq!(engaged(&evs, kind), vec![with], "{kind:?}");
    }
    // An unlike comes from no page: it carries none.
    assert_eq!(
        engaged(&evs, sn_core::EngagementKind::Unlike),
        vec![(bob.id(), Some(Id::from_i64(post)), ana.id(), None)]
    );
    // A null request id is carried as none; a malformed one is refused before anything is done.
    let carl = seed(&app, "carl").await;
    assert_eq!(like(&app, post, &carl).await.status, 204);
    assert_eq!(
        engaged(&events(&mut rx), sn_core::EngagementKind::Like),
        vec![(carl.id(), Some(Id::from_i64(post)), ana.id(), None)]
    );
    for bad in [
        serde_json::json!("abc"),
        serde_json::json!("00112233445566778899aabbccddeefg"),
        serde_json::json!(7),
    ] {
        let r = post_json(
            &app,
            &p("share"),
            &serde_json::json!({"request_id": bad}),
            &carl,
        )
        .await;
        assert_eq!(r.status / 100, 4, "{}", r.body);
        assert_ne!(r.status, 404, "{}", r.body);
    }
    // The field is required: a body without it is refused.
    let r = post_json(&app, &p("share"), &serde_json::json!({}), &carl).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(events(&mut rx).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comment_text_limits() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    let longest = "é".repeat(2200);
    let r = comment(&app, post, &ana, &longest).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["body"], longest.as_str());
    for bad in ["", "   \n\t ", "nul\u{0}here", &"x".repeat(2201)] {
        let r = comment(&app, post, &ana, bad).await;
        assert_eq!(
            (r.status, r.code()),
            (422, "validation_failed"),
            "{bad:?}: {}",
            r.body
        );
    }
    // Line breaks are text.
    assert_eq!(comment(&app, post, &ana, "two\nlines").await.status, 201);
    let r = post_json(
        &app,
        &format!("/api/v1/posts/{post}/comments"),
        &serde_json::json!({"body": "x"}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.comments, 2);
}

/// The list is oldest first in pages, and leaves out comments of users in a block with the
/// viewer and of authors no longer active.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comments_page_and_hide_blocked_authors() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let dora = seed(&app, "dora").await;
    let post = published(&app, &ana).await;
    let mut ids = Vec::new();
    for i in 0..5 {
        ids.push(comment(&app, post, &bob, &format!("b{i}")).await.id());
    }
    let carls = comment(&app, post, &carl, "from carl").await.id();
    let doras = comment(&app, post, &dora, "from dora").await.id();
    let r = get(
        &app,
        &format!("/api/v1/posts/{post}/comments?limit=2"),
        &ana,
    )
    .await;
    assert_eq!(r.ids(), ids[..2].to_vec(), "{}", r.body);
    let mut seen = r.ids();
    let mut cursor = r.cursor();
    while let Some(c) = cursor {
        let r = get(
            &app,
            &format!("/api/v1/posts/{post}/comments?limit=2&cursor={c}"),
            &ana,
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        seen.extend(r.ids());
        cursor = r.cursor();
    }
    let mut all = ids.clone();
    all.extend([carls, doras]);
    assert_eq!(seen, all);
    // Carl blocks bob and dora is pending deletion: bob sees neither comment, ana only carl.s.
    block(&app, &carl, &bob).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", dora.id),
    )
    .await;
    let r = comments(&app, post, &bob).await;
    assert_eq!(r.ids(), ids, "{}", r.body);
    let r = comments(&app, post, &ana).await;
    assert_eq!(r.ids(), [ids.clone(), vec![carls]].concat(), "{}", r.body);
    // Bob cannot delete carl's comment, which he cannot see: 404, not 403.
    let r = delete(&app, &format!("/api/v1/comments/{carls}"), &bob).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    for bad in ["cursor=x", "limit=-1"] {
        let r = get(&app, &format!("/api/v1/posts/{post}/comments?{bad}"), &ana).await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
}

/// Likes, unlikes, shares and not interested marks spend the `like` rule; comments the
/// `comment` rule (DESIGN 4.12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engagement_rate_limits() {
    let slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &real_rules()).await;
    let _slot = slot;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    for i in 0..20 {
        let r = comment(&app, post, &bob, &format!("c{i}")).await;
        assert_eq!(r.status, 201, "comment {i}: {}", r.body);
    }
    let r = comment(&app, post, &bob, "one more").await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    for i in 0..60 {
        let r = if i % 2 == 0 {
            like(&app, post, &bob).await
        } else {
            unlike(&app, post, &bob).await
        };
        assert_eq!(r.status, 204, "like {i}: {}", r.body);
    }
    let r = post_json(
        &app,
        &format!("/api/v1/posts/{post}/share"),
        &serde_json::json!({"request_id": null}),
        &bob,
    )
    .await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"comment\"}"),
        1
    );
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"like\"}"),
        1
    );
}

/// A request id is exactly 32 ASCII hex digits, either case: a sign, a prefix or a dash is 422
/// and emits nothing, as a `+f` spelling showed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_id_is_exactly_32_hex_digits() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let mut rx = app.bus.subscribe();
    for rid in [
        "+f+f+f+f+f+f+f+f+f+f+f+f+f+f+f+f",
        // One leading sign and 31 digits: 32 characters that a radix parse alone would take.
        "+0112233445566778899aabbccddeeff",
        "+0+0+0+0+0+0+0+0+0+0+0+0+0+0+0+0",
        "-1-1-1-1-1-1-1-1-1-1-1-1-1-1-1-1",
        "0x112233445566778899aabbccddeeff",
        "00112233-4455-6677-8899-aabbccdd",
        "00112233445566778899aabbccddeeg0",
        " 0112233445566778899aabbccddeeff",
    ] {
        let body = serde_json::json!({"request_id": rid});
        let r = put_json(&app, &like_path(post), &body, &bob).await;
        assert_eq!((r.status, r.code()), (422, "validation_failed"), "{rid:?}");
        let r = post_json(&app, &format!("/api/v1/posts/{post}/share"), &body, &bob).await;
        assert_eq!((r.status, r.code()), (422, "validation_failed"), "{rid:?}");
    }
    assert!(events(&mut rx).is_empty());
    let body = serde_json::json!({"request_id": "00112233445566778899AABBCCDDEEFF"});
    assert_eq!(
        put_json(&app, &like_path(post), &body, &bob).await.status,
        204
    );
}

/// The rate rules of the routes `engagement_rate_limits` leaves out (DESIGN 4.12): not
/// interested spends `like` (burst 60), the comment list and the stream spend `graph_read`
/// (burst 120), and a comment delete spends `post_delete` (burst 20).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_other_engagement_routes_keep_their_rate_rules() {
    let slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &real_rules()).await;
    let _slot = slot;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let dora = seed(&app, "dora").await;
    let post = published(&app, &ana).await;
    let limited = |r: &Resp| {
        (
            r.status,
            r.code().to_owned(),
            r.body["error"]["extra"]["limit"].clone(),
        )
    };
    let rate = (429, "rate_limited".to_owned(), serde_json::json!("rate"));
    let marked = format!("/api/v1/posts/{post}/not-interested");
    let null = serde_json::json!({"request_id": null});
    for i in 0..60 {
        let r = post_json(&app, &marked, &null, &bob).await;
        assert_eq!(r.status, 204, "not interested {i}: {}", r.body);
    }
    let r = post_json(&app, &marked, &null, &bob).await;
    assert_eq!(limited(&r), rate, "not interested");
    let listed = format!("/api/v1/posts/{post}/comments");
    for i in 0..120 {
        let r = get(&app, &listed, &carl).await;
        assert_eq!(r.status, 200, "comment list {i}: {}", r.body);
    }
    let r = get(&app, &listed, &carl).await;
    assert_eq!(limited(&r), rate, "comment list");
    // The status alone: an open stream would never end its body.
    let stream = app
        .router
        .clone()
        .oneshot(request(
            "GET",
            &format!("/api/v1/stream/counters?post_ids={post}"),
            None,
            Some(&carl.sid),
        ))
        .await
        .unwrap();
    assert_eq!(stream.status(), 429, "stream");
    for i in 0..20 {
        let r = delete(&app, "/api/v1/comments/42", &dora).await;
        assert_eq!(r.status, 404, "comment delete {i}: {}", r.body);
    }
    let r = delete(&app, "/api/v1/comments/42", &dora).await;
    assert_eq!(limited(&r), rate, "comment delete");
}
