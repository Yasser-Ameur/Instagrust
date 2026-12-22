//! `Social::purge_user` and `Social::export_user`. The purge's lock
//! order is pinned in `lock_order.rs` and stormed in `storm.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::time::Instant;

use serde_json::json;
use sn_core::{Id, SocialEvent};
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

async fn comment(app: &App, post: i64, who: &User, body: &str) -> i64 {
    let r = post_json(
        app,
        &format!("/api/v1/posts/{post}/comments"),
        &json!({"body": body, "request_id": null}),
        who,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.id()
}

async fn engage(app: &App, post: i64, who: &User, what: &str) {
    let path = match what {
        "like" => format!("/api/v1/posts/{post}/like"),
        _ => format!("/api/v1/posts/{post}/not-interested"),
    };
    let r = send(
        &app.router,
        request(
            if what == "like" { "PUT" } else { "POST" },
            &path,
            Some(&json!({"request_id": null})),
            Some(&who.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 204, "{what}: {}", r.body);
}

/// Every row of the crate's tables, and every notification sn-social writes, that names `u`
/// or one of the posts `u` had.
async fn left_of(app: &App, u: &User, posts: &[i64]) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM posts WHERE author_id = $1) \
           + (SELECT count(*) FROM comments WHERE author_id = $1 OR post_id = ANY($2)) \
           + (SELECT count(*) FROM likes WHERE user_id = $1 OR post_id = ANY($2)) \
           + (SELECT count(*) FROM not_interested WHERE user_id = $1 OR post_id = ANY($2)) \
           + (SELECT count(*) FROM post_media WHERE post_id = ANY($2)) \
           + (SELECT count(*) FROM post_counters WHERE post_id = ANY($2)) \
           + (SELECT count(*) FROM notifications WHERE post_id = ANY($2) \
                OR (actor_id = $1 AND kind IN (1, 2)))",
    )
    .bind(u.id)
    .bind(posts)
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_user_idempotent() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    // Ana's posts in every state, and a story.
    let (m1, r) = create_with(&app, &ana, "ready").await;
    let live = r.id();
    let (m2, r) = create_with(&app, &ana, "processing").await;
    let waiting = r.id();
    let (m3, r) = create_with(&app, &ana, "ready").await;
    let removed = r.id();
    moderate_remove(&app, sn_social::TargetType::Post, removed)
        .await
        .unwrap();
    let (m4, r) = create_with(&app, &ana, "ready").await;
    let deleted = r.id();
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{deleted}"), &ana)
            .await
            .status,
        204
    );
    let s = story(&app, &ana).await;
    let posts = vec![live, waiting, removed, deleted, s];
    // Others engage with ana's posts; ana engages with bob's.
    comment(&app, live, &bob, "bob on ana").await;
    engage(&app, live, &bob, "like").await;
    engage(&app, live, &carl, "like").await;
    engage(&app, live, &carl, "not-interested").await;
    let bobs = published(&app, &bob).await;
    let ana_comment = comment(&app, bobs, &ana, "ana on bob").await;
    let carl_comment = comment(&app, bobs, &carl, "carl on bob").await;
    engage(&app, bobs, &ana, "like").await;
    engage(&app, bobs, &carl, "like").await;
    engage(&app, bobs, &ana, "not-interested").await;
    let before = counts_of(&app, Id::from_i64(bobs)).await;
    assert_eq!((before.likes, before.comments), (2, 2));
    assert!(left_of(&app, &ana, &posts).await > 0);
    let mut rx = app.bus.subscribe();

    app.social.purge_user(ana.id()).await.unwrap();
    assert_eq!(left_of(&app, &ana, &posts).await, 0);
    // Media of posts still holding them are released once; a deleted or removed post's were
    // released already.
    for m in [m1, m2, m3, m4] {
        assert_eq!(app.media.releases(m).await, 1, "{m}");
    }
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM fake_media WHERE releases > 1").await,
        0
    );
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state <> 'deleted' AND attached"
        )
        .await,
        1,
        "only bob's post still holds a medium"
    );
    // Bob's post keeps its own: carl's comment and like, and their counts.
    let after = counts_of(&app, Id::from_i64(bobs)).await;
    assert_eq!((after.likes, after.comments), (1, 1));
    let r = get(&app, &format!("/api/v1/posts/{bobs}/comments"), &bob).await;
    assert_eq!(r.ids(), vec![carl_comment]);
    assert_ne!(ana_comment, carl_comment);
    // The published posts leave the feeds.
    let gone: Vec<i64> = events(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            SocialEvent::PostGone { post_id, author_id } if author_id == ana.id() => {
                Some(post_id.as_i64())
            }
            _ => None,
        })
        .collect();
    let mut gone_sorted = gone.clone();
    gone_sorted.sort_unstable();
    let mut want = vec![live, s];
    want.sort_unstable();
    assert_eq!(gone_sorted, want);
    // The users row is the account crate's to delete; this crate locked it and left it.
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM users WHERE id = {}", ana.id)
        )
        .await,
        1
    );

    // Again: nothing to do, nothing released twice, no event.
    app.social.purge_user(ana.id()).await.unwrap();
    assert_eq!(left_of(&app, &ana, &posts).await, 0);
    for m in [m1, m2, m3, m4] {
        assert_eq!(app.media.releases(m).await, 1, "{m}");
    }
    assert!(events(&mut rx).is_empty());
    let after = counts_of(&app, Id::from_i64(bobs)).await;
    assert_eq!((after.likes, after.comments), (1, 1));
    // A user already gone is a purge with nothing to do.
    app.social.purge_user(Id::from_i64(777)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_user_returns_only_own_data() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let mine = published(&app, &ana).await;
    let s = story(&app, &ana).await;
    let bobs = published(&app, &bob).await;
    comment(&app, mine, &bob, "SECRET-BOB-COMMENT").await;
    engage(&app, mine, &bob, "like").await;
    let own = comment(&app, bobs, &ana, "ana writes").await;
    engage(&app, bobs, &ana, "like").await;
    engage(&app, bobs, &ana, "not-interested").await;
    let other = published(&app, &bob).await;
    let gone = published(&app, &ana).await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{gone}"), &ana)
            .await
            .status,
        204
    );

    let v = app.social.export_user(ana.id()).await.unwrap();
    let text = v.to_string();
    let posts: Vec<String> = v["posts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect();
    let mut want = vec![mine.to_string(), s.to_string()];
    want.sort();
    let mut got = posts.clone();
    got.sort();
    assert_eq!(got, want, "{v}");
    assert!(
        v["posts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["caption"] == "hello")
    );
    assert_eq!(v["comments"][0]["id"], own.to_string(), "{v}");
    assert_eq!(v["comments"][0]["body"], "ana writes");
    assert_eq!(v["comments"].as_array().unwrap().len(), 1);
    assert_eq!(v["likes"][0]["post_id"], bobs.to_string(), "{v}");
    assert_eq!(v["likes"].as_array().unwrap().len(), 1);
    assert_eq!(v["not_interested"][0]["post_id"], bobs.to_string(), "{v}");
    // Nothing of bob's: not his comment, not his id, not his other post.
    assert!(!text.contains("SECRET-BOB-COMMENT"), "{v}");
    assert!(!text.contains(&bob.id.to_string()), "{v}");
    assert!(!text.contains(&other.to_string()), "{v}");
    assert!(
        !text.contains(&gone.to_string()),
        "a deleted post is not exported: {v}"
    );
    // A user with nothing has empty lists.
    let carl = seed(&app, "carl").await;
    let v = app.social.export_user(carl.id()).await.unwrap();
    for key in ["posts", "comments", "likes", "not_interested"] {
        assert_eq!(v[key], json!([]), "{key}: {v}");
    }
}

/// An export follows the rule of every other read: a published story past its expiry is served
/// to nobody, its author included, so it is not in the author's export either, before or after
/// the job deletes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_leaves_out_an_expired_story() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let live = story(&app, &ana).await;
    let expired = story(&app, &ana).await;
    exec(
        &app,
        &format!("UPDATE posts SET expires_at = now() - interval '1 second' WHERE id = {expired}"),
    )
    .await;
    let ids = |v: &serde_json::Value| -> Vec<String> {
        v["posts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let v = app.social.export_user(ana.id()).await.unwrap();
    assert_eq!(ids(&v), vec![live.to_string()], "{v}");
    run_handler(&app, "story.expire", json!({})).await.unwrap();
    let v = app.social.export_user(ana.id()).await.unwrap();
    assert_eq!(ids(&v), vec![live.to_string()], "{v}");
}

/// A purge takes from other users' posts only the comments of the purged user that were
/// visible: a removed one was taken off its count when it was removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_lowers_counts_by_visible_comments_only() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let post = published(&app, &bob).await;
    comment(&app, post, &carl, "carl stays").await;
    comment(&app, post, &ana, "ana visible").await;
    let removed = comment(&app, post, &ana, "ana removed").await;
    moderate_remove(&app, sn_social::TargetType::Comment, removed)
        .await
        .expect("a visible comment is removed");
    flush(&app).await;
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.comments, 2);
    app.social.purge_user(ana.id()).await.unwrap();
    assert_eq!(counts_of(&app, Id::from_i64(post)).await.comments, 1);
    flush(&app).await;
    assert_eq!(counter_row(&app, Id::from_i64(post)).await.1, 1);
}

