//! Removing your own content never depends on visibility: a comment is deleted by its author or
//! the post's author whatever blocks or follows say, and an unlike removes the caller's own like
//! row whatever the post's visibility. Visibility only decides between 403 and 404 for someone
//! who owns nothing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use serde_json::json;
use support::*;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, app(db).await)
    }};
}

async fn comment(app: &App, post: i64, who: &User, body: &str) -> Resp {
    post_json(
        app,
        &format!("/api/v1/posts/{post}/comments"),
        &json!({"body": body, "request_id": null}),
        who,
    )
    .await
}

async fn delete_comment(app: &App, comment: i64, who: &User) -> Resp {
    delete(app, &format!("/api/v1/comments/{comment}"), who).await
}

async fn live_comments(app: &App, post: i64) -> i64 {
    scalar_i64(
        app,
        &format!("SELECT count(*) FROM comments WHERE post_id = {post} AND state = 1"),
    )
    .await
}

/// Scenario a6: a block between the post's author and a commenter stops neither from
/// removing the comment; a third party gets 403 when it sees the comment and 404 when it does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn comment_delete_is_ownership_alone() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let dora = seed(&app, "dora").await;
    let post = published(&app, &ana).await;
    let c1 = comment(&app, post, &bob, "one").await.id();
    let c2 = comment(&app, post, &bob, "two").await.id();
    let missing = delete_comment(&app, 999_999_999, &carl).await;
    assert_eq!(missing.status, 404);
    let r = delete_comment(&app, c1, &carl).await;
    assert_eq!((r.status, r.code()), (403, "forbidden"), "{}", r.body);
    // Bob blocks dora: she cannot see his comment, so it does not exist for her.
    block(&app, &bob, &dora).await;
    let r = delete_comment(&app, c1, &dora).await;
    assert_eq!((r.status, &r.body), (404, &missing.body));
    let r = delete_comment(&app, post, &ana).await;
    assert_eq!((r.status, &r.body), (404, &missing.body));
    // Ana blocks bob: she still removes his comment from her post.
    block(&app, &ana, &bob).await;
    let r = delete_comment(&app, c1, &ana).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let listed = get(&app, &format!("/api/v1/posts/{post}/comments"), &carl).await;
    assert_eq!(listed.ids(), vec![c2]);
    // And bob, blocked by the post's author, still removes his own comment.
    let r = delete_comment(&app, c2, &bob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(live_comments(&app, post).await, 0);
    // A deleted comment, or a comment on a deleted post, is gone for its owners too.
    assert_eq!(delete_comment(&app, c2, &bob).await.status, 404);
    let other = published(&app, &carl).await;
    let c3 = comment(&app, other, &dora, "three").await.id();
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{other}"), &carl)
            .await
            .status,
        204
    );
    assert_eq!(
        (delete_comment(&app, c3, &dora).await.status),
        404,
        "a comment on a deleted post"
    );
}

/// Scenario a6: a user dropped by a private author, or blocked by an author,
/// still removes their own like; someone who cannot see a post and has no like on it learns
/// nothing about it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unlike_removes_your_own_like_whatever_the_visibility() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let eve = seed(&app, "eve").await;
    let finn = seed(&app, "finn").await;
    let privy = seed_with(
        &app,
        "privy",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    follow_row(&app, &eve, &privy).await;
    let pp = published(&app, &privy).await;
    let pa = published(&app, &ana).await;
    let like = |post: i64| format!("/api/v1/posts/{post}/like");
    for post in [pp, pa] {
        let r = put_json(&app, &like(post), &json!({"request_id": null}), &eve).await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            eve.id, privy.id
        ),
    )
    .await;
    block(&app, &ana, &eve).await;
    let mut rx = app.bus.subscribe();
    assert_eq!(delete(&app, &like(pp), &eve).await.status, 204);
    assert_eq!(delete(&app, &like(pa), &eve).await.status, 204);
    // Removing a like on a post the caller can no longer see is no engagement with it.
    let engaged: Vec<_> = events(&mut rx)
        .into_iter()
        .filter(|e| matches!(e, sn_core::SocialEvent::Engaged { .. }))
        .collect();
    assert!(engaged.is_empty(), "{engaged:?}");
    let rows = scalar_i64(
        &app,
        &format!("SELECT count(*) FROM likes WHERE user_id = {}", eve.id),
    )
    .await;
    assert_eq!(rows, 0, "eve's like rows left");
    // No like and no sight of the post: the answer of a missing post.
    let missing = delete(&app, &like(999_999_999), &finn).await;
    assert_eq!(missing.status, 404);
    for post in [pp, pa] {
        let r = delete(&app, &like(post), &eve).await;
        assert_eq!((r.status, &r.body), (404, &missing.body), "post {post}");
    }
    // A viewer who sees the post and has no like gets 204, as before.
    assert_eq!(delete(&app, &like(pa), &finn).await.status, 204);
}
