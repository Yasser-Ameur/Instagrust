//! The findings of the gate and design review: the author's own waiting and
//! failed posts, the way out for a stranded post, the publish lock's wait, deletes by someone
//! else, the read and delete rate rules, one snapshot per home page, the day rule's server
//! failures, notifications, removed posts, object bodies, the avatar's lock, and answers that
//! state the locked media.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sn_core::Id;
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

fn ids_of(v: &Value) -> Vec<i64> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|p| p["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn has_sweep(app: &App) -> bool {
    app.social
        .handlers()
        .iter()
        .any(|h| h.kind() == "posts.sweep")
}

/// Moves medium `m` to failed with `code`, then runs its settle.
async fn fail_medium(app: &App, m: Id, code: &str) {
    exec(
        app,
        &format!("UPDATE fake_media SET state = 'failed', failure = '{code}' WHERE id = {m}"),
    )
    .await;
    assert_eq!(
        run_settled_payload(app, json!({"media_id": m.to_string()})).await,
        Ok(())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn author_sees_own_waiting_and_failed_posts() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    follow_row(&app, &bob, &ana).await;
    let first = published(&app, &ana).await;
    let (_, waiting) = create_with(&app, &ana, "processing").await;
    let (fm, failed) = create_with(&app, &ana, "processing").await;
    fail_medium(&app, fm, "corrupt").await;
    let removed = published(&app, &ana).await;
    exec(
        &app,
        &format!("UPDATE posts SET state = 2 WHERE id = {removed}"),
    )
    .await;
    let second = published(&app, &ana).await;
    let path = format!("/api/v1/users/{}/posts", ana.id);
    let own = get(&app, &path, &ana).await;
    assert_eq!(own.status, 200, "{}", own.body);
    assert_eq!(
        ids_of(&own.body["unpublished"]),
        vec![failed.id(), waiting.id()],
        "{}",
        own.body
    );
    assert_eq!(own.body["unpublished"][0]["state"], "failed");
    assert_eq!(own.body["unpublished"][0]["media"][0]["failure"], "corrupt");
    assert_eq!(own.body["unpublished"][1]["state"], "processing");
    // The published page and its cursor are what any other viewer gets.
    let other = get(&app, &path, &bob).await;
    assert_eq!(own.ids(), vec![second, first]);
    assert_eq!(other.ids(), own.ids());
    assert_eq!(other.body.as_object().unwrap().len(), 2, "{}", other.body);
    assert!(other.body.get("unpublished").is_none());
    // Later pages do not carry it.
    let page = get(&app, &format!("{path}?limit=1"), &ana).await;
    assert_eq!(ids_of(&page.body["unpublished"]).len(), 2);
    let next = get(
        &app,
        &format!("{path}?limit=1&cursor={}", page.cursor().unwrap()),
        &ana,
    )
    .await;
    assert_eq!(next.ids(), vec![first]);
    assert!(next.body.get("unpublished").is_none(), "{}", next.body);
    // An author with none gets the same shape as anyone else.
    published(&app, &bob).await;
    let bobs = get(&app, &format!("/api/v1/users/{}/posts", bob.id), &bob).await;
    assert_eq!(bobs.body.as_object().unwrap().len(), 2, "{}", bobs.body);
    // At most 50, the newest.
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, author_id, kind, state, caption) \
             SELECT 900000000000 + g, {}, 1, 4, '' FROM generate_series(1, 60) g",
            ana.id
        ),
    )
    .await;
    let capped = get(&app, &path, &ana).await;
    let ids = ids_of(&capped.body["unpublished"]);
    assert_eq!(ids.len(), 50);
    assert_eq!(ids[0], 900_000_000_060);
}

