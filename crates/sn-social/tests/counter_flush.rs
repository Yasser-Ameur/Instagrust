//! The counters written behind under pressure: a flush racing the writes it flushes, a last
//! flush given up at shutdown, a reconcile racing a write's commit, a reconcile meeting rows
//! removed without a delta, and a post whose stored counters left memory. Through all of them
//! the table plus memory stays equal to the rows, and no count is read as zero for want of a
//! base.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use serde_json::json;
use sn_core::Id;
use support::*;
use tokio::sync::Notify;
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

async fn like(app: &App, post: i64, who: &User) {
    let path = format!("/api/v1/posts/{post}/like");
    let r = put_json(app, &path, &json!({"request_id": null}), who).await;
    assert_eq!(r.status, 204, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delta_cancelled_during_its_flush_stays_counted() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let id = Id::from_i64(post);
    let path = format!("/api/v1/posts/{post}/like");
    let r = put_json(&app, &path, &json!({"request_id": null}), &bob).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "counters_written",
        reached.clone(),
        release.clone(),
    )));
    // The first tick flushes at once and stops after writing the like.
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_secs(3600), stopped);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the flush reaches the seam");
    // The unlike cancels the delta in memory while the flush holds the like written.
    assert_eq!(delete(&app, &path, &bob).await.status, 204);
    release.notify_one();
    stop.send(true).unwrap();
    flusher.await.unwrap();
    app.social.set_seam(None);
    assert_eq!(counter_row(&app, id).await.0, 0);
    assert_eq!(counts_of(&app, id).await.likes, 0);
}

/// A write that commits while a reconcile batch counts its post is counted exactly once: the
/// apply gate keeps the batch from counting a row whose delta is still to come.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_committing_during_a_reconcile_counts_once() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let id = Id::from_i64(post);
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "delta_pending",
        reached.clone(),
        release.clone(),
    )));
    let (router, sid) = (app.router.clone(), bob.sid.clone());
    let liking = tokio::spawn(async move {
        let path = format!("/api/v1/posts/{post}/like");
        send(
            &router,
            request("PUT", &path, Some(&json!({"request_id": null})), Some(&sid)),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the like commits and stops before its delta");
    let reconcile = handler(&app, "counters.reconcile");
    let reconciling = tokio::spawn(async move {
        let job = sn_jobs::ClaimedJob {
            id: Id::from_i64(1),
            kind: "counters.reconcile".to_owned(),
            payload: json!({}),
            attempt: 1,
            max_attempts: 8,
            lease_token: 0,
            owner_id: None,
        };
        reconcile.run(&job).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    release.notify_one();
    assert_eq!(liking.await.unwrap().status, 204);
    reconciling.await.unwrap().unwrap();
    app.social.set_seam(None);
    flush(&app).await;
    assert_eq!(counter_row(&app, id).await.0, 1, "stored");
    assert_eq!(counts_of(&app, id).await.likes, 1, "in memory");
}

/// A like row removed without a delta, as a user's deletion cascades to their likes, can leave
/// the rows below the delta still pending for them; the reconcile then writes zero, never a
/// negative count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconcile_never_writes_a_negative_count() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let id = Id::from_i64(post);
    like(&app, post, &bob).await;
    exec(
        &app,
        &format!(
            "DELETE FROM likes WHERE post_id = {post} AND user_id = {}",
            bob.id
        ),
    )
    .await;
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    assert_eq!(counter_row(&app, id).await.0, 0);
}

/// Scenario a9: the last flush at shutdown waits on a locked counter row past its limit. The
/// flusher gives up, and the statement it gave up must not commit later: the delta stays owed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_last_flush_given_up_is_really_aborted() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let id = Id::from_i64(post);
    app.social.set_last_flush_limit(Duration::from_millis(800));
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_secs(3600), stopped);
    tokio::time::sleep(Duration::from_millis(200)).await;
    like(&app, post, &bob).await;
    let mut tx = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
        .bind(post)
        .execute(&mut *tx)
        .await
        .unwrap();
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), flusher)
        .await
        .expect("the flusher gives up its last flush")
        .unwrap();
    tx.rollback().await.unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        counter_row(&app, id).await.0,
        0,
        "the given up statement committed after the flusher stopped"
    );
    assert!(counter(&app.metrics, "sn_social_counter_flush_failures_total") >= 1);
}

