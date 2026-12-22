//! The post tests, against the routes, the settle job and the fake media
//! service.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn photo_post_needs_owned_media() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let bobs = app.media.add(bob.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[bobs]).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    let r = create(&app, &ana, &[Id::from_i64(424_242)]).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    // The other user's medium stayed unattached, and no post exists.
    assert_eq!(app.media.state(bobs).await, ("ready".to_owned(), false, 0));
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 0);
    let mine = app.media.add(ana.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[mine]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["author"]["username"], "ana");
    assert_eq!(r.body["media"][0]["id"], mine.to_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_publishes_when_ready_in_same_tx() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut rx = app.bus.subscribe();
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "published");
    assert!(r.body["published_at"].is_string(), "{}", r.body);
    let (state, feed_id, published_at) = post_row(&app, r.id()).await;
    assert_eq!((state, published_at), (1, true));
    assert!(feed_id.is_some());
    assert_eq!(post_count(&app, &ana).await, 1);
    // Published without any job: the creating transaction did it.
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM jobs WHERE kind = 'media.settled'"
        )
        .await,
        0
    );
    let evs = events(&mut rx);
    assert!(
        evs.iter().any(
            |e| matches!(e, SocialEvent::PostPublished { post_id, feed_id: f, .. }
            if post_id.as_i64() == r.id() && Some(f.as_i64()) == feed_id)
        ),
        "{evs:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_waits_then_settles() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "processing");
    assert!(r.body["published_at"].is_null());
    assert_eq!(post_row(&app, r.id()).await, (0, None, false));
    assert_eq!(post_count(&app, &ana).await, 0);
    let mut rx = app.bus.subscribe();
    settle_media(&app, m, "ready").await;
    assert_eq!(drain_settled(&app).await, vec![Ok(())]);
    let (state, feed_id, published_at) = post_row(&app, r.id()).await;
    assert_eq!((state, published_at), (1, true));
    assert!(feed_id.is_some());
    assert_eq!(post_count(&app, &ana).await, 1);
    assert_eq!(
        get(&app, &format!("/api/v1/posts/{}", r.id()), &ana)
            .await
            .body["state"],
        "published"
    );
    assert!(
        events(&mut rx)
            .iter()
            .any(|e| matches!(e, SocialEvent::PostPublished { .. }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_settled_reads_payload() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    // Payloads that are not the literal shape change nothing and are permanent failures.
    for bad in [
        json!({"media_id": m.as_i64()}),
        json!({"media": m.to_string()}),
        json!({"media_id": "01"}),
        json!("x"),
    ] {
        let out = run_settled_payload(&app, bad.clone()).await;
        assert!(
            out.as_ref().is_err_and(|e| e.starts_with("Permanent")),
            "{bad}: {out:?}"
        );
    }
    assert_eq!(post_row(&app, r.id()).await.0, 0);
    // The literal payload of DESIGN 4.9.2.
    let out = run_settled_payload(&app, json!({"media_id": m.to_string()})).await;
    assert_eq!(out, Ok(()));
    assert_eq!(post_row(&app, r.id()).await.0, 1);
}

/// A media job of the fake that always dies; its `on_dead` does what the media service's does:
/// marks the asset failed and enqueues `media.settled` in the transaction that marks it dead.
struct DyingMediaJob {
    jobs: sn_jobs::JobQueue,
}

impl sn_jobs::JobHandler for DyingMediaJob {
    fn kind(&self) -> &'static str {
        "fake.process"
    }
    fn lease(&self) -> std::time::Duration {
        std::time::Duration::from_secs(60)
    }
    fn concurrency(&self) -> usize {
        1
    }
    fn per_owner(&self) -> i64 {
        i64::MAX
    }
    fn run<'a>(
        &'a self,
        _job: &'a sn_jobs::ClaimedJob,
    ) -> sn_core::BoxFut<'a, Result<(), sn_jobs::JobError>> {
        Box::pin(async { Err(sn_jobs::JobError::Permanent("corrupt".to_owned())) })
    }
    fn on_dead<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        job: &'a sn_jobs::ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            let media: i64 = job.payload["media_id"].as_str().unwrap().parse().unwrap();
            sqlx::query("UPDATE fake_media SET state = 'failed' WHERE id = $1")
                .bind(media)
                .execute(&mut *conn)
                .await?;
            enqueue_settled(&self.jobs, conn, &json!({"media_id": media.to_string()})).await;
            Ok(())
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dead_media_job_fails_post() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    let mut tx = app.db.app.begin().await.unwrap();
    app.jobs
        .enqueue(
            &mut tx,
            sn_jobs::NewJob {
                kind: "fake.process",
                dedup_key: format!("media:{m}"),
                payload: json!({"media_id": m.to_string()}),
                delay: std::time::Duration::ZERO,
                owner_id: Some(ana.id()),
                max_attempts: 8,
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let mut handlers = app.social.handlers();
    handlers.push(Arc::new(DyingMediaJob {
        jobs: app.jobs.clone(),
    }));
    let runner = sn_jobs::spawn_runner_with_drain_limit(
        app.jobs.clone(),
        handlers,
        Vec::new(),
        shutdown,
        std::time::Duration::from_secs(2),
    );
    let mut state = 0;
    for _ in 0..500 {
        state = post_row(&app, r.id()).await.0;
        if state == 4 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    stop.send(true).unwrap();
    runner.await.unwrap();
    assert_eq!(state, 4, "the post did not fail");
    // A second settle of the same failure changes nothing more.
    assert_eq!(
        run_settled_payload(&app, json!({"media_id": m.to_string()})).await,
        Ok(())
    );
    assert_eq!(counter(&app.metrics, "sn_social_posts_failed_total"), 1);
    assert_eq!(post_count(&app, &ana).await, 0);
    let own = get(&app, &format!("/api/v1/posts/{}", r.id()), &ana).await;
    assert_eq!(own.body["state"], "failed", "{}", own.body);
    assert_eq!(own.body["media"][0]["failure"], "corrupt", "{}", own.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn feed_id_assigned_at_publish() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let viewer = seed(&app, "viewer").await;
    follow_row(&app, &viewer, &ana).await;
    let (slow_media, slow) = create_with(&app, &ana, "processing").await;
    let fast = published(&app, &ana).await;
    assert!(slow.id() < fast, "post ids follow creation");
    settle_media(&app, slow_media, "ready").await;
    drain_settled(&app).await;
    let slow_feed = post_row(&app, slow.id()).await.1.unwrap();
    let fast_feed = post_row(&app, fast).await.1.unwrap();
    assert!(slow_feed > fast_feed, "{slow_feed} <= {fast_feed}");
    // The feed id is minted when the post is published, never its creation id.
    assert_ne!(slow_feed, slow.id());
    let home = home(&app, &viewer, 20, None).await;
    assert_eq!(home.ids(), vec![slow.id(), fast], "{}", home.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_post_releases_media() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let a = app.media.add(ana.id(), "post_image", "ready").await;
    let b = app.media.add(ana.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[a, b]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(post_count(&app, &ana).await, 1);
    let mut rx = app.bus.subscribe();
    let path = format!("/api/v1/posts/{}", r.id());
    let d = delete(&app, &path, &ana).await;
    assert_eq!(d.status, 204, "{}", d.body);
    assert_eq!(app.media.releases(a).await, 1);
    assert_eq!(app.media.releases(b).await, 1);
    assert_eq!(post_row(&app, r.id()).await.0, 3);
    assert_eq!(post_count(&app, &ana).await, 0);
    assert!(
        events(&mut rx).iter().any(
            |e| matches!(e, SocialEvent::PostGone { post_id, .. } if post_id.as_i64() == r.id())
        )
    );
    // Gone for its author too, and a second delete releases nothing more.
    assert_eq!(get(&app, &path, &ana).await.status, 404);
    assert_eq!(delete(&app, &path, &ana).await.status, 404);
    assert_eq!(app.media.releases(a).await, 1);
    assert_eq!(app.media.releases(b).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hydrate_drops_invisible() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let public = seed(&app, "public").await;
    let private = seed(&app, "private_one").await;
    exec(
        &app,
        &format!(
            "UPDATE users SET is_private = true WHERE id = {}",
            private.id
        ),
    )
    .await;
    let followed_private = seed(&app, "followed_priv").await;
    exec(
        &app,
        &format!(
            "UPDATE users SET is_private = true WHERE id = {}",
            followed_private.id
        ),
    )
    .await;
    follow_row(&app, &viewer, &followed_private).await;
    let blocker = seed(&app, "blocker").await;
    let blocked = seed(&app, "blocked").await;
    let suspended = seed(&app, "suspended").await;
    let muted = seed(&app, "muted").await;
    let p_public = published(&app, &public).await;
    let p_private = published(&app, &private).await;
    let p_followed = published(&app, &followed_private).await;
    let p_blocker = published(&app, &blocker).await;
    let p_blocked = published(&app, &blocked).await;
    let p_suspended = published(&app, &suspended).await;
    let p_muted = published(&app, &muted).await;
    let (_, waiting) = create_with(&app, &public, "processing").await;
    let p_deleted = published(&app, &public).await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{p_deleted}"), &public)
            .await
            .status,
        204
    );
    let (_, own_waiting) = create_with(&app, &viewer, "processing").await;
    block(&app, &blocker, &viewer).await;
    block(&app, &viewer, &blocked).await;
    mute(&app, &viewer, &muted).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", suspended.id),
    )
    .await;
    let asked = [
        p_followed,
        p_private,
        p_public,
        p_blocker,
        p_blocked,
        p_suspended,
        waiting.id(),
        p_deleted,
        own_waiting.id(),
        p_muted,
        999_999,
    ];
    let ids: Vec<Id> = asked.iter().copied().map(Id::from_i64).collect();
    let user = current_user(&app, &viewer).await;
    let views = app.social.hydrate(Some(&user), &ids).await.unwrap();
    let got: Vec<i64> = views.iter().map(|v| v.id.as_i64()).collect();
    // Order kept; a mute only leaves feeds, so a muted author's post still hydrates.
    assert_eq!(got, vec![p_followed, p_public, own_waiting.id(), p_muted]);
    // Signed out sees public published posts only.
    let anon = app.social.hydrate(None, &ids).await.unwrap();
    let got: Vec<i64> = anon.iter().map(|v| v.id.as_i64()).collect();
    assert_eq!(got, vec![p_public, p_blocker, p_blocked, p_muted]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_chronological_sql_pull() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let a = seed(&app, "author_a").await;
    let b = seed(&app, "author_b").await;
    let stranger = seed(&app, "stranger").await;
    let muted = seed(&app, "muted").await;
    for u in [&a, &b, &muted] {
        follow_row(&app, &viewer, u).await;
    }
    mute(&app, &viewer, &muted).await;
    let mut expected = Vec::new();
    for i in 0..7 {
        let who = if i % 2 == 0 { &a } else { &b };
        expected.push(published(&app, who).await);
        published(&app, &stranger).await;
        published(&app, &muted).await;
        published(&app, &viewer).await;
    }
    let (_, waiting) = create_with(&app, &a, "processing").await;
    assert_eq!(waiting.status, 201);
    expected.reverse();
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let r = home(&app, &viewer, 3, cursor.as_deref()).await;
        seen.extend(r.ids());
        pages += 1;
        cursor = r.cursor();
        if cursor.is_none() {
            break;
        }
        assert!(pages < 10, "the feed did not end");
    }
    assert_eq!(seen, expected);
    assert_eq!(pages, 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn posts_per_day_429() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut ids = Vec::new();
    for _ in 0..30 {
        ids.push(published(&app, &ana).await);
    }
    let (m, r) = create_with(&app, &ana, "ready").await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
    assert_eq!(
        r.body["error"]["extra"]["limit"], "posts_per_day",
        "{}",
        r.body
    );
    let wait: u64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=86_400).contains(&wait), "{wait}");
    // The refused post attached nothing.
    assert_eq!(app.media.state(m).await, ("ready".to_owned(), false, 0));
    // Deleting posts does not make room: the rule counts posts created in the window.
    for id in &ids[..5] {
        assert_eq!(
            delete(&app, &format!("/api/v1/posts/{id}"), &ana)
                .await
                .status,
            204
        );
    }
    let r = create(&app, &ana, &[m]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    // Posts older than 24 hours leave the window.
    exec(
        &app,
        &format!(
            "UPDATE posts SET created_at = now() - interval '25 hours' WHERE id IN ({}, {})",
            ids[0], ids[1]
        ),
    )
    .await;
    let r = create(&app, &ana, &[m]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!(r.status, 201, "{}", r.body);
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(
        counter(
            &app.metrics,
            "sn_rate_limited_total{action=\"posts_per_day\"}"
        ),
        3
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mass_assignment_refused() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let m = app.media.add(ana.id(), "post_image", "ready").await;
    let base = json!({"kind": "photo", "caption": "hi", "media_ids": [m.to_string()]});
    let server_owned = [
        ("id", json!("12345")),
        ("author_id", json!(ana.id.to_string())),
        ("author", json!({"id": "1"})),
        ("feed_id", json!("99")),
        ("state", json!("published")),
        ("restricted", json!(false)),
        ("published_at", json!("2026-01-01T00:00:00Z")),
        ("created_at", json!("2026-01-01T00:00:00Z")),
        ("expires_at", json!("2026-01-01T00:00:00Z")),
        ("counts", json!({"likes": 1000})),
        ("liked", json!(true)),
        ("media", json!([])),
        ("anything", json!(1)),
    ];
    for (field, value) in server_owned {
        let mut body = base.clone();
        body[field] = value;
        let r = post_json(&app, "/api/v1/posts", &body, &ana).await;
        assert_eq!(
            (r.status, r.code()),
            (400, "bad_request"),
            "{field}: {}",
            r.body
        );
    }
    for missing in ["kind", "caption", "media_ids"] {
        let mut body = base.clone();
        body.as_object_mut().unwrap().remove(missing);
        let r = post_json(&app, "/api/v1/posts", &body, &ana).await;
        assert_eq!(r.status, 400, "{missing}: {}", r.body);
    }
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 0);
    assert_eq!(app.media.state(m).await, ("ready".to_owned(), false, 0));
    let av = app.media.add(ana.id(), "avatar", "ready").await;
    for (field, value) in [
        ("user_id", json!(ana.id.to_string())),
        ("avatar", json!({"thumbhash": "x"})),
        ("username", json!("mallory")),
        ("is_private", json!(true)),
    ] {
        let mut body = json!({"media_id": av.to_string()});
        body[field] = value;
        let r = put_json(&app, "/api/v1/me/avatar", &body, &ana).await;
        assert_eq!(
            (r.status, r.code()),
            (400, "bad_request"),
            "{field}: {}",
            r.body
        );
    }
    let r = put_json(&app, "/api/v1/me/avatar", &json!({}), &ana).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(app.media.state(av).await, ("ready".to_owned(), false, 0));
    // The good bodies still work.
    assert_eq!(
        post_json(&app, "/api/v1/posts", &base, &ana).await.status,
        201
    );
    let r = put_json(
        &app,
        "/api/v1/me/avatar",
        &json!({"media_id": av.to_string()}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["username"], "ana");
}