/// Enqueues `media.settled` for `m` with one attempt only.
async fn enqueue_once(app: &App, m: Id) {
    let mut tx = app.db.app.begin().await.unwrap();
    app.jobs
        .enqueue(
            &mut tx,
            sn_jobs::NewJob {
                kind: "media.settled",
                dedup_key: format!("settled:{m}"),
                payload: json!({"media_id": m.to_string()}),
                delay: Duration::ZERO,
                owner_id: None,
                max_attempts: 1,
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dead_settle_job_is_swept_and_publishes() {
    let (_slot, app) = db_app!();
    assert!(has_sweep(&app), "no posts.sweep handler");
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    enqueue_once(&app, m).await;
    // The database refuses the publish for longer than the job's attempts last.
    let lock = hold_publish_lock(&app).await;
    let drained = tokio::time::timeout(Duration::from_secs(10), drain_settled(&app)).await;
    assert!(drained.is_ok(), "the settle waited on the publish lock");
    assert_eq!(drained.unwrap().len(), 1);
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM jobs WHERE kind = 'media.settled' AND state = 3"
        )
        .await,
        1
    );
    assert_eq!(post_row(&app, r.id()).await.0, 0);
    release_locks(lock).await;
    // A sweep leaves a post younger than its age alone, then settles it.
    assert_eq!(run_handler(&app, "posts.sweep", json!({})).await, Ok(()));
    assert_eq!(post_row(&app, r.id()).await.0, 0);
    exec(
        &app,
        &format!(
            "UPDATE posts SET created_at = now() - interval '11 minutes' WHERE id = {}",
            r.id()
        ),
    )
    .await;
    assert_eq!(run_handler(&app, "posts.sweep", json!({})).await, Ok(()));
    assert_eq!(post_row(&app, r.id()).await.0, 1);
    assert_eq!(post_count(&app, &ana).await, 1);
    assert_eq!(
        counter(
            &app.metrics,
            "sn_social_posts_swept_total{outcome=\"settled\"}"
        ),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_medium_that_never_settles_fails_its_post_once() {
    let (_slot, app) = db_app!();
    assert!(has_sweep(&app), "no posts.sweep handler");
    let ana = seed(&app, "ana").await;
    let (_, old) = create_with(&app, &ana, "processing").await;
    let (_, young) = create_with(&app, &ana, "processing").await;
    exec(
        &app,
        &format!(
            "UPDATE posts SET created_at = now() - interval '25 hours' WHERE id = {}",
            old.id()
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "UPDATE posts SET created_at = now() - interval '1 hour' WHERE id = {}",
            young.id()
        ),
    )
    .await;
    for _ in 0..2 {
        assert_eq!(run_handler(&app, "posts.sweep", json!({})).await, Ok(()));
    }
    assert_eq!(post_row(&app, old.id()).await.0, 4);
    assert_eq!(post_row(&app, young.id()).await.0, 0);
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM posts WHERE id = {} AND failed_by_server",
                old.id()
            )
        )
        .await,
        1
    );
    assert_eq!(counter(&app.metrics, "sn_social_posts_failed_total"), 1);
    assert_eq!(
        counter(
            &app.metrics,
            "sn_social_posts_swept_total{outcome=\"stranded\"}"
        ),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_publish_lock_fails_publishes_fast_and_reads_stay_up() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let viewer = seed(&app, "viewer").await;
    let p = published(&app, &ana).await;
    // Six authors: one author's creations run one at a time under the creation lock by design.
    let mut writers = Vec::new();
    for i in 0..6 {
        let w = seed(&app, &format!("writer{i}")).await;
        let m = app.media.add(w.id(), "post_image", "ready").await;
        writers.push((w, m));
    }
    let lock = hold_publish_lock(&app).await;
    let started = Instant::now();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        release_locks(lock).await;
    });
    let creates: Vec<_> = writers
        .iter()
        .map(|(w, m)| {
            let (app, w, m) = (app.clone(), w.clone(), *m);
            tokio::spawn(async move {
                let t = Instant::now();
                (create(&app, &w, &[m]).await, t.elapsed())
            })
        })
        .collect();
    let reads: Vec<_> = (0..32)
        .map(|_| {
            let (app, viewer) = (app.clone(), viewer.clone());
            tokio::spawn(async move {
                let t = Instant::now();
                let r = get(&app, &format!("/api/v1/posts/{p}"), &viewer).await;
                (r.status, t.elapsed())
            })
        })
        .collect();
    let mut worst_read = Duration::ZERO;
    for r in reads {
        let (status, took) = r.await.unwrap();
        assert_eq!(status, 200);
        worst_read = worst_read.max(took);
    }
    let mut worst_create = Duration::ZERO;
    for c in creates {
        let (r, took) = c.await.unwrap();
        assert_eq!((r.status, r.code()), (503, "unavailable"), "{}", r.body);
        assert!(r.headers.contains_key("retry-after"), "{:?}", r.headers);
        worst_create = worst_create.max(took);
    }
    eprintln!(
        "publish lock held 4 s: 32 reads 200, worst {worst_read:?}; 6 publishes 503, worst {worst_create:?}; all answered after {:?}",
        started.elapsed()
    );
    assert!(
        worst_create < Duration::from_millis(2500),
        "{worst_create:?}"
    );
    releaser.await.unwrap();
    // Nothing was kept of the refused posts.
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_by_someone_else_takes_no_row_lock() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let carl = seed(&app, "carl").await;
    let p = published(&app, &ana).await;
    block(&app, &ana, &carl).await;
    let mut tx = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM posts WHERE id = $1 FOR UPDATE")
        .bind(p)
        .execute(&mut *tx)
        .await
        .unwrap();
    let path = format!("/api/v1/posts/{p}");
    let seen = tokio::time::timeout(Duration::from_secs(3), delete(&app, &path, &bob)).await;
    assert!(
        seen.is_ok(),
        "a delete by another user waited on the post's row"
    );
    assert_eq!(seen.unwrap().status, 403);
    let hidden = tokio::time::timeout(Duration::from_secs(3), delete(&app, &path, &carl)).await;
    assert!(
        hidden.is_ok(),
        "a delete of a hidden post waited on its row"
    );
    assert_eq!(hidden.unwrap().status, 404);
    tx.rollback().await.unwrap();
    assert_eq!(post_row(&app, p).await.0, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn post_reads_and_deletes_are_rate_limited() {
    let _slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &real_rules()).await;
    let ana = seed(&app, "ana").await;
    let viewer = seed(&app, "viewer").await;
    let p = published(&app, &ana).await;
    // graph_read: burst 120.
    let mut codes = Vec::new();
    for _ in 0..121 {
        codes.push(
            get(&app, &format!("/api/v1/posts/{p}"), &viewer)
                .await
                .status,
        );
    }
    assert_eq!(
        codes.iter().filter(|c| **c == 200).count(),
        120,
        "{codes:?}"
    );
    let r = get(&app, &format!("/api/v1/posts/{p}"), &viewer).await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    let r = get(&app, &format!("/api/v1/users/{}/posts", ana.id), &viewer).await;
    assert_eq!(r.status, 429, "{}", r.body);
    // post_delete: burst 20.
    let mut codes = Vec::new();
    for _ in 0..21 {
        codes.push(
            delete(&app, "/api/v1/posts/987654321", &viewer)
                .await
                .status,
        );
    }
    assert_eq!(codes.iter().filter(|c| **c == 404).count(), 20, "{codes:?}");
    assert_eq!(codes[20], 429, "{codes:?}");
    assert_eq!(
        counter(
            &app.metrics,
            "sn_rate_limited_total{action=\"post_delete\"}"
        ),
        1
    );
}

