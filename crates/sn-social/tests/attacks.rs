//! The attacks on the social routes: authorisation, races, ordering, release and counters,
//! each proven against the routes, the settle job and the fake media service.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use sn_core::{Id, SocialEvent};
use support::*;
use tokio::sync::Notify;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, Arc::new(app(db).await))
    }};
}

/// Holds the writes of `app` at `point` once; returns the pair to wait on and to release.
fn hold(app: &App, point: &'static str) -> (Arc<Notify>, Arc<Notify>) {
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social
        .set_seam(Some(hold_at(point, reached.clone(), release.clone())));
    (reached, release)
}

/// Whether a backend comes to wait on a lock within `limit`.
async fn waits_within(app: &App, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if someone_waits_on_a_lock(app).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn published_events(evs: &[SocialEvent], post: i64) -> usize {
    evs.iter()
        .filter(
            |e| matches!(e, SocialEvent::PostPublished { post_id, .. } if post_id.as_i64() == post),
        )
        .count()
}

fn gone_events(evs: &[SocialEvent], post: i64) -> usize {
    evs.iter()
        .filter(|e| matches!(e, SocialEvent::PostGone { post_id, .. } if post_id.as_i64() == post))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_refuses_media_it_may_not_use() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let mut refused = Vec::new();
    // Someone else's medium, in every state.
    for state in ["uploaded", "processing", "ready", "failed"] {
        let m = app.media.add(bob.id(), "post_image", state).await;
        let r = create(&app, &ana, &[m]).await;
        assert_eq!(
            (r.status, r.code()),
            (404, "not_found"),
            "{state}: {}",
            r.body
        );
        refused.push(m);
    }
    // Own media in a state a post may not take.
    let failed = app.media.add(ana.id(), "post_image", "failed").await;
    let r = create(&app, &ana, &[failed]).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    refused.push(failed);
    let deleted = app.media.add(ana.id(), "post_image", "deleted").await;
    let r = create(&app, &ana, &[deleted]).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    // Another kind of medium.
    for purpose in ["avatar", "story_image", "reel_video"] {
        let m = app.media.add(ana.id(), purpose, "ready").await;
        let r = create(&app, &ana, &[m]).await;
        assert_eq!(
            (r.status, r.code()),
            (422, "validation_failed"),
            "{purpose}: {}",
            r.body
        );
        refused.push(m);
    }
    // The same medium twice, and eleven media.
    let twice = app.media.add(ana.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[twice, twice]).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    refused.push(twice);
    let mut eleven = Vec::new();
    for _ in 0..11 {
        eleven.push(app.media.add(ana.id(), "post_image", "ready").await);
    }
    let r = create(&app, &ana, &eleven).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    refused.extend(&eleven);
    // Own ready media mixed with a foreign one: nothing of it is kept.
    let own = app.media.add(ana.id(), "post_image", "ready").await;
    let foreign = app.media.add(bob.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[own, foreign]).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    refused.extend([own, foreign]);
    for m in &refused {
        let (_, attached, releases) = app.media.state(*m).await;
        assert!(!attached && releases == 0, "medium {m} was touched");
    }
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 0);
    // A medium already on a post cannot go on a second one.
    let used = app.media.add(ana.id(), "post_image", "ready").await;
    assert_eq!(create(&app, &ana, &[used]).await.status, 201);
    let r = create(&app, &ana, &[used]).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 1);
    assert_eq!(post_count(&app, &ana).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_author_deletes() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let private = seed_with(
        &app,
        "private_pam",
        Opts {
            private: true,
            state: 0,
        },
    )
    .await;
    let (m, public_post) = create_with(&app, &ana, "ready").await;
    let path = format!("/api/v1/posts/{}", public_post.id());
    let r = delete(&app, &path, &bob).await;
    assert_eq!((r.status, r.code()), (403, "forbidden"), "{}", r.body);
    // A post bob may not see answers 404 like a missing one.
    let (_, waiting) = create_with(&app, &ana, "processing").await;
    let p_private = published(&app, &private).await;
    let missing = delete(&app, "/api/v1/posts/987654321", &bob).await;
    for post in [waiting.id(), p_private] {
        let r = delete(&app, &format!("/api/v1/posts/{post}"), &bob).await;
        assert_eq!((r.status, &r.body), (404, &missing.body), "{post}");
    }
    block(&app, &ana, &bob).await;
    let r = delete(&app, &path, &bob).await;
    assert_eq!((r.status, &r.body), (404, &missing.body));
    // Nothing was released or changed.
    assert_eq!(app.media.releases(m).await, 0);
    assert_eq!(post_row(&app, public_post.id()).await.0, 1);
    assert_eq!(post_count(&app, &ana).await, 1);
    assert_eq!(delete(&app, &path, &ana).await.status, 204);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocked_authors_look_missing_on_every_route() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let blocker = seed(&app, "blocker").await;
    let blocked = seed(&app, "blocked").await;
    for u in [&blocker, &blocked] {
        follow_row(&app, &viewer, u).await;
    }
    let p_blocker = published(&app, &blocker).await;
    let p_blocked = published(&app, &blocked).await;
    block(&app, &blocker, &viewer).await;
    block(&app, &viewer, &blocked).await;
    let missing_post = get(&app, "/api/v1/posts/987654321", &viewer).await;
    let missing_user = get(&app, "/api/v1/users/987654321/posts", &viewer).await;
    let missing_delete = delete(&app, "/api/v1/posts/987654321", &viewer).await;
    assert_eq!(missing_post.status, 404);
    assert_eq!(missing_user.status, 404);
    for (author, post) in [(&blocker, p_blocker), (&blocked, p_blocked)] {
        let r = get(&app, &format!("/api/v1/posts/{post}"), &viewer).await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing_post.body),
            "{}",
            author.name
        );
        let r = get(&app, &format!("/api/v1/users/{}/posts", author.id), &viewer).await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing_user.body),
            "{}",
            author.name
        );
        let r = get(
            &app,
            &format!("/api/v1/users/{}/posts?kind=reels", author.id),
            &viewer,
        )
        .await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing_user.body),
            "{}",
            author.name
        );
        let r = delete(&app, &format!("/api/v1/posts/{post}"), &viewer).await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing_delete.body),
            "{}",
            author.name
        );
    }
    let home = home(&app, &viewer, 20, None).await;
    assert_eq!(home.ids(), Vec::<i64>::new(), "{}", home.body);
    let (user, _) = app
        .accounts
        .authenticate(&viewer.sid)
        .await
        .unwrap()
        .unwrap();
    let views = app
        .social
        .hydrate(
            Some(&user),
            &[Id::from_i64(p_blocker), Id::from_i64(p_blocked)],
        )
        .await
        .unwrap();
    assert!(views.is_empty());
    // Both authors still see their own posts.
    assert_eq!(
        get(&app, &format!("/api/v1/posts/{p_blocker}"), &blocker)
            .await
            .status,
        200
    );
    assert_eq!(
        get(&app, &format!("/api/v1/posts/{p_blocked}"), &blocked)
            .await
            .status,
        200
    );
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort_unstable();
    v[v.len() / 2]
}