/// A post whose stored counters left memory is never read as zero: `counts` says it does not
/// know, and every reader, the post view and the counter stream included, takes the value from
/// the load itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counts_are_never_read_from_a_missing_base() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let posts = [
        published(&app, &ana).await,
        published(&app, &ana).await,
        published(&app, &ana).await,
    ];
    for post in posts {
        like(&app, post, &bob).await;
    }
    app.social.set_counts_capacity(1);
    // A stream of three posts over a copy that holds one: no event ever says zero.
    app.social.set_stream_timing(
        Duration::from_millis(50),
        Duration::from_secs(20),
        Duration::from_secs(600),
    );
    let ids: Vec<String> = posts.iter().map(i64::to_string).collect();
    let path = format!("/api/v1/stream/counters?post_ids={}", ids.join(","));
    let resp = app
        .router
        .clone()
        .oneshot(request("GET", &path, None, Some(&ana.sid)))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut body = resp.into_body();
    let mut text = String::new();
    let end = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(Some(frame)) = tokio::time::timeout_at(end, body.frame()).await {
        if let Ok(data) = frame.unwrap().into_data() {
            text.push_str(std::str::from_utf8(&data).unwrap());
        }
    }
    let events: Vec<&str> = text.lines().filter(|l| l.starts_with("data: ")).collect();
    assert_eq!(events.len(), 3, "{text}");
    assert!(events.iter().all(|e| e.contains("\"likes\":1")), "{text}");
    // The flusher's stop ends every stream for good, so the stream is read first.
    flush(&app).await;
    let id = Id::from_i64(posts[0]);
    assert_eq!(counter_row(&app, id).await.0, 1);
    app.social.set_counts_capacity(1);
    assert!(
        app.social.counts(id).is_none(),
        "a post whose stored counters left memory"
    );
    assert_eq!(counts_of(&app, id).await.likes, 1);
    for post in posts {
        let r = get(&app, &format!("/api/v1/posts/{post}"), &ana).await;
        assert_eq!(r.body["counts"]["likes"], 1, "{}", r.body);
    }
}

/// `n` published posts of `author` from id `base + 1`, each with a counter row at zero, and
/// `likers` liking every one of them.
async fn bulk_liked_posts(app: &App, author: &User, base: i64, n: i64, likers: &[User]) {
    let ids: Vec<String> = likers.iter().map(|u| u.id.to_string()).collect();
    exec(
        app,
        &format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
             SELECT {base} + g, {base} + g, {a}, 1, 1, now() FROM generate_series(1, {n}) g; \
             INSERT INTO post_counters (post_id) SELECT {base} + g FROM generate_series(1, {n}) g; \
             INSERT INTO likes (post_id, user_id) SELECT {base} + g, u \
             FROM generate_series(1, {n}) g, unnest(ARRAY[{u}]::bigint[]) u; ANALYZE;",
            a = author.id,
            u = ids.join(",")
        ),
    )
    .await;
}

/// How many of the posts `base + from` to `base + to` store `likes` likes.
async fn posts_at(app: &App, base: i64, from: i64, to: i64, likes: i64) -> i64 {
    scalar_i64(
        app,
        &format!(
            "SELECT count(*) FROM post_counters WHERE post_id BETWEEN {} AND {} \
             AND like_count = {likes}",
            base + from,
            base + to
        ),
    )
    .await
}

