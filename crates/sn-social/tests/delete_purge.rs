//! A user deleting their own post against the purge of their account (DECISIONS Revision 50).
//! The purge takes the user's `users` row first and then their posts (Revision 28); a post delete
//! used to take the post first and the `users` row second, through the foreign key of the
//! author's `user_counters` row it writes, which a missing row makes it insert. The two waited on
//! each other in a circle. `a_delete_holding_its_post_never_deadlocks_with_the_purge` forms the
//! circle on every run, and `delete_purge_and_new_post_storm` is the three step storm of the
//! the stress run (a delete, a purge, a new post), short by default and 20 s with `SN_STORM_SECS`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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

/// The author's `user_counters` row is gone, as `Graph::purge_user` leaves it a moment before
/// this crate's purge runs, so a delete's `-1` has to insert it again.
async fn drop_counter_row(app: &App, user: &User) {
    exec(
        app,
        &format!("DELETE FROM user_counters WHERE user_id = {}", user.id),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_holding_its_post_never_deadlocks_with_the_purge() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let post = published(&app, &ana).await;
    drop_counter_row(&app, &ana).await;
    let before: i64 = scalar_i64(
        &app,
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "delete_locked",
        reached.clone(),
        release.clone(),
    )));
    let deleting = tokio::spawn({
        let (app, ana) = (app.clone(), ana.clone());
        async move { delete(&app, &format!("/api/v1/posts/{post}"), &ana).await }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the delete reaches its seam");
    let purging = tokio::spawn({
        let (social, id) = (app.social.clone(), ana.id());
        async move { social.purge_user(id).await }
    });
    // The purge holds the row of the user and waits for the post, or waits for the row, whichever
    // order the delete takes them in; either way it waits for the delete.
    until_lock_wait(&app).await;
    release.notify_one();
    let d = deleting.await.unwrap();
    let p = purging.await.unwrap();
    app.social.set_seam(None);
    assert_eq!(d.status, 204, "{}", d.body);
    assert!(p.is_ok(), "{p:?}");
    let after: i64 = scalar_i64(
        &app,
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .await;
    assert_eq!(after, before, "the database detected a deadlock");
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM posts WHERE author_id = {}", ana.id)
        )
        .await,
        0
    );
}

/// The three steps over 16 users, 12 workers: a user deletes their own post, the purge of
/// an account in the order of DESIGN 6.2 (the graph's rows, this crate's, then the `users` row),
/// and a new post by a user whose counter row the purge may just have deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn delete_purge_and_new_post_storm() {
    let _slot = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let pool = app_pool(&db, 14).await;
    let app = Arc::new(app_on(db, pool, &open_rules()).await);
    let secs: u64 = std::env::var("SN_STORM_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6);
    let deadlocks_before = scalar_i64(
        &app,
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .await;
    let mut users = Vec::new();
    for i in 0..16 {
        let u = seed(&app, &format!("dp{i}")).await;
        for _ in 0..3 {
            published(&app, &u).await;
        }
        users.push(u);
    }
    let users = Arc::new(std::sync::Mutex::new(users));
    let errors = Arc::new(AtomicU64::new(0));
    let ops = Arc::new(AtomicU64::new(0));
    let fresh = Arc::new(AtomicU64::new(0));
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut tasks = Vec::new();
    for worker in 0..12_u64 {
        let (app, users, errors, ops, fresh) = (
            app.clone(),
            users.clone(),
            errors.clone(),
            ops.clone(),
            fresh.clone(),
        );
        tasks.push(tokio::spawn(async move {
            let mut n = worker * 7919 + 17;
            let mut next = |m: usize| {
                n = n
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                usize::try_from((n >> 33) % u64::try_from(m).unwrap()).unwrap()
            };
            while Instant::now() < deadline {
                let me = users.lock().unwrap()[next(16)].clone();
                match next(3) {
                    0 => {
                        let post: Option<i64> = sqlx::query_scalar(
                            "SELECT id FROM posts WHERE author_id = $1 AND state = 1 \
                             ORDER BY id LIMIT 1",
                        )
                        .bind(me.id)
                        .fetch_optional(&app.db.owner)
                        .await
                        .unwrap();
                        if let Some(post) = post {
                            let r = delete(&app, &format!("/api/v1/posts/{post}"), &me).await;
                            if r.status >= 500 {
                                eprintln!("delete: {} {}", r.status, r.body);
                                errors.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    1 => {
                        // Graph::purge_user deletes the counter row, then this crate's purge and
                        // the accounts purge take the rest; the slot gets a new user.
                        let purged = async {
                            sqlx::query("DELETE FROM user_counters WHERE user_id = $1")
                                .bind(me.id)
                                .execute(&app.db.owner)
                                .await?;
                            app.social.purge_user(me.id()).await?;
                            sqlx::query("DELETE FROM users WHERE id = $1")
                                .bind(me.id)
                                .execute(&app.db.owner)
                                .await
                        }
                        .await;
                        if let Err(e) = purged {
                            eprintln!("purge: {e}");
                            errors.fetch_add(1, Ordering::Relaxed);
                        }
                        let k = fresh.fetch_add(1, Ordering::Relaxed);
                        let new = seed(&app, &format!("dpn{worker}x{k}")).await;
                        for _ in 0..2 {
                            published(&app, &new).await;
                        }
                        users.lock().unwrap()[next(16)] = new;
                    }
                    _ => {
                        let (_, r) = create_with(&app, &me, "ready").await;
                        // A user purged between the pick and the write answers 401 or 404.
                        if r.status >= 500 {
                            eprintln!("new post: {} {}", r.status, r.body);
                            errors.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                ops.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let deadlocks = scalar_i64(
        &app,
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .await
        - deadlocks_before;
    eprintln!(
        "delete/purge/new post storm: {} ops in {secs} s, {} errors, {deadlocks} deadlocks",
        ops.load(Ordering::Relaxed),
        errors.load(Ordering::Relaxed)
    );
    assert_eq!(deadlocks, 0, "the database detected deadlocks");
    assert_eq!(errors.load(Ordering::Relaxed), 0, "answers of 500 or above");
}

/// The same circle through a settle: it holds the waiting post (seam `settle_locked`) and then
/// inserts the author's counter row for the publish.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_settle_holding_its_post_never_deadlocks_with_the_purge() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let (m, r) = create_with(&app, &ana, "processing").await;
    assert_eq!(r.status, 201, "{}", r.body);
    drop_counter_row(&app, &ana).await;
    exec(
        &app,
        &format!("UPDATE fake_media SET state = 'ready' WHERE id = {m}"),
    )
    .await;
    let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    app.social.set_seam(Some(hold_at(
        "settle_locked",
        reached.clone(),
        release.clone(),
    )));
    let settling = tokio::spawn({
        let app = app.clone();
        async move { run_settled_payload(&app, serde_json::json!({"media_id": m.to_string()})).await }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the settle reaches its seam");
    let purging = tokio::spawn({
        let (social, id) = (app.social.clone(), ana.id());
        async move { social.purge_user(id).await }
    });
    until_lock_wait(&app).await;
    release.notify_one();
    let s = settling.await.unwrap();
    let p = purging.await.unwrap();
    app.social.set_seam(None);
    assert_eq!(s, Ok(()));
    assert!(p.is_ok(), "{p:?}");
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM posts WHERE author_id = {}", ana.id)
        )
        .await,
        0
    );
}