/// The median answer time of a blocked target against a missing one, interleaved:
/// `SN_TIMING_SAMPLES` requests each (300 when unset) after 30 warm up rounds. THREAT-MODEL T11
/// records the gaps measured with 2,000 in release.
async fn timing_gap(
    app: &App,
    viewer: &User,
    method: &str,
    hidden: &str,
    missing: &str,
) -> (Duration, Duration) {
    let samples: usize = std::env::var("SN_TIMING_SAMPLES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for i in 0..samples + 30 {
        for (path, out) in [(hidden, &mut a), (missing, &mut b)] {
            let start = Instant::now();
            let r = send(&app.router, request(method, path, None, Some(&viewer.sid))).await;
            let took = start.elapsed();
            assert_eq!(r.status, 404);
            // The first 30 rounds warm the pools and caches.
            if i >= 30 {
                out.push(took);
            }
        }
    }
    (median(a), median(b))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocked_and_missing_answer_alike_in_time() {
    let _alone = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app(db).await;
    let viewer = seed(&app, "viewer").await;
    let blocker = seed(&app, "blocker").await;
    let p = published(&app, &blocker).await;
    block(&app, &blocker, &viewer).await;
    let mut worst = Duration::ZERO;
    for (method, hidden, missing) in [
        (
            "GET",
            format!("/api/v1/posts/{p}"),
            "/api/v1/posts/987654321".to_owned(),
        ),
        (
            "GET",
            format!("/api/v1/users/{}/posts", blocker.id),
            "/api/v1/users/987654321/posts".to_owned(),
        ),
        (
            "DELETE",
            format!("/api/v1/posts/{p}"),
            "/api/v1/posts/987654321".to_owned(),
        ),
    ] {
        let (h, m) = timing_gap(&app, &viewer, method, &hidden, &missing).await;
        eprintln!("T11 timing {method} {hidden}: blocked median {h:?}, missing median {m:?}");
        worst = worst.max(h.abs_diff(m));
    }
    assert!(worst < Duration::from_micros(300), "median gap {worst:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settle_while_the_post_transaction_is_open() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut rx = app.bus.subscribe();
    let m = app.media.add(ana.id(), "post_image", "processing").await;
    let (reached, release) = hold(&app, "attached");
    let creating = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create(&app, &ana, &[m]).await }
    });
    reached.notified().await;
    // The media service settles the asset while the post transaction holds its row.
    let settling = tokio::spawn({
        let app = app.clone();
        async move { settle_media(&app, m, "ready").await }
    });
    until_lock_wait(&app).await;
    release.notify_one();
    let r = creating.await.unwrap();
    settling.await.unwrap();
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["state"], "processing", "{}", r.body);
    assert_eq!(r.body["media"][0]["state"], "processing", "{}", r.body);
    // The settle committed after the post, so its job finds and publishes it.
    assert_eq!(drain_settled(&app).await, vec![Ok(())]);
    assert_eq!(post_row(&app, r.id()).await.0, 1);
    assert_eq!(published_events(&events(&mut rx), r.id()), 1);
    assert_eq!(post_count(&app, &ana).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_matches_the_committed_post() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let first = app.media.add(ana.id(), "post_image", "ready").await;
    let second = app.media.add(ana.id(), "post_image", "processing").await;
    let (reached, release) = hold(&app, "attached");
    let one = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create(&app, &ana, &[first]).await }
    });
    reached.notified().await;
    // The second post reads its medium as processing, then waits on the author's lock.
    let two = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create(&app, &ana, &[second]).await }
    });
    until_lock_wait(&app).await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {second}"),
    )
    .await;
    release.notify_one();
    assert_eq!(one.await.unwrap().status, 201);
    let r = two.await.unwrap();
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(post_row(&app, r.id()).await.0, 1);
    assert_eq!(r.body["state"], "published", "{}", r.body);
    assert_eq!(r.body["media"][0]["state"], "ready", "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settle_is_idempotent_and_ignores_deleted_posts() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut rx = app.bus.subscribe();
    let (m, r) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    let payload = json!({"media_id": m.to_string()});
    for _ in 0..3 {
        assert_eq!(run_settled_payload(&app, payload.clone()).await, Ok(()));
    }
    let feed_id = post_row(&app, r.id()).await.1;
    assert_eq!(published_events(&events(&mut rx), r.id()), 1);
    assert_eq!(counter(&app.metrics, "sn_social_posts_published_total"), 1);
    assert_eq!(post_count(&app, &ana).await, 1);
    // Twice in parallel.
    let (m2, r2) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m2}"),
    )
    .await;
    let payload2 = json!({"media_id": m2.to_string()});
    let (a, b) = tokio::join!(
        run_settled_payload(&app, payload2.clone()),
        run_settled_payload(&app, payload2.clone())
    );
    assert_eq!((a, b), (Ok(()), Ok(())));
    assert_eq!(published_events(&events(&mut rx), r2.id()), 1);
    assert_eq!(post_count(&app, &ana).await, 2);
    assert_eq!(post_row(&app, r.id()).await.1, feed_id, "the feed id moved");
    // After the post was deleted, a settle changes nothing.
    let (m3, r3) = create_with(&app, &ana, "processing").await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{}", r3.id()), &ana)
            .await
            .status,
        204
    );
    assert_eq!(
        run_settled_payload(&app, json!({"media_id": m3.to_string()})).await,
        Ok(())
    );
    assert_eq!(post_row(&app, r3.id()).await, (3, None, false));
    assert_eq!(published_events(&events(&mut rx), r3.id()), 0);
    assert_eq!(app.media.releases(m3).await, 1);
    assert_eq!(post_count(&app, &ana).await, 2);
    assert_eq!(counter(&app.metrics, "sn_social_posts_published_total"), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_racing_a_publish_settles_one_way() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut rx = app.bus.subscribe();
    // The publish holds the post, the delete waits, then sees a published post.
    let (m, r) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    let (reached, release) = hold(&app, "settle_locked");
    let settling = tokio::spawn({
        let app = app.clone();
        async move { run_settled_payload(&app, json!({"media_id": m.to_string()})).await }
    });
    reached.notified().await;
    let deleting = tokio::spawn({
        let (app, ana, path) = (
            app.clone(),
            ana.clone(),
            format!("/api/v1/posts/{}", r.id()),
        );
        async move { delete(&app, &path, &ana).await }
    });
    until_lock_wait(&app).await;
    release.notify_one();
    assert_eq!(settling.await.unwrap(), Ok(()));
    assert_eq!(deleting.await.unwrap().status, 204);
    assert_eq!(post_row(&app, r.id()).await.0, 3);
    assert_eq!(post_count(&app, &ana).await, 0);
    assert_eq!(app.media.releases(m).await, 1);
    let evs = events(&mut rx);
    assert_eq!(
        (published_events(&evs, r.id()), gone_events(&evs, r.id())),
        (1, 1)
    );
    // The delete holds the post, the publish waits, then finds it deleted.
    let (m, r) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    let (reached, release) = hold(&app, "delete_locked");
    let deleting = tokio::spawn({
        let (app, ana, path) = (
            app.clone(),
            ana.clone(),
            format!("/api/v1/posts/{}", r.id()),
        );
        async move { delete(&app, &path, &ana).await }
    });
    reached.notified().await;
    let settling = tokio::spawn({
        let app = app.clone();
        async move { run_settled_payload(&app, json!({"media_id": m.to_string()})).await }
    });
    until_lock_wait(&app).await;
    release.notify_one();
    assert_eq!(deleting.await.unwrap().status, 204);
    assert_eq!(settling.await.unwrap(), Ok(()));
    assert_eq!(post_row(&app, r.id()).await, (3, None, false));
    assert_eq!(post_count(&app, &ana).await, 0);
    assert_eq!(app.media.releases(m).await, 1);
    let evs = events(&mut rx);
    assert_eq!(
        (published_events(&evs, r.id()), gone_events(&evs, r.id())),
        (0, 1)
    );
    assert_eq!(counter(&app.metrics, "sn_social_posts_published_total"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thirty_two_parallel_posts_meet_the_day_limit() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut media = Vec::new();
    for _ in 0..32 {
        media.push(app.media.add(ana.id(), "post_image", "ready").await);
    }
    let tasks: Vec<_> = media
        .iter()
        .map(|m| {
            let (app, ana, m) = (app.clone(), ana.clone(), *m);
            tokio::spawn(async move { create(&app, &ana, &[m]).await })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tasks {
        let r = t.await.unwrap();
        if r.status == 429 {
            assert_eq!(
                r.body["error"]["extra"]["limit"], "posts_per_day",
                "{}",
                r.body
            );
        }
        codes.push(r.status);
    }
    let created = codes.iter().filter(|c| **c == 201).count();
    let limited = codes.iter().filter(|c| **c == 429).count();
    eprintln!("32 parallel posts: {created} created, {limited} refused");
    assert_eq!((created, limited), (30, 2), "{codes:?}");
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 30);
    assert_eq!(post_count(&app, &ana).await, 30);
    let attached = scalar_i64(&app, "SELECT count(*) FROM fake_media WHERE attached").await;
    assert_eq!(attached, 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn feed_ids_increase_in_commit_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    // Ana's publish has minted its feed id and is about to commit.
    let (reached, release) = hold(&app, "committing");
    let first = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create_with(&app, &ana, "ready").await.1 }
    });
    reached.notified().await;
    let second = tokio::spawn({
        let (app, bob) = (app.clone(), bob.clone());
        async move { create_with(&app, &bob, "ready").await.1 }
    });
    let waited = waits_within(&app, Duration::from_secs(5)).await;
    let bob_before_ana = scalar_i64(
        &app,
        &format!("SELECT count(*) FROM posts WHERE author_id = {}", bob.id),
    )
    .await;
    release.notify_one();
    let (a, b) = (first.await.unwrap(), second.await.unwrap());
    assert!(
        waited,
        "a second publish did not wait for the first to commit"
    );
    assert_eq!(bob_before_ana, 0, "a later feed id became visible first");
    let fa = post_row(&app, a.id()).await.1.unwrap();
    let fb = post_row(&app, b.id()).await.1.unwrap();
    assert!(fa < fb, "{fa} >= {fb}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_never_sees_a_smaller_feed_id_appear() {
    let (_slot, app) = db_app!();
    let mut authors = Vec::new();
    for i in 0..6 {
        authors.push(seed(&app, &format!("author_{i}")).await);
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = tokio::spawn({
        let (app, done) = (app.clone(), done.clone());
        async move {
            let (mut seen, mut max, mut reads, mut late) =
                (HashSet::new(), 0_i64, 0_u64, Vec::new());
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let ids: Vec<i64> = sqlx::query_scalar(
                    "SELECT feed_id FROM posts WHERE state = 1 ORDER BY feed_id",
                )
                .fetch_all(&app.db.owner)
                .await
                .unwrap();
                reads += 1;
                let mut new_max = max;
                for f in ids {
                    if seen.insert(f) {
                        if f < max {
                            late.push(f);
                        }
                        new_max = new_max.max(f);
                    }
                }
                max = new_max;
            }
            (reads, seen.len(), late)
        }
    });
    let writers: Vec<_> = authors
        .iter()
        .map(|a| {
            let (app, a) = (app.clone(), a.clone());
            tokio::spawn(async move {
                for _ in 0..8 {
                    published(&app, &a).await;
                }
            })
        })
        .collect();
    for w in writers {
        w.await.unwrap();
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let (reads, seen, late) = reader.await.unwrap();
    eprintln!(
        "feed order: {reads} reads saw {seen} posts appear, {} below an earlier one",
        late.len()
    );
    assert!(reads > 5, "the reader barely ran");
    assert_eq!(late, Vec::<i64>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_pages_without_gaps_while_posts_come_and_go() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let authors = [
        seed(&app, "aa_one").await,
        seed(&app, "bb_two").await,
        seed(&app, "cc_three").await,
    ];
    for a in &authors {
        follow_row(&app, &viewer, a).await;
    }
    let mut expected = Vec::new();
    let mut owner = std::collections::HashMap::new();
    for i in 0..30 {
        let a = &authors[i % 3];
        let p = published(&app, a).await;
        owner.insert(p, a.clone());
        expected.push(p);
    }
    expected.reverse();
    let (mut seen, mut cursor, mut pages, mut fresh) = (Vec::new(), None::<String>, 0, Vec::new());
    loop {
        let r = home(&app, &viewer, 4, cursor.as_deref()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        seen.extend(r.ids());
        pages += 1;
        cursor = r.cursor();
        if cursor.is_none() {
            break;
        }
        assert!(pages < 20, "the feed did not end");
        // Between pages: a new post above the cursor, a delete below it, a delete above it.
        fresh.push(published(&app, &authors[pages % 3]).await);
        let pos = expected
            .iter()
            .position(|p| *p == *seen.last().unwrap())
            .unwrap();
        if let Some(below) = expected.get(pos + 2).copied() {
            let who = &owner[&below];
            assert_eq!(
                delete(&app, &format!("/api/v1/posts/{below}"), who)
                    .await
                    .status,
                204
            );
            expected.remove(pos + 2);
        }
        let above = seen[0];
        if post_row(&app, above).await.0 == 1 {
            let who = &owner[&above];
            assert_eq!(
                delete(&app, &format!("/api/v1/posts/{above}"), who)
                    .await
                    .status,
                204
            );
        }
    }
    let distinct: HashSet<i64> = seen.iter().copied().collect();
    assert_eq!(distinct.len(), seen.len(), "a post came twice");
    assert_eq!(seen, expected, "the pages skipped or reordered a post");
    assert!(fresh.iter().all(|p| !distinct.contains(p)));
    eprintln!(
        "churn paging: {pages} pages, {} posts, {} published meanwhile",
        seen.len(),
        fresh.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_delete_releases_nothing() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut rx = app.bus.subscribe();
    let a = app.media.add(ana.id(), "post_image", "ready").await;
    let b = app.media.add(ana.id(), "post_image", "ready").await;
    let r = create(&app, &ana, &[a, b]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let path = format!("/api/v1/posts/{}", r.id());
    // `a` is released first, then the release of `b` fails.
    let first = a.min(b);
    let second = a.max(b);
    app.media
        .fail_release
        .lock()
        .unwrap()
        .insert(second.as_i64());
    let d = delete(&app, &path, &ana).await;
    assert_eq!(d.status, 500, "{}", d.body);
    assert_eq!(app.media.state(first).await, ("ready".to_owned(), true, 0));
    assert_eq!(app.media.state(second).await, ("ready".to_owned(), true, 0));
    assert_eq!(post_row(&app, r.id()).await.0, 1);
    assert_eq!(post_count(&app, &ana).await, 1);
    assert_eq!(gone_events(&events(&mut rx), r.id()), 0);
    app.media.fail_release.lock().unwrap().clear();
    assert_eq!(delete(&app, &path, &ana).await.status, 204);
    assert_eq!(
        (app.media.releases(a).await, app.media.releases(b).await),
        (1, 1)
    );
    assert_eq!(gone_events(&events(&mut rx), r.id()), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_counts_match_the_posts_under_concurrency() {
    let (_slot, app) = db_app!();
    let mut authors = Vec::new();
    for i in 0..4 {
        authors.push(seed(&app, &format!("writer_{i}")).await);
    }
    let tasks: Vec<_> = authors
        .iter()
        .map(|a| {
            let (app, a) = (app.clone(), a.clone());
            tokio::spawn(async move {
                let mut waiting = Vec::new();
                for i in 0..8 {
                    let (m, r) =
                        create_with(&app, &a, if i % 3 == 0 { "processing" } else { "ready" })
                            .await;
                    assert_eq!(r.status, 201, "{}", r.body);
                    if i % 3 == 0 {
                        waiting.push((m, r.id()));
                    } else if i % 2 == 1 {
                        let d = delete(&app, &format!("/api/v1/posts/{}", r.id()), &a).await;
                        assert_eq!(d.status, 204, "{}", d.body);
                    }
                }
                // Settle the waiting posts while deleting every other one, in parallel.
                let mut jobs = Vec::new();
                for (n, (m, post)) in waiting.into_iter().enumerate() {
                    exec(
                        &app,
                        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
                    )
                    .await;
                    let (app2, a2) = (app.clone(), a.clone());
                    jobs.push(tokio::spawn(async move {
                        let settle = run_settled_payload(&app2, json!({"media_id": m.to_string()}));
                        if n % 2 == 0 {
                            let path = format!("/api/v1/posts/{post}");
                            let (s, d) = tokio::join!(settle, delete(&app2, &path, &a2));
                            assert_eq!(s, Ok(()));
                            assert_eq!(d.status, 204);
                        } else {
                            assert_eq!(settle.await, Ok(()));
                        }
                    }));
                }
                for j in jobs {
                    j.await.unwrap();
                }
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    for a in &authors {
        let truth = scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM posts WHERE author_id = {} AND state = 1",
                a.id
            ),
        )
        .await;
        assert_eq!(post_count(&app, a).await, truth, "{}", a.name);
    }
    let posts = scalar_i64(&app, "SELECT count(*) FROM posts").await;
    let counters = scalar_i64(
        &app,
        "SELECT count(*) FROM post_counters c JOIN posts p ON p.id = c.post_id \
         WHERE c.like_count = 0 AND c.comment_count = 0 AND c.view_count = 0 AND c.completion_count = 0",
    )
    .await;
    assert_eq!((posts, counters), (32, 32));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn avatar_takes_only_a_ready_avatar_medium() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let put = |m: Option<Id>| {
        let (app, ana) = (app.clone(), ana.clone());
        async move {
            put_json(
                &app,
                "/api/v1/me/avatar",
                &json!({"media_id": m.map(|m| m.to_string())}),
                &ana,
            )
            .await
        }
    };
    let foreign = app.media.add(bob.id(), "avatar", "ready").await;
    let r = put(Some(foreign)).await;
    assert_eq!((r.status, r.code()), (404, "not_found"), "{}", r.body);
    let wrong = app.media.add(ana.id(), "post_image", "ready").await;
    let r = put(Some(wrong)).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    let processing = app.media.add(ana.id(), "avatar", "processing").await;
    let r = put(Some(processing)).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    let failed = app.media.add(ana.id(), "avatar", "failed").await;
    let r = put(Some(failed)).await;
    assert_eq!(
        (r.status, r.code()),
        (422, "validation_failed"),
        "{}",
        r.body
    );
    for m in [foreign, wrong, processing, failed] {
        assert!(!app.media.state(m).await.1, "{m} stayed attached");
    }
    let first = app.media.add(ana.id(), "avatar", "ready").await;
    let r = put(Some(first)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body["avatar"]["thumbhash"].is_string(), "{}", r.body);
    // Setting it again changes and releases nothing.
    assert_eq!(put(Some(first)).await.status, 200);
    assert_eq!(app.media.state(first).await, ("ready".to_owned(), true, 0));
    let second = app.media.add(ana.id(), "avatar", "ready").await;
    assert_eq!(put(Some(second)).await.status, 200);
    assert_eq!(app.media.releases(first).await, 1);
    // A medium on a post, or one released, cannot become the avatar.
    let r = put(Some(first)).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = put(None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body["avatar"].is_null(), "{}", r.body);
    assert_eq!(app.media.releases(second).await, 1);
    let current = scalar_i64(
        &app,
        &format!("SELECT count(*) FROM users WHERE id = {} AND avatar_media_id IS NULL AND avatar IS NULL", ana.id),
    )
    .await;
    assert_eq!(current, 1);
}