/// Scenario n10: a counter row of post 250 of 20,000 is locked elsewhere through a
/// whole reconcile. The run skips that post, retries it at its end, leaves it for the next run
/// and counts it; every other post is reconciled, and a like meanwhile never waits for more
/// than a batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconcile_skips_a_locked_post_and_never_holds_likes() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let mut likers = Vec::new();
    for i in 0..10 {
        likers.push(seed(&app, &format!("liker{i}")).await);
    }
    let base: i64 = 1_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 20_000, &likers).await;
    let ana = seed(&app, "ana").await;
    let voter = seed(&app, "voter").await;
    let hot = published(&app, &ana).await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
        .bind(base + 250)
        .execute(&mut *locker)
        .await
        .unwrap();
    let run = {
        let app_social = app.social.clone();
        tokio::spawn(async move {
            let h = app_social
                .handlers()
                .into_iter()
                .find(|h| h.kind() == "counters.reconcile")
                .unwrap();
            let job = sn_jobs::ClaimedJob {
                id: Id::from_i64(1),
                kind: "counters.reconcile".into(),
                payload: json!({}),
                attempt: 1,
                max_attempts: 8,
                lease_token: 0,
                owner_id: None,
            };
            let t = std::time::Instant::now();
            (h.run(&job).await.map_err(|e| format!("{e:?}")), t.elapsed())
        })
    };
    let path = format!("/api/v1/posts/{hot}/like");
    let mut slowest = Duration::ZERO;
    let mut k = 0;
    while !run.is_finished() {
        let t = std::time::Instant::now();
        let r = if k % 2 == 0 {
            put_json(&app, &path, &json!({"request_id": null}), &voter).await
        } else {
            delete(&app, &path, &voter).await
        };
        assert_eq!(r.status, 204, "{}", r.body);
        slowest = slowest.max(t.elapsed());
        k += 1;
    }
    let (result, took) = run.await.unwrap();
    locker.rollback().await.unwrap();
    assert!(result.is_ok(), "{result:?} after {took:?}");
    assert_eq!(
        posts_at(&app, base, 1, 20_000, 10).await,
        19_999,
        "after {took:?}"
    );
    assert_eq!(
        posts_at(&app, base, 250, 250, 0).await,
        1,
        "the locked post"
    );
    assert_eq!(
        counter(&app.metrics, "sn_social_counter_reconcile_skipped_total"),
        1
    );
    assert!(
        slowest < Duration::from_millis(750),
        "a like waited {slowest:?} during the reconcile ({k} likes, run {took:?})"
    );
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    assert_eq!(posts_at(&app, base, 1, 20_000, 10).await, 20_000);
}

/// A run cut in its third batch (here by a lock on the likes table, which the run's lock
/// timeout gives up on) resumes after the last batch it finished: the next run leaves the first
/// two batches alone, finishes the rest, and the run after it starts from the first post again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cut_reconcile_resumes_after_its_last_finished_batch() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let likers = [seed(&app, "liker1").await, seed(&app, "liker2").await];
    let base: i64 = 2_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 300, &likers).await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let arrivals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seam: sn_social::Seam = {
        let (reached, release, arrivals) = (reached.clone(), release.clone(), arrivals.clone());
        Arc::new(move |p| {
            let (reached, release, arrivals) = (reached.clone(), release.clone(), arrivals.clone());
            Box::pin(async move {
                if p == "reconcile_batch"
                    && arrivals.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2
                {
                    reached.notify_one();
                    release.notified().await;
                }
            })
        })
    };
    app.social.set_seam(Some(seam));
    let social = app.social.clone();
    let run = tokio::spawn(async move {
        let h = social
            .handlers()
            .into_iter()
            .find(|h| h.kind() == "counters.reconcile")
            .unwrap();
        let job = sn_jobs::ClaimedJob {
            id: Id::from_i64(1),
            kind: "counters.reconcile".into(),
            payload: json!({}),
            attempt: 1,
            max_attempts: 8,
            lease_token: 0,
            owner_id: None,
        };
        let t = std::time::Instant::now();
        (h.run(&job).await.is_err(), t.elapsed())
    });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the run reaches its third batch");
    let mut table = app.db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE likes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *table)
        .await
        .unwrap();
    release.notify_one();
    let (failed, took) = run.await.unwrap();
    table.rollback().await.unwrap();
    app.social.set_seam(None);
    assert!(failed, "the third batch went through a locked table");
    assert!(took < Duration::from_secs(2), "the cut took {took:?}");
    assert_eq!(
        posts_at(&app, base, 1, 200, 2).await,
        200,
        "batches one and two"
    );
    exec(
        &app,
        &format!(
            "UPDATE post_counters SET like_count = 7 WHERE post_id BETWEEN {} AND {}",
            base + 1,
            base + 100
        ),
    )
    .await;
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    assert_eq!(
        posts_at(&app, base, 1, 100, 7).await,
        100,
        "the resumed run went back"
    );
    assert_eq!(
        posts_at(&app, base, 201, 300, 2).await,
        100,
        "the resumed run's batches"
    );
    run_handler(&app, "counters.reconcile", json!({}))
        .await
        .unwrap();
    assert_eq!(
        posts_at(&app, base, 1, 300, 2).await,
        300,
        "the next whole run"
    );
}