/// A seam that, at every `home_window` of a page, counts the hit and runs `inject` before the
/// page goes on to its window end and probe. `inject` holds the app only weakly: the app holds
/// the seam, so a strong reference would keep the test database alive past the test.
fn inject_at_window(
    hits: Arc<std::sync::atomic::AtomicUsize>,
    inject: Arc<dyn Fn() -> sn_core::BoxFut<'static, ()> + Send + Sync>,
) -> sn_social::Seam {
    Arc::new(move |p| {
        let (hits, inject) = (hits.clone(), inject.clone());
        Box::pin(async move {
            if p == "home_window" {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                inject().await;
            }
        })
    })
}

/// Posts straight into the feed order, feed ids `base + 1` up to `base + n`: those for which
/// `followee_at(g)` holds are the followee's, the rest the stranger's.
async fn lay_out(app: &App, followee: &User, stranger: &User, n: i64, followee_when: &str) {
    exec(
        app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
             SELECT 900000000000 + g, 1000 + g, \
               CASE WHEN {followee_when} THEN {} ELSE {} END, 1, 1, '', now() \
             FROM generate_series(1, {n}) g",
            followee.id, stranger.id
        ),
    )
    .await;
}

/// The followee's posts, newest first.
async fn followee_feed(app: &App, followee: &User) -> Vec<i64> {
    sqlx::query_scalar("SELECT id FROM posts WHERE author_id = $1 ORDER BY feed_id DESC")
        .bind(followee.id)
        .fetch_all(&app.db.owner)
        .await
        .unwrap()
}

