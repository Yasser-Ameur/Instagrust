//! Post kinds and stories: `POST /posts` of every kind checked by media
//! purpose, stories counted by the 30 posts rule, `GET /users/{user_id}/stories`, the story tray
//! source and the `story.expire` job.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::time::Duration;

use serde_json::json;
use sn_core::Id;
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

const KINDS: [&str; 4] = ["photo", "video", "reel", "story"];
const PURPOSES: [&str; 5] = [
    "post_image",
    "post_video",
    "reel_video",
    "story_video",
    "avatar",
];

/// DESIGN 4.4.3: photo takes `post_image`, video `post_video`, reel `reel_video`, story
/// `post_image` or `story_video`.
fn allowed(kind: &str, purpose: &str) -> bool {
    matches!(
        (kind, purpose),
        ("photo", "post_image")
            | ("video", "post_video")
            | ("reel", "reel_video")
            | ("story", "post_image" | "story_video")
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purpose_matches_kind() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut published = 0;
    for kind in KINDS {
        for purpose in PURPOSES {
            let m = app.media.add(ana.id(), purpose, "ready").await;
            let r = create_kind(&app, &ana, kind, &[m]).await;
            if allowed(kind, purpose) {
                assert_eq!(r.status, 201, "{kind} {purpose}: {}", r.body);
                assert_eq!(r.body["kind"], kind, "{}", r.body);
                assert_eq!(r.body["state"], "published", "{}", r.body);
                assert_eq!(
                    r.body["expires_at"].is_string(),
                    kind == "story",
                    "{kind}: {}",
                    r.body
                );
                let stored: i16 = sqlx::query_scalar("SELECT kind FROM posts WHERE id = $1")
                    .bind(r.id())
                    .fetch_one(&app.db.owner)
                    .await
                    .unwrap();
                assert_eq!(reads_kind(stored), kind);
                if kind != "story" {
                    published += 1;
                }
            } else {
                assert_eq!(
                    (r.status, r.code()),
                    (422, "validation_failed"),
                    "{kind} {purpose}: {}",
                    r.body
                );
                // A refused post leaves its medium free.
                assert!(!app.media.state(m).await.1, "{kind} {purpose}");
            }
        }
    }
    // A story expires 24 hours after it is published.
    let day: bool = sqlx::query_scalar(
        "SELECT bool_and(expires_at = published_at + interval '24 hours') FROM posts WHERE kind = 4",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert!(day);
    // Video, reel and story take exactly one medium; photo up to ten.
    for (kind, purpose) in [
        ("video", "post_video"),
        ("reel", "reel_video"),
        ("story", "post_image"),
    ] {
        let one = app.media.add(ana.id(), purpose, "ready").await;
        let two = app.media.add(ana.id(), purpose, "ready").await;
        let r = create_kind(&app, &ana, kind, &[one, two]).await;
        assert_eq!(
            (r.status, r.code()),
            (422, "validation_failed"),
            "{kind}: {}",
            r.body
        );
        let r = create_kind(&app, &ana, kind, &[]).await;
        assert_eq!((r.status, r.code()), (422, "validation_failed"), "{kind}");
    }
    let r = create_kind(&app, &ana, "carousel", &[]).await;
    assert_eq!((r.status, r.code()), (422, "validation_failed"));
    // A story is no post on the profile count; photos, videos and reels are.
    assert_eq!(post_count(&app, &ana).await, published);
}

fn reads_kind(stored: i16) -> &'static str {
    match stored {
        1 => "photo",
        2 => "video",
        3 => "reel",
        4 => "story",
        _ => "unknown",
    }
}

/// A story that waits for its medium publishes with its expiry when the medium settles, and a
/// waiting video publishes as a video.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiting_story_gets_its_expiry_when_it_publishes() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let m = app.media.add(ana.id(), "story_video", "processing").await;
    let r = create_kind(&app, &ana, "story", &[m]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "processing");
    assert!(r.body["expires_at"].is_null(), "{}", r.body);
    let story = r.id();
    let v = app.media.add(ana.id(), "post_video", "processing").await;
    let video = create_kind(&app, &ana, "video", &[v]).await.id();
    let mut rx = app.bus.subscribe();
    settle_media(&app, m, "ready").await;
    settle_media(&app, v, "ready").await;
    for r in drain_settled(&app).await {
        r.unwrap();
    }
    let day: bool = sqlx::query_scalar(
        "SELECT state = 1 AND expires_at = published_at + interval '24 hours' FROM posts WHERE id = $1",
    )
    .bind(story)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert!(day);
    let kinds: Vec<(i64, sn_core::PostKind)> = events(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            sn_core::SocialEvent::PostPublished { post_id, kind, .. } => {
                Some((post_id.as_i64(), kind))
            }
            _ => None,
        })
        .collect();
    assert!(
        kinds.contains(&(story, sn_core::PostKind::Story)),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&(video, sn_core::PostKind::Video)),
        "{kinds:?}"
    );
    // Only the video counts on the profile.
    assert_eq!(post_count(&app, &ana).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stories_count_toward_daily_posts() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    for _ in 0..29 {
        story(&app, &ana).await;
    }
    // The thirtieth is a photo; the thirty first, story or photo, is refused.
    published(&app, &ana).await;
    for kind in ["story", "photo"] {
        let m = app.media.add(ana.id(), "post_image", "ready").await;
        let r = create_kind(&app, &ana, kind, &[m]).await;
        assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
        assert_eq!(r.body["error"]["extra"]["limit"], "posts_per_day");
    }
    // An expired story still counts: the rule counts creations in the window.
    exec(
        &app,
        "UPDATE posts SET expires_at = now() - interval '1 minute' WHERE kind = 4",
    )
    .await;
    let m = app.media.add(ana.id(), "post_image", "ready").await;
    let r = create_kind(&app, &ana, "story", &[m]).await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
}