/// Scenario n8b: a counter row stays locked elsewhere while a regular flush waits on it, and
/// the flusher is stopped. The regular flush in flight is given up at once, the last flush is
/// cut by the database at its limit, so the flusher joins within the last limit of the stop,
/// and no backend of the database is left waiting on the lock; the delta stays owed.
async fn the_flusher_joins_within_its_last_limit(production_pool: bool) {
    let slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = if production_pool {
        let opts = (*db.app.connect_options())
            .clone()
            .options([("statement_timeout", "5000ms")]);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(2))
            .connect_with(opts)
            .await
            .unwrap();
        app_on(db, pool, &open_rules()).await
    } else {
        app(db).await
    };
    let _slot = slot;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let post = published(&app, &ana).await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
        .bind(post)
        .execute(&mut *locker)
        .await
        .unwrap();
    like(&app, post, &bob).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(20), stopped);
    until_lock_wait(&app).await;
    let t0 = std::time::Instant::now();
    stop.send(true).unwrap();
    let joined = tokio::time::timeout(Duration::from_secs(30), flusher).await;
    let took = t0.elapsed();
    let waiting = someone_waits_on_a_lock(&app).await;
    locker.rollback().await.unwrap();
    eprintln!("FLUSHER JOIN production_pool={production_pool}: {took:?} after the stop");
    assert!(joined.is_ok(), "the flusher did not join within 30 s");
    assert!(
        took < Duration::from_millis(10_800),
        "the flusher joined {took:?} after the stop"
    );
    assert!(!waiting, "a backend still waits on the lock after the join");
    assert_eq!(
        counts_of(&app, Id::from_i64(post)).await.likes,
        1,
        "the like stayed owed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_flusher_joins_within_its_last_limit_in_the_test_pool() {
    the_flusher_joins_within_its_last_limit(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_flusher_joins_within_its_last_limit_in_a_production_pool() {
    the_flusher_joins_within_its_last_limit(true).await;
}

/// A reconcile batch past its statement timeout is cancelled by the database: here every batch
/// waits on a lock held on the comments table, and its statement timeout, set below its lock
/// timeout, cuts it first. Each post is then tried alone, cut again, skipped and counted; the
/// run ends, writes nothing, and lets both gates go.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconcile_batch_past_its_statement_timeout_is_cancelled() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let likers = [seed(&app, "liker1").await, seed(&app, "liker2").await];
    let base: i64 = 3_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 4, &likers).await;
    let mut table = app.db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE comments IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *table)
        .await
        .unwrap();
    app.social
        .set_reconcile_statement_limit(Duration::from_millis(50));
    let result = run_handler(&app, "counters.reconcile", json!({})).await;
    app.social
        .set_reconcile_statement_limit(Duration::from_secs(5));
    table.rollback().await.unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(posts_at(&app, base, 1, 4, 0).await, 4, "nothing written");
    assert!(
        counter(&app.metrics, "sn_social_counter_reconcile_skipped_total") >= 4,
        "each post counted as skipped"
    );
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    tokio::time::timeout(Duration::from_secs(2), like(&app, post, &likers[0]))
        .await
        .expect("the gates were let go");
}

/// A post at id `base + 1` with `comments` live comments by `author`, made in bulk, and 20 on
/// each of the 1000 posts after `base`, so the planner's statistics see many posts (with the
/// heavy post alone, every post is estimated at its size and counted by a full scan).
async fn heavy_post(app: &App, base: i64, author: &User, comments: i64) -> i64 {
    let post = base + 1;
    exec(
        app,
        &format!(
            "INSERT INTO comments (id, post_id, author_id, body) \
             SELECT {base} + 100000 + g, {post}, {a}, 'c' FROM generate_series(1, {comments}) g; \
             INSERT INTO comments (id, post_id, author_id, body) \
             SELECT {base} + 50000000 + p * 100 + k, {base} + p, {a}, 'c' \
             FROM generate_series(2, 1000) p, generate_series(1, 20) k; \
             ANALYZE comments;",
            a = author.id
        ),
    )
    .await;
    post
}