/// A post published between the window and the probe of a first page: without one snapshot the
/// window's end moves up one row and the followee's newest post, the window's last row, comes
/// back again from the probe.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_pages_hold_one_snapshot_under_publishes() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let followee = seed(&app, "followed").await;
    let stranger = seed(&app, "stranger").await;
    let late = seed(&app, "late").await;
    follow_row(&app, &viewer, &followee).await;
    // From the top: 255 stranger posts, then the followee's 6, so the window of 256 ends at the
    // followee's newest.
    lay_out(&app, &followee, &stranger, 261, "g <= 6").await;
    let want: Vec<i64> = followee_feed(&app, &followee).await[..3].to_vec();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let injected = Arc::new(std::sync::Mutex::new(Vec::new()));
    let inject: Arc<dyn Fn() -> sn_core::BoxFut<'static, ()> + Send + Sync> = {
        let (app, late, injected) = (Arc::downgrade(&app), late.clone(), injected.clone());
        Arc::new(move || {
            let (app, late, injected) = (app.clone(), late.clone(), injected.clone());
            Box::pin(async move {
                let app = app.upgrade().expect("the test holds the app");
                let id = published(&app, &late).await;
                injected.lock().unwrap().push(id);
            })
        })
    };
    app.social
        .set_seam(Some(inject_at_window(hits.clone(), inject)));
    let pages = 20;
    for page in 0..pages {
        let got: Vec<i64> = app
            .social
            .followee_posts(viewer.id(), None, 3)
            .await
            .unwrap()
            .iter()
            .map(|m| m.post_id.as_i64())
            .collect();
        assert_eq!(got, want, "page {page}: a duplicate or a short page");
        // The injected post goes again, so every page meets the same layout.
        let id = injected.lock().unwrap().pop().unwrap();
        exec(&app, &format!("DELETE FROM posts WHERE id = {id}")).await;
    }
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), pages);
}