/// The purge reads the comments and not interested marks on the user's posts, and their foreign
/// keys check them at the posts' delete, through an index on `post_id` (migration 0009).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_id_indexes_exist() {
    let (_slot, app) = db_app!();
    let defs: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE indexname IN ('comments_post_all', 'not_interested_post') \
         ORDER BY indexname",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(defs.len(), 2, "{defs:?}");
    assert!(defs[0].contains("(post_id)"), "{defs:?}");
    assert!(defs[1].contains("(post_id)"), "{defs:?}");
}

/// The purge of a large account, and the build of migration 0009's indexes on large tables.
/// Run by hand: `cargo test -p sn-social --test purge measure_large_purge -- --ignored
/// --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run by hand"]
async fn measure_large_purge() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut others = Vec::new();
    for i in 0..10 {
        others.push(seed(&app, &format!("other{i}")).await.id.to_string());
    }
    let arr = format!("ARRAY[{}]::bigint[]", others.join(","));
    let rows: i64 = std::env::var("SN_LARGE_ROWS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
               SELECT 1000000 + g, 1000000 + g, {a}, 1, 1, 'p', now() FROM generate_series(1, 5000) g; \
             INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
               SELECT 2000000 + g, 2000000 + g, ({arr})[1 + g % 10], 1, 1, 'p', now() \
               FROM generate_series(1, 25000) g; \
             INSERT INTO post_counters (post_id) SELECT id FROM posts; \
             INSERT INTO comments (id, post_id, author_id, body) \
               SELECT 10000000 + g, 1000000 + 1 + g % 5000, ({arr})[1 + g % 10], 'c' \
               FROM generate_series(1, 25000) g; \
             INSERT INTO comments (id, post_id, author_id, body) \
               SELECT 20000000 + g, 2000000 + 1 + g % 25000, {a}, 'c' FROM generate_series(1, 25000) g; \
             INSERT INTO comments (id, post_id, author_id, body) \
               SELECT 30000000 + g, 2000000 + 1 + g % 25000, ({arr})[1 + g % 10], 'bg' \
               FROM generate_series(1, {rows}) g; \
             INSERT INTO likes (post_id, user_id) \
               SELECT 1000000 + 1 + g % 5000, ({arr})[1 + g / 5000] FROM generate_series(0, 24999) g; \
             INSERT INTO likes (post_id, user_id) SELECT 2000000 + g, {a} FROM generate_series(1, 25000) g; \
             INSERT INTO not_interested (user_id, post_id) \
               SELECT ({arr})[1 + g % 10], 2000000 + 1 + (g / 10) % 25000 \
               FROM generate_series(0, 249999) g; \
             INSERT INTO not_interested (user_id, post_id) \
               SELECT ({arr})[1 + g / 5000], 1000000 + 1 + g % 5000 FROM generate_series(0, 9999) g; \
             INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
               SELECT 50000000 + g, {a}, 1, ({arr})[1 + g % 10], 1000000 + 1 + g % 5000 \
               FROM generate_series(1, 20000) g; \
             INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
               SELECT 60000000 + g, ({arr})[1 + g % 10], 1, {a}, 2000000 + g FROM generate_series(1, 20000) g; \
             ANALYZE;",
            a = ana.id
        ),
    )
    .await;
    let comments = scalar_i64(&app, "SELECT count(*) FROM comments").await;
    let marks = scalar_i64(&app, "SELECT count(*) FROM not_interested").await;
    // The migration's indexes built again on these tables, the way the migration builds them.
    exec(
        &app,
        "DROP INDEX comments_post_all; DROP INDEX not_interested_post",
    )
    .await;
    let started = Instant::now();
    let migration = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migrations/0009_post_kinds.sql"
    ))
    .unwrap();
    exec(&app, &format!("BEGIN; {migration} COMMIT;")).await;
    eprintln!(
        "migration 0009 on {comments} comments and {marks} not interested marks took {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    app.social.purge_user(ana.id()).await.unwrap();
    eprintln!(
        "purge of 5000 posts, 25000 comments on them, 25000 comments and 25000 likes by the user \
         took {:?}",
        started.elapsed()
    );
    let left = scalar_i64(
        &app,
        &format!(
            "SELECT (SELECT count(*) FROM posts WHERE author_id = {a}) \
               + (SELECT count(*) FROM comments WHERE author_id = {a}) \
               + (SELECT count(*) FROM likes WHERE user_id = {a})",
            a = ana.id
        ),
    )
    .await;
    assert_eq!(left, 0);
}