/// Runs `counters.reconcile` once through its handler.
async fn reconcile(app: &App) -> Result<(), String> {
    run_handler(app, "counters.reconcile", json!({})).await
}

/// Scenario r13: a post whose count alone passes the statement limit (1,000,000 comments,
/// the limit lowered to 30 ms) no longer stalls the reconcile. Its batch is halved down to the post,
/// which is skipped and counted, and the run goes on to its end: every other post is reconciled
/// or, if its own statement passed the limit on a loaded machine, counted as skipped too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_post_past_the_statement_limit_is_skipped_and_the_run_goes_on() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let base: i64 = 4_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 1000, &[]).await;
    let heavy = heavy_post(&app, base, &author, 1_000_000).await;
    exec(
        &app,
        &format!(
            "UPDATE post_counters SET like_count = 7 WHERE post_id BETWEEN {} AND {}",
            base + 1,
            base + 1000
        ),
    )
    .await;
    app.social
        .set_reconcile_statement_limit(Duration::from_millis(30));
    let result = reconcile(&app).await;
    app.social
        .set_reconcile_statement_limit(Duration::from_secs(5));
    assert!(result.is_ok(), "{result:?}");
    let stale = posts_at(&app, base, 1, 1000, 7).await;
    let skipped = i64::try_from(counter(
        &app.metrics,
        "sn_social_counter_reconcile_skipped_total",
    ))
    .unwrap();
    eprintln!("R13 stale {stale}, skipped {skipped}");
    assert_eq!(
        posts_at(&app, base, 1, 1, 7).await,
        1,
        "the heavy post was skipped"
    );
    assert_eq!(
        stale, skipped,
        "every post left stale is counted as skipped"
    );
    assert!(stale < 50, "{stale} posts left stale");
    reconcile(&app).await.unwrap();
    assert_eq!(counter_row(&app, Id::from_i64(heavy)).await.1, 1_000_000);
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM post_counters WHERE post_id BETWEEN {} AND {} \
                 AND comment_count = 20",
                base + 2,
                base + 1000
            )
        )
        .await,
        999
    );
}

/// Scenario r14: a post skipped (its counter row locked) in a run that is then cut is retried
/// at the end of the resumed run, and counted when it is still locked then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_post_skipped_in_a_cut_run_is_retried_at_the_end_of_the_resumed_run() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let base: i64 = 5_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 500, &[]).await;
    for (case, still_locked) in [("released", false), ("still locked", true)] {
        exec(
            &app,
            &format!(
                "UPDATE post_counters SET like_count = 7 WHERE post_id BETWEEN {} AND {}",
                base + 1,
                base + 500
            ),
        )
        .await;
        let mut lock5 = app.db.owner.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
            .bind(base + 5)
            .execute(&mut *lock5)
            .await
            .unwrap();
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let arrivals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seam: sn_social::Seam = {
            let (reached, release, arrivals) = (reached.clone(), release.clone(), arrivals.clone());
            Arc::new(move |p| {
                let (reached, release, arrivals) =
                    (reached.clone(), release.clone(), arrivals.clone());
                Box::pin(async move {
                    if p == "reconcile_batch"
                        && arrivals.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2
                    {
                        reached.notify_one();
                        release.notified().await;
                    }
                })
            })
        };
        app.social.set_seam(Some(seam));
        let social = app.social.clone();
        let run = tokio::spawn(async move {
            let h = social
                .handlers()
                .into_iter()
                .find(|h| h.kind() == "counters.reconcile")
                .unwrap();
            let job = sn_jobs::ClaimedJob {
                id: Id::from_i64(1),
                kind: "counters.reconcile".into(),
                payload: json!({}),
                attempt: 1,
                max_attempts: 8,
                lease_token: 0,
                owner_id: None,
            };
            h.run(&job).await.is_err()
        });
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("the run reaches its third batch");
        let mut table = app.db.owner.begin().await.unwrap();
        sqlx::query("LOCK TABLE likes IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *table)
            .await
            .unwrap();
        release.notify_one();
        assert!(run.await.unwrap(), "{case}: the run was not cut");
        table.rollback().await.unwrap();
        app.social.set_seam(None);
        let mut lock5 = Some(lock5);
        if !still_locked {
            lock5.take().unwrap().rollback().await.unwrap();
        }
        let before = counter(&app.metrics, "sn_social_counter_reconcile_skipped_total");
        reconcile(&app).await.unwrap();
        let skipped = counter(&app.metrics, "sn_social_counter_reconcile_skipped_total") - before;
        if let Some(lock5) = lock5 {
            lock5.rollback().await.unwrap();
            assert_eq!(skipped, 1, "{case}: the skip was not counted");
        } else {
            assert_eq!(
                posts_at(&app, base, 5, 5, 0).await,
                1,
                "{case}: post 5 not retried"
            );
            assert_eq!(skipped, 0, "{case}");
        }
        assert_eq!(posts_at(&app, base, 201, 500, 0).await, 300, "{case}");
    }
}