/// A hard delete between the window and the probe of every page: without one snapshot the
/// window's end moves down one row onto the followee's next post, which the probe then skips.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_pages_hold_one_snapshot_under_hard_deletes() {
    let (_slot, app) = db_app!();
    let viewer = seed(&app, "viewer").await;
    let followee = seed(&app, "followed").await;
    let stranger = seed(&app, "stranger").await;
    follow_row(&app, &viewer, &followee).await;
    // 9 followee posts, each with 256 stranger posts right above it: below any page's cursor the
    // window of 256 holds strangers only, and the followee's next post is the 257th row.
    lay_out(&app, &followee, &stranger, 9 * 257, "(g - 1) % 257 = 0").await;
    let want = followee_feed(&app, &followee).await;
    assert_eq!(want.len(), 9);
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cursor = Arc::new(std::sync::atomic::AtomicI64::new(i64::MAX));
    let inject: Arc<dyn Fn() -> sn_core::BoxFut<'static, ()> + Send + Sync> = {
        let (app, cursor) = (Arc::downgrade(&app), cursor.clone());
        Arc::new(move || {
            let (app, cursor) = (app.clone(), cursor.clone());
            Box::pin(async move {
                let app = app.upgrade().expect("the test holds the app");
                let below = cursor.load(std::sync::atomic::Ordering::SeqCst);
                exec(
                    &app,
                    &format!(
                        "DELETE FROM posts WHERE id = (SELECT id FROM posts \
                         WHERE feed_id < {below} ORDER BY feed_id DESC LIMIT 1)"
                    ),
                )
                .await;
            })
        })
    };
    app.social
        .set_seam(Some(inject_at_window(hits.clone(), inject)));
    let (mut got, mut calls, mut before) = (Vec::new(), 0, None);
    loop {
        cursor.store(
            before.map_or(i64::MAX, Id::as_i64),
            std::sync::atomic::Ordering::SeqCst,
        );
        let page = app
            .social
            .followee_posts(viewer.id(), before, 3)
            .await
            .unwrap();
        calls += 1;
        if page.is_empty() {
            break;
        }
        assert_eq!(page.len(), 3, "call {calls}: a short page");
        before = page.last().map(|m| m.feed_id);
        got.extend(page.iter().map(|m| m.post_id.as_i64()));
        assert!(calls <= 10, "the pages never ended");
    }
    assert_eq!(got, want, "a post skipped or repeated");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn day_rule_skips_server_failures_only() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    for _ in 0..27 {
        published(&app, &ana).await;
    }
    let (timeout, _) = create_with(&app, &ana, "processing").await;
    fail_medium(&app, timeout, "timeout").await;
    let (internal, _) = create_with(&app, &ana, "processing").await;
    fail_medium(&app, internal, "internal").await;
    let (corrupt, _) = create_with(&app, &ana, "processing").await;
    fail_medium(&app, corrupt, "corrupt").await;
    // 30 created; the two server failures leave room for two more.
    for _ in 0..2 {
        let (_, r) = create_with(&app, &ana, "ready").await;
        assert_eq!(r.status, 201, "{}", r.body);
    }
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!((r.status, r.code()), (429, "rate_limited"), "{}", r.body);
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM posts WHERE author_id = {} AND failed_by_server",
                ana.id
            )
        )
        .await,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_post_deletes_every_notification_about_it() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let p = published(&app, &ana).await;
    exec(
        &app,
        &format!(
            "INSERT INTO notifications (id, user_id, kind, actor_id, post_id) VALUES \
             (1, {a}, 1, {b}, {p}), (2, {b}, 2, {a}, {p}), (3, {b}, 2, {a}, NULL)",
            a = ana.id,
            b = bob.id
        ),
    )
    .await;
    assert_eq!(
        delete(&app, &format!("/api/v1/posts/{p}"), &ana)
            .await
            .status,
        204
    );
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notifications WHERE post_id = {p}")
        )
        .await,
        0
    );
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM notifications").await,
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_author_deletes_a_removed_post() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "ready").await;
    exec(
        &app,
        &format!("UPDATE posts SET state = 2 WHERE id = {}", r.id()),
    )
    .await;
    let path = format!("/api/v1/posts/{}", r.id());
    assert_eq!(get(&app, &path, &ana).await.body["state"], "removed");
    assert_eq!(delete(&app, &path, &ana).await.status, 204);
    assert_eq!(post_row(&app, r.id()).await.0, 3);
    assert_eq!(app.media.releases(m).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bodies_must_be_json_objects() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let m = app.media.add(ana.id(), "post_image", "ready").await;
    let av = app.media.add(ana.id(), "avatar", "ready").await;
    for body in [
        json!(["photo", "x", [m.to_string()]]),
        json!("photo"),
        json!(1),
        Value::Null,
    ] {
        let r = post_json(&app, "/api/v1/posts", &body, &ana).await;
        assert_eq!(
            (r.status, r.code()),
            (400, "bad_request"),
            "{body}: {}",
            r.body
        );
    }
    let r = put_json(&app, "/api/v1/me/avatar", &json!([av.to_string()]), &ana).await;
    assert_eq!((r.status, r.code()), (400, "bad_request"), "{}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM posts").await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn avatar_and_post_on_one_medium_never_deadlock() {
    let (_slot, app) = db_app!();
    let mut failures = Vec::new();
    for i in 0..200 {
        let user = seed(&app, &format!("racer{i}")).await;
        let m = app.media.add(user.id(), "post_image", "ready").await;
        let body = json!({"media_id": m.to_string()});
        let one = [m];
        let (a, p) = tokio::join!(
            put_json(&app, "/api/v1/me/avatar", &body, &user),
            create(&app, &user, &one),
        );
        if a.status >= 500 || p.status >= 500 {
            failures.push((i, a.status, p.status));
        }
    }
    assert_eq!(failures, Vec::<(i32, u16, u16)>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_states_the_locked_media() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let first = app.media.add(ana.id(), "post_image", "ready").await;
    let second = app.media.add(ana.id(), "post_image", "ready").await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social
        .set_seam(Some(hold_at("attached", reached.clone(), release.clone())));
    let one = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create(&app, &ana, &[first]).await }
    });
    reached.notified().await;
    let two = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { create(&app, &ana, &[second]).await }
    });
    until_lock_wait(&app).await;
    // The second medium's size changes after its view was read, before its row is locked.
    exec(
        &app,
        &format!("UPDATE fake_media SET width = 2000 WHERE id = {second}"),
    )
    .await;
    release.notify_one();
    assert_eq!(one.await.unwrap().status, 201);
    let r = two.await.unwrap();
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["media"][0]["width"], 2000, "{}", r.body);
}