/// The ids of a story list.
fn list_ids(r: &Resp) -> Vec<i64> {
    r.body
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {}", r.body))
        .iter()
        .map(|p| p["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

async fn stories_of(app: &App, owner: &User, viewer: &User) -> Resp {
    get(app, &format!("/api/v1/users/{}/stories", owner.id), viewer).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_expires_and_job_deletes() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let first = story(&app, &ana).await;
    let second = story(&app, &ana).await;
    let photo = published(&app, &ana).await;
    // A comment on the first story notifies ana.
    let r = post_json(
        &app,
        &format!("/api/v1/posts/{first}/comments"),
        &json!({"body": "nice", "request_id": null}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    for viewer in [&ana, &bob] {
        let r = stories_of(&app, &ana, viewer).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(list_ids(&r), vec![first, second], "oldest first");
    }
    let tray = app
        .social
        .story_authors(&[ana.id(), bob.id()])
        .await
        .unwrap();
    let second_feed: i64 = scalar_i64(
        &app,
        &format!("SELECT feed_id FROM posts WHERE id = {second}"),
    )
    .await;
    assert_eq!(tray, vec![(ana.id(), Id::from_i64(second_feed), 2)]);

    // The first story's time runs out: no read path serves it, the author's included.
    exec(
        &app,
        &format!("UPDATE posts SET expires_at = now() - interval '1 second' WHERE id = {first}"),
    )
    .await;
    for viewer in [&ana, &bob] {
        let r = get(&app, &format!("/api/v1/posts/{first}"), viewer).await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
        let r = stories_of(&app, &ana, viewer).await;
        assert_eq!(list_ids(&r), vec![second]);
        let r = get(&app, &format!("/api/v1/posts/{first}/comments"), viewer).await;
        assert_eq!(r.status, 404, "{}", r.body);
        let views = app
            .social
            .hydrate(
                Some(&current_user(&app, viewer).await),
                &[Id::from_i64(first)],
            )
            .await
            .unwrap();
        assert!(views.is_empty());
    }
    assert!(
        app.social
            .post_meta(&[Id::from_i64(first)])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        app.social
            .author_posts(ana.id(), &[sn_core::PostKind::Story], None, 10)
            .await
            .unwrap()
            .iter()
            .all(|m| m.post_id.as_i64() != first)
    );
    let tray = app.social.story_authors(&[ana.id()]).await.unwrap();
    assert_eq!(tray, vec![(ana.id(), Id::from_i64(second_feed), 1)]);

    // The job deletes it, releases its medium and its notifications, and nothing else.
    let media: i64 = scalar_i64(
        &app,
        &format!("SELECT media_id FROM post_media WHERE post_id = {first}"),
    )
    .await;
    run_handler(&app, "story.expire", json!({})).await.unwrap();
    assert_eq!(post_row(&app, first).await.0, 3);
    assert_eq!(post_row(&app, second).await.0, 1);
    assert_eq!(post_row(&app, photo).await.0, 1);
    assert_eq!(app.media.releases(Id::from_i64(media)).await, 1);
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notifications WHERE post_id = {first}")
        )
        .await,
        0
    );
    // A second run changes nothing.
    run_handler(&app, "story.expire", json!({})).await.unwrap();
    assert_eq!(app.media.releases(Id::from_i64(media)).await, 1);
    assert_eq!(post_row(&app, second).await.0, 1);
    assert!(
        sn_social::Social::periodic()
            .iter()
            .any(|p| p.kind == "story.expire" && p.every == Duration::from_secs(3600)),
        "story.expire runs hourly"
    );
    let h = handler(&app, "story.expire");
    assert_eq!((h.lease(), h.concurrency()), (Duration::from_secs(300), 1));
}

/// The expiry job works through more stories than one batch holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_expire_runs_past_one_batch() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at, expires_at) \
             SELECT 900000000 + g, 900000000 + g, {}, 4, 1, '', now() - interval '25 hours', \
               now() - interval '1 hour' FROM generate_series(1, 250) g",
            ana.id
        ),
    )
    .await;
    run_handler(&app, "story.expire", json!({})).await.unwrap();
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM posts WHERE state = 1").await,
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_list_follows_the_grid_rule() {
    let (_slot, app) = db_app!();
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let stranger = seed(&app, "stranger").await;
    let follower = seed(&app, "follower").await;
    let blocked = seed(&app, "blocked").await;
    follow_row(&app, &follower, &private).await;
    follow_row(&app, &blocked, &private).await;
    block(&app, &private, &blocked).await;
    let s = story(&app, &private).await;
    // Only stories: a photo and a waiting story are left out.
    published(&app, &private).await;
    let m = app
        .media
        .add(private.id(), "post_image", "processing")
        .await;
    assert_eq!(create_kind(&app, &private, "story", &[m]).await.status, 201);
    for who in [&private, &follower] {
        let r = stories_of(&app, &private, who).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(list_ids(&r), vec![s]);
        assert_eq!(r.body[0]["kind"], "story");
    }
    for who in [&stranger, &blocked] {
        let r = stories_of(&app, &private, who).await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    }
    let r = get(&app, "/api/v1/users/123456789/stories", &stranger).await;
    assert_eq!(r.status, 404);
    let r = get(&app, "/api/v1/users/nope/stories", &stranger).await;
    assert_eq!(r.status, 404);
    // A story of an author no longer active is in no tray.
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", private.id),
    )
    .await;
    assert!(
        app.social
            .story_authors(&[private.id()])
            .await
            .unwrap()
            .is_empty()
    );
    let r = stories_of(&app, &private, &follower).await;
    assert_eq!(r.status, 404);
}

/// A story locked elsewhere (its author deleting it) is skipped, and the run goes on with the
/// rest: one locked row never ends a run early.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_locked_story_does_not_end_the_expiry_run() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at, expires_at) \
             SELECT 900000000 + g, 900000000 + g, {}, 4, 1, '', now() - interval '25 hours', \
               now() - interval '1 hour' - g * interval '1 second' FROM generate_series(1, 250) g",
            ana.id
        ),
    )
    .await;
    // The story the run meets first, by expiry, is held.
    let mut hold = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM posts WHERE id = 900000250 FOR UPDATE")
        .execute(&mut *hold)
        .await
        .unwrap();
    run_handler(&app, "story.expire", json!({})).await.unwrap();
    hold.rollback().await.unwrap();
    let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM posts WHERE state = 1")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(left, vec![900_000_250]);
}