/// A post skipped in a run's batches is tried once more at the end of that run: its lock is let
/// go at the seam `reconcile_retry`, before the retry, so the same run reconciles it and counts
/// nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_skipped_post_is_retried_at_the_end_of_its_run() {
    let (_slot, app) = db_app!();
    let author = seed(&app, "bulkauthor").await;
    let base: i64 = 6_000_000_000_000;
    bulk_liked_posts(&app, &author, base, 150, &[]).await;
    exec(
        &app,
        &format!(
            "UPDATE post_counters SET like_count = 7 WHERE post_id BETWEEN {} AND {}",
            base + 1,
            base + 150
        ),
    )
    .await;
    let mut lock = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM post_counters WHERE post_id = $1 FOR UPDATE")
        .bind(base + 120)
        .execute(&mut *lock)
        .await
        .unwrap();
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "reconcile_retry",
        reached.clone(),
        release.clone(),
    )));
    let social = app.social.clone();
    let run = tokio::spawn(async move {
        let h = social
            .handlers()
            .into_iter()
            .find(|h| h.kind() == "counters.reconcile")
            .unwrap();
        let job = sn_jobs::ClaimedJob {
            id: Id::from_i64(1),
            kind: "counters.reconcile".into(),
            payload: json!({}),
            attempt: 1,
            max_attempts: 8,
            lease_token: 0,
            owner_id: None,
        };
        h.run(&job).await.is_ok()
    });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the run reaches its retry");
    lock.rollback().await.unwrap();
    release.notify_one();
    assert!(run.await.unwrap());
    app.social.set_seam(None);
    assert_eq!(posts_at(&app, base, 1, 150, 0).await, 150);
    assert_eq!(
        counter(&app.metrics, "sn_social_counter_reconcile_skipped_total"),
        0
    );
}

/// A seam that counts its arrivals at `point`, holding the first until `release`.
fn counting(
    point: &'static str,
    hits: Arc<std::sync::atomic::AtomicUsize>,
    reached: Arc<Notify>,
    release: Arc<Notify>,
) -> sn_social::Seam {
    Arc::new(move |p| {
        let (hits, reached, release) = (hits.clone(), reached.clone(), release.clone());
        Box::pin(async move {
            if p == point && hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                reached.notify_one();
                release.notified().await;
            }
        })
    })
}

/// The flusher gives its stop priority over a due flush (a biased select): held in its first
/// regular flush until its next tick is due and the stop is sent, it never begins another.
/// Twenty rounds, so an unbiased choice (one in two) would be seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_flusher_never_begins_a_regular_flush() {
    let (_slot, app) = db_app!();
    for round in 0..20 {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        app.social.set_seam(Some(counting(
            "regular_flush",
            hits.clone(),
            reached.clone(),
            release.clone(),
        )));
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let flusher = app
            .social
            .spawn_counter_flusher(Duration::from_millis(1), stopped);
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the first regular flush");
        tokio::time::sleep(Duration::from_millis(30)).await;
        stop.send(true).unwrap();
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), flusher)
            .await
            .expect("the flusher stops")
            .unwrap();
        app.social.set_seam(None);
        let n = hits.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(n, 1, "round {round}: {n} regular flushes");
    }
}
