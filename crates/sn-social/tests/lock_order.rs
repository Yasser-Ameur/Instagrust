//! The lock orders of DECISIONS Revision 35, pinned one by one: each writer that locks several
//! rows of a table locks them in ascending key order, and each moderation hook takes the
//! owner's `users` row before the content. Each test holds one row from another session, lets
//! the writer come to wait on it, and looks at which of the other rows the writer already holds.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::future::Future;

use serde_json::json;
use sn_core::Id;
use sn_social::TargetType;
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

/// Holds the row `held` of `table` (key column `key`) `FOR UPDATE` from another session, runs
/// `writer` until it waits on a lock, then answers which of `others` the writer had not locked
/// yet, each probed with `FOR UPDATE NOWAIT`. The hold then ends and the writer finishes.
async fn unlocked_while_waiting<F>(
    app: &App,
    table: &str,
    key: &str,
    held: i64,
    others: &[i64],
    writer: F,
) -> Vec<i64>
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM {table} WHERE {key} = $1 FOR UPDATE"
    )))
    .bind(held)
    .execute(&mut *hold)
    .await
    .unwrap();
    let running = tokio::spawn(writer);
    until_lock_wait(app).await;
    let mut free = Vec::new();
    for id in others {
        let mut probe = app.db.owner.begin().await.unwrap();
        let taken = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT 1 FROM {table} WHERE {key} = $1 FOR UPDATE NOWAIT"
        )))
        .bind(*id)
        .execute(&mut *probe)
        .await
        .is_err();
        probe.rollback().await.unwrap();
        if !taken {
            free.push(*id);
        }
    }
    hold.commit().await.unwrap();
    running.await.unwrap();
    free
}

async fn like(app: &App, post: i64, who: &User) {
    let r = put_json(
        app,
        &format!("/api/v1/posts/{post}/like"),
        &json!({"request_id": null}),
        who,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

async fn comment(app: &App, post: i64, who: &User) -> i64 {
    let r = post_json(
        app,
        &format!("/api/v1/posts/{post}/comments"),
        &json!({"body": "c", "request_id": null}),
        who,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.id()
}

/// Users who each like `post` once, so it has one notification per user.
async fn likers(app: &App, post: i64, n: usize) -> Vec<User> {
    let mut out = Vec::new();
    for i in 0..n {
        let u = seed(app, &format!("liker{i}")).await;
        like(app, post, &u).await;
        out.push(u);
    }
    out
}

async fn ids(app: &App, sql: String) -> Vec<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(&app.db.owner)
        .await
        .unwrap()
}

/// Writes a new version of each row of `posts` and of their counter rows, highest id first, so
/// a scan in physical order meets them in descending id, as a table long in use can.
async fn scramble(app: &App, posts: &[i64]) {
    let mut desc = posts.to_vec();
    desc.sort_unstable_by(|a, b| b.cmp(a));
    for p in desc {
        exec(
            app,
            &format!(
                "UPDATE posts SET caption = caption WHERE id = {p}; \
                 UPDATE post_counters SET view_count = view_count WHERE post_id = {p}"
            ),
        )
        .await;
    }
}

/// The highest of `ids` and the rest.
fn split_highest(mut ids: Vec<i64>) -> (i64, Vec<i64>) {
    ids.sort_unstable();
    let top = ids.pop().expect("rows to lock");
    (top, ids)
}

/// The flush locks the counter rows of a batch in ascending post id, as the purge deletes them,
/// so the two never wait on each other in a circle.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flush_locks_counter_rows_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let mut posts = Vec::new();
    for _ in 0..12 {
        let p = published(&app, &ana).await;
        like(&app, p, &bob).await;
        posts.push(p);
    }
    scramble(&app, &posts).await;
    let (top, rest) = split_highest(posts);
    let app = std::sync::Arc::new(app);
    let writer = {
        let app = app.clone();
        async move { flush(&app).await }
    };
    let free = unlocked_while_waiting(&app, "post_counters", "post_id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "rows below the waited one left unlocked: {free:?}"
    );
    assert_eq!(counter_row(&app, Id::from_i64(top)).await.0, 1);
}

/// The purge locks the user's posts in ascending id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_locks_posts_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut posts = Vec::new();
    for _ in 0..8 {
        posts.push(published(&app, &ana).await);
    }
    let (top, rest) = split_highest(posts);
    let app = std::sync::Arc::new(app);
    let writer = {
        let (app, user) = (app.clone(), ana.id());
        async move { app.social.purge_user(user).await.unwrap() }
    };
    let free = unlocked_while_waiting(&app, "posts", "id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "posts below the waited one left unlocked: {free:?}"
    );
}