/// Whether post `p` is marked failed by the server.
async fn by_server(app: &App, p: i64) -> i64 {
    scalar_i64(
        app,
        &format!("SELECT count(*) FROM posts WHERE id = {p} AND failed_by_server"),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_failure_does_not_depend_on_settle_order() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    // Each case: the codes of the two media, in the order they fail, and the expected mark.
    for (first, second, want) in [
        ("timeout", "corrupt", 0),
        ("corrupt", "timeout", 0),
        ("killed", "internal", 1),
    ] {
        let a = app.media.add(ana.id(), "post_image", "processing").await;
        let b = app.media.add(ana.id(), "post_image", "processing").await;
        let r = create(&app, &ana, &[a, b]).await;
        assert_eq!(r.status, 201, "{}", r.body);
        fail_medium(&app, a, first).await;
        assert_eq!(post_row(&app, r.id()).await.0, 4);
        fail_medium(&app, b, second).await;
        assert_eq!(by_server(&app, r.id()).await, want, "{first} then {second}");
    }
}

/// A post failed by a timed out medium while a sibling still processes counts toward the day
/// rule until every medium has settled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_post_still_waiting_on_a_medium_counts_toward_the_day_rule() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    for _ in 0..29 {
        published(&app, &ana).await;
    }
    let a = app.media.add(ana.id(), "post_image", "processing").await;
    let b = app.media.add(ana.id(), "post_image", "processing").await;
    let r = create(&app, &ana, &[a, b]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    fail_medium(&app, a, "timeout").await;
    assert_eq!(post_row(&app, r.id()).await.0, 4);
    assert_eq!(
        by_server(&app, r.id()).await,
        0,
        "marked while a sibling waits"
    );
    let (_, over) = create_with(&app, &ana, "ready").await;
    assert_eq!(
        (over.status, over.code()),
        (429, "rate_limited"),
        "{}",
        over.body
    );
    // The sibling ends ready: every medium that failed the post was the server's.
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {b}"),
    )
    .await;
    assert_eq!(
        run_settled_payload(&app, json!({"media_id": b.to_string()})).await,
        Ok(())
    );
    assert_eq!(by_server(&app, r.id()).await, 1);
    let (_, room) = create_with(&app, &ana, "ready").await;
    assert_eq!(room.status, 201, "{}", room.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sweep_stops_at_the_first_publish_lock_timeout() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut posts = Vec::new();
    for _ in 0..5 {
        let (m, r) = create_with(&app, &ana, "processing").await;
        exec(
            &app,
            &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
        )
        .await;
        posts.push(r.id());
    }
    exec(
        &app,
        "UPDATE posts SET created_at = now() - interval '11 minutes' WHERE state = 0",
    )
    .await;
    let lock = hold_publish_lock(&app).await;
    let started = Instant::now();
    let run = run_handler(&app, "posts.sweep", json!({})).await;
    let took = started.elapsed();
    release_locks(lock).await;
    assert!(run.is_err(), "{run:?}");
    // One lock wait of 500 ms, not one per post.
    assert!(
        took < Duration::from_millis(1200),
        "the sweep ran on for {took:?}"
    );
    // The next run publishes them all.
    assert_eq!(run_handler(&app, "posts.sweep", json!({})).await, Ok(()));
    for p in posts {
        assert_eq!(post_row(&app, p).await.0, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_author_holds_at_most_50_unpublished_posts() {
    let (_slot, app) = db_app!();
    let ana = Arc::new(seed(&app, "ana").await);
    // 49 failed posts from two days ago, outside the 30 posts rule's window.
    exec(
        &app,
        &format!(
            "INSERT INTO posts (id, author_id, kind, state, caption, created_at) \
             SELECT 900000000000 + g, {}, 1, 4, '', now() - interval '2 days' \
             FROM generate_series(1, 49) g",
            ana.id
        ),
    )
    .await;
    // 64 parallel creates of waiting posts: the author's lock lets exactly one through.
    let mut media = Vec::new();
    for _ in 0..64 {
        media.push(app.media.add(ana.id(), "post_image", "processing").await);
    }
    let tasks: Vec<_> = media
        .into_iter()
        .map(|m| {
            let (app, ana) = (app.clone(), ana.clone());
            tokio::spawn(async move { create(&app, &ana, &[m]).await })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tasks {
        let r = t.await.unwrap();
        if r.status == 409 {
            assert_eq!(r.code(), "conflict", "{}", r.body);
            assert_eq!(
                r.body["error"]["extra"]["limit"], "unpublished",
                "{}",
                r.body
            );
        }
        codes.push(r.status);
    }
    assert_eq!(codes.iter().filter(|c| **c == 201).count(), 1, "{codes:?}");
    assert_eq!(codes.iter().filter(|c| **c == 409).count(), 63, "{codes:?}");
    // At the cap even a ready medium is refused, and the list hides none of the 50.
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    let own = get(&app, &format!("/api/v1/users/{}/posts", ana.id), &ana).await;
    assert_eq!(ids_of(&own.body["unpublished"]).len(), 50);
    // Deleting a failed post makes room again.
    exec(&app, "UPDATE posts SET state = 3 WHERE id = 900000000001").await;
    let (_, r) = create_with(&app, &ana, "ready").await;
    assert_eq!(r.status, 201, "{}", r.body);
}