/// The purge locks the comments it deletes in ascending id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_locks_comments_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &bob).await;
    let mut comments = Vec::new();
    for _ in 0..8 {
        comments.push(comment(&app, post, &ana).await);
    }
    let (top, rest) = split_highest(comments);
    let app = std::sync::Arc::new(app);
    let writer = {
        let (app, user) = (app.clone(), ana.id());
        async move { app.social.purge_user(user).await.unwrap() }
    };
    let free = unlocked_while_waiting(&app, "comments", "id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "comments below the waited one left unlocked: {free:?}"
    );
}

/// The purge locks the notifications it deletes in ascending id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_locks_notifications_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    likers(&app, post, 8).await;
    let found = ids(
        &app,
        format!("SELECT id FROM notifications WHERE post_id = {post}"),
    )
    .await;
    assert_eq!(found.len(), 8);
    let (top, rest) = split_highest(found);
    let app = std::sync::Arc::new(app);
    let writer = {
        let (app, user) = (app.clone(), ana.id());
        async move { app.social.purge_user(user).await.unwrap() }
    };
    let free = unlocked_while_waiting(&app, "notifications", "id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "notifications below the waited one left unlocked: {free:?}"
    );
}

/// The purge deletes the counter rows of the user's posts in ascending post id, the flush's
/// order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_locks_counter_rows_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut posts = Vec::new();
    for _ in 0..12 {
        posts.push(published(&app, &ana).await);
    }
    scramble(&app, &posts).await;
    let (top, rest) = split_highest(posts);
    let app = std::sync::Arc::new(app);
    let writer = {
        let (app, user) = (app.clone(), ana.id());
        async move { app.social.purge_user(user).await.unwrap() }
    };
    let free = unlocked_while_waiting(&app, "post_counters", "post_id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "counter rows below the waited one left unlocked: {free:?}"
    );
}

/// A post delete locks the post's notifications in ascending id, the purge's order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_delete_locks_notifications_in_ascending_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    likers(&app, post, 8).await;
    let found = ids(
        &app,
        format!("SELECT id FROM notifications WHERE post_id = {post}"),
    )
    .await;
    let (top, rest) = split_highest(found);
    let app = std::sync::Arc::new(app);
    let writer = {
        let app = app.clone();
        async move {
            let r = delete(&app, &format!("/api/v1/posts/{post}"), &ana).await;
            assert_eq!(r.status, 204, "{}", r.body);
        }
    };
    let free = unlocked_while_waiting(&app, "notifications", "id", top, &rest, writer).await;
    assert!(
        free.is_empty(),
        "notifications below the waited one left unlocked: {free:?}"
    );
}

/// Runs a moderation hook on `target` in a transaction of its own while the owner's `users`
/// row is held, as a purge of the owner holds it, and answers whether the hook had locked the
/// content row (`content_table`, id `content`) before coming to wait.
async fn hook_locks_content_first(
    app: std::sync::Arc<App>,
    owner: i64,
    hook: &'static str,
    target: i64,
    content_table: &str,
) -> bool {
    let writer = {
        let app = app.clone();
        async move {
            let mut tx = app.db.app.begin().await.unwrap();
            let id = Id::from_i64(target);
            let owner = match hook {
                "post" => app
                    .social
                    .remove_by_moderation(&mut tx, TargetType::Post, id)
                    .await
                    .unwrap()
                    .map(|r| r.owner_id),
                "comment" => app
                    .social
                    .remove_by_moderation(&mut tx, TargetType::Comment, id)
                    .await
                    .unwrap()
                    .map(|r| r.owner_id),
                _ => app.social.restrict_post(&mut tx, id).await.unwrap(),
            };
            assert!(owner.is_some(), "the hook acted");
            tx.commit().await.unwrap();
        }
    };
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(owner)
        .execute(&mut *hold)
        .await
        .unwrap();
    let running = tokio::spawn(writer);
    until_lock_wait(&app).await;
    let mut probe = app.db.owner.begin().await.unwrap();
    let taken = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM {content_table} WHERE id = $1 FOR UPDATE NOWAIT"
    )))
    .bind(target)
    .execute(&mut *probe)
    .await
    .is_err();
    probe.rollback().await.unwrap();
    hold.commit().await.unwrap();
    running.await.unwrap();
    taken
}

/// Every moderation hook takes the owner's `users` row before the content row (Revision 28's
/// order), so a caller's later write to that row cannot close a circle with a purge, which takes
/// the row first and the content after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_hooks_lock_the_owner_first() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let app = std::sync::Arc::new(app);
    let post = published(&app, &ana).await;
    assert!(
        !hook_locks_content_first(app.clone(), ana.id, "restrict", post, "posts").await,
        "restrict_post locked the post before its owner"
    );
    assert!(
        !hook_locks_content_first(app.clone(), ana.id, "post", post, "posts").await,
        "a post's removal locked the post before its owner"
    );
    let other = published(&app, &ana).await;
    let c = comment(&app, other, &bob).await;
    assert!(
        !hook_locks_content_first(app.clone(), bob.id, "comment", c, "comments").await,
        "a comment's removal locked the comment before its owner"
    );
}
