#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Tests that hold many database connections at once. Cargo runs test binaries one after the
//! other, so these do not share the server's connection limit with the rest of the suite, and a
//! lock keeps them from running beside each other.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::*;
use sn_core::Id;
use sn_graph::{NewNotification, NotificationKind};

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 64 tasks calling `notify` in a transaction each with the same like at once, over a pool of 16
/// connections, 50 rounds: exactly one row each round, and every call answers its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_identical_notifies_make_one_row() {
    let _serial = ONE_AT_A_TIME.lock().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let user = seed(&app, "author").await;
    let actor = seed(&app, "liker").await;
    let mut rows_per_round = Vec::new();
    for round in 0..50i64 {
        let post = 900_000 + round;
        let start = Arc::new(tokio::sync::Barrier::new(64));
        let mut tasks = Vec::new();
        for _ in 0..64 {
            let (pool, graph, start) = (pool.clone(), app.graph.clone(), start.clone());
            let (u, a) = (user.id(), actor.id());
            tasks.push(tokio::spawn(async move {
                start.wait().await;
                let mut tx = pool.begin().await.unwrap();
                let id = graph
                    .notify(
                        &mut tx,
                        NewNotification {
                            user_id: u,
                            kind: NotificationKind::Like,
                            actor_id: Some(a),
                            post_id: Some(Id::from_i64(post)),
                            comment_id: None,
                            statement_id: None,
                            report_id: None,
                        },
                    )
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                id
            }));
        }
        let mut ids = Vec::new();
        for t in tasks {
            ids.push(t.await.unwrap().unwrap());
        }
        let rows = scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notifications WHERE post_id = {post}"),
        )
        .await;
        ids.dedup();
        rows_per_round.push((rows, ids.len()));
    }
    assert!(
        rows_per_round.iter().all(|r| *r == (1, 1)),
        "rows and distinct answered ids per round: {rows_per_round:?}"
    );
}

/// 64 tasks follow, unfollow and load the followers of one account for 5 s. Every 100 ms the
/// writers are paused and the served followers must equal the table, and again at the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn hot_account_cache_matches_table_under_load() {
    let _serial = ONE_AT_A_TIME.lock().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let (_, graph, _, router) = build(pool, &open_rules());
    let star = seed(&app, "star").await;
    let first = 8_000_000_000_i64;
    bulk_users(&app, first, 200, "hot").await;
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let deadline = Instant::now() + Duration::from_secs(5);
    // The writers run until the sampler has its 30 samples under load, so a slow machine takes
    // longer instead of sampling less.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut tasks = Vec::new();
    for t in 0..64u64 {
        let (gate, graph, router, star) = (gate.clone(), graph.clone(), router.clone(), star.id);
        let stop = stop.clone();
        tasks.push(tokio::spawn(async move {
            let mut seed = t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut ops = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let fan = bulk_user(first + i64::try_from(seed % 200).unwrap(), "hot");
                let _open = gate.read().await;
                match (seed >> 8) % 3 {
                    0 => assert_eq!(put_follow(&router, &fan, star).await.status, 200),
                    1 => assert_eq!(delete_follow(&router, &fan, star).await.status, 204),
                    _ => {
                        graph.followers_dense(Id::from_i64(star)).await.unwrap();
                    }
                }
                ops += 1;
            }
            ops
        }));
    }
    let mut samples = 0;
    let mut differing = Vec::new();
    while Instant::now() < deadline || samples < 30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _paused = gate.write().await;
        let (served, table) = (
            served_followers(&graph, star.id).await,
            table_followers(&app.db.owner, star.id).await,
        );
        samples += 1;
        if served != table {
            differing.push(samples);
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut ops = 0;
    for t in tasks {
        ops += t.await.unwrap();
    }
    let (served, table) = (
        served_followers(&graph, star.id).await,
        table_followers(&app.db.owner, star.id).await,
    );
    println!("hot account: {ops} operations, {samples} samples");
    assert!(samples >= 30, "only {samples} samples");
    assert!(
        differing.is_empty(),
        "samples where the cache differed from the table: {differing:?}"
    );
    assert_eq!(served, table, "the cache differs from the table at the end");
}

/// 16 clients over a pool of 16 connections run follows, unfollows, mutual blocks, unblocks,
/// mutes, marks of notifications read and purges among 8 users for 6 seconds: no deadlock in `pg_stat_database`, no answer
/// but the expected ones, no follow left between users a block separates, every counter equal
/// to the rows and every cached follower bitmap equal to the table.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn block_follow_purge_storm_has_no_deadlock() {
    let _serial = ONE_AT_A_TIME.lock().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let (_, graph, _, router) = build(pool, &open_rules());
    let mut users = Vec::new();
    for i in 0..8 {
        users.push(seed(&app, &format!("storm{i}")).await);
    }
    let users = Arc::new(users);
    let before = deadlocks(&app).await;
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut tasks = Vec::new();
    for t in 0..16u64 {
        let (graph, router, users) = (graph.clone(), router.clone(), users.clone());
        tasks.push(tokio::spawn(async move {
            let mut seed = t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = |n: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                usize::try_from(seed % n).unwrap()
            };
            let mut ops = 0u32;
            while Instant::now() < deadline {
                let who = &users[next(8)];
                let other = &users[next(8)];
                if who.id == other.id {
                    continue;
                }
                let op = next(12);
                if op == 9 {
                    graph.purge_user(other.id()).await.unwrap();
                    ops += 1;
                    continue;
                }
                if op >= 10 {
                    let r = send(
                        &router,
                        request(
                            "POST",
                            "/api/v1/notifications/read",
                            Some(&serde_json::json!({"up_to_id": i64::MAX.to_string()})),
                            Some(&who.sid),
                        ),
                    )
                    .await;
                    assert_eq!(r.status, 204, "mark read: {}", r.body);
                    ops += 1;
                    continue;
                }
                let (method, path) = match op {
                    0..=2 => ("PUT", format!("/api/v1/users/{}/follow", other.id)),
                    3 | 4 => ("DELETE", format!("/api/v1/users/{}/follow", other.id)),
                    5 => ("PUT", format!("/api/v1/me/blocks/{}", other.id)),
                    6 => ("DELETE", format!("/api/v1/me/blocks/{}", other.id)),
                    7 => ("PUT", format!("/api/v1/me/mutes/{}", other.id)),
                    _ => ("DELETE", format!("/api/v1/me/followers/{}", other.id)),
                };
                let r = call(&router, method, &path, who).await;
                assert!(
                    [200, 204, 404].contains(&r.status),
                    "{method} {path}: {} {}",
                    r.status,
                    r.body
                );
                ops += 1;
            }
            ops
        }));
    }
    let mut ops = 0;
    for t in tasks {
        ops += t.await.unwrap();
    }
    assert!(ops > 200, "only {ops} operations ran");
    // The statistics collector reports a deadlock when the transaction that lost ends; give
    // the last ones time to arrive.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(deadlocks(&app).await, before, "after {ops} operations");
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM follows f JOIN blocks b ON \
             (b.blocker_id = f.follower_id AND b.blocked_id = f.followee_id) \
             OR (b.blocker_id = f.followee_id AND b.blocked_id = f.follower_id)"
        )
        .await,
        0
    );
    for u in users.iter() {
        let followers = scalar_i64(
            &app,
            &format!("SELECT count(*) FROM follows WHERE followee_id = {}", u.id),
        )
        .await;
        let following = scalar_i64(
            &app,
            &format!("SELECT count(*) FROM follows WHERE follower_id = {}", u.id),
        )
        .await;
        let (_, f, g) = counters(&app, u.id).await;
        assert_eq!((f, g), (followers, following), "{}", u.name);
        assert_eq!(
            served_followers(&graph, u.id).await,
            table_followers(&app.db.owner, u.id).await,
            "{}",
            u.name
        );
    }
}

/// Approvals, denials, withdrawals, requests, follows and follower removals at once around the
/// follow cap: one requester at 7,490 followees asks 20 private users and follows 30 public
/// ones for 6 seconds. A trigger refuses any follow of a private user written in a transaction
/// that did not delete the matching request, so no follow exists without a consumed request; a
/// sampler reads followees plus pending requests in one statement every 20 ms and never sees
/// more than 7,500.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn approvals_at_the_cap_storm() {
    let _serial = ONE_AT_A_TIME.lock().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let (_, _, _, router) = build(pool, &open_rules());
    exec(
        &app,
        "CREATE TABLE test_consumed (tx bigint, requester bigint, target bigint); \
         CREATE FUNCTION test_note_consumed() RETURNS trigger SECURITY DEFINER AS $$ BEGIN \
           INSERT INTO test_consumed VALUES (txid_current(), OLD.requester_id, OLD.target_id); \
           RETURN OLD; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER test_note_consumed AFTER DELETE ON follow_requests \
           FOR EACH ROW EXECUTE FUNCTION test_note_consumed(); \
         CREATE FUNCTION test_check_follow() RETURNS trigger SECURITY DEFINER AS $$ BEGIN \
           IF (SELECT is_private FROM users WHERE id = NEW.followee_id) AND NOT EXISTS ( \
             SELECT 1 FROM test_consumed WHERE tx = txid_current() \
               AND requester = NEW.follower_id AND target = NEW.followee_id) THEN \
             RAISE EXCEPTION 'a follow of a private user without a consumed request'; \
           END IF; RETURN NEW; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER test_check_follow AFTER INSERT ON follows \
           FOR EACH ROW EXECUTE FUNCTION test_check_follow();",
    )
    .await;
    bulk_users(&app, 1_000_000, 7_520, "pub").await;
    let r = seed(&app, "requester").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {}, g FROM generate_series(1000000, 1007489) g",
            r.id
        ),
    )
    .await;
    let mut privates = Vec::new();
    for i in 0..20 {
        privates.push(
            seed_with(
                &app,
                &format!("privy{i}"),
                Opts {
                    private: true,
                    ..Opts::default()
                },
            )
            .await,
        );
    }
    let privates = Arc::new(privates);
    // Follow calls of the requester to each private user, started and finished: a withdrawal
    // that answered 204 may leave a follow or a request only when a follow call was in flight
    // when it started or began after.
    let started: Arc<Vec<AtomicU64>> = Arc::new((0..20).map(|_| AtomicU64::new(0)).collect());
    let finished: Arc<Vec<AtomicU64>> = Arc::new((0..20).map(|_| AtomicU64::new(0)).collect());
    let withdrawals = Arc::new(AtomicU64::new(0));
    let deadline = Instant::now() + Duration::from_secs(6);
    let sampler = {
        let (pool, rid) = (app.db.owner.clone(), r.id);
        tokio::spawn(async move {
            let mut most = 0;
            while Instant::now() < deadline {
                let n: i64 = sqlx::query_scalar(
                    "SELECT (SELECT count(*) FROM follows WHERE follower_id = $1) \
                     + (SELECT count(*) FROM follow_requests WHERE requester_id = $1)",
                )
                .bind(rid)
                .fetch_one(&pool)
                .await
                .unwrap();
                most = most.max(n);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            most
        })
    };
    let mut tasks = Vec::new();
    for t in 0..16u64 {
        let (router, privates, r) = (router.clone(), privates.clone(), r.clone());
        let (started, finished, withdrawals) =
            (started.clone(), finished.clone(), withdrawals.clone());
        let owner = app.db.owner.clone();
        tasks.push(tokio::spawn(async move {
            let mut seed = t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = |n: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                usize::try_from(seed % n).unwrap()
            };
            let mut approved = 0u32;
            while Instant::now() < deadline {
                let pi = next(20);
                let p = &privates[pi];
                let public = 1_007_490 + i64::try_from(next(30)).unwrap();
                let (who, method, path) = match next(8) {
                    0 | 1 => (&r, "PUT", format!("/api/v1/users/{}/follow", p.id)),
                    2 => (&r, "DELETE", format!("/api/v1/users/{}/follow", p.id)),
                    3 => (
                        p,
                        "POST",
                        format!("/api/v1/me/follow-requests/{}/approve", r.id),
                    ),
                    4 => (p, "DELETE", format!("/api/v1/me/follow-requests/{}", r.id)),
                    5 => (p, "DELETE", format!("/api/v1/me/followers/{}", r.id)),
                    6 => (&r, "PUT", format!("/api/v1/users/{public}/follow")),
                    _ => (&r, "DELETE", format!("/api/v1/users/{public}/follow")),
                };
                let op = (who.id == r.id, method, path.contains(&p.id.to_string()));
                let follows_p = op == (true, "PUT", true);
                let withdraws_p = op == (true, "DELETE", true);
                if follows_p {
                    started[pi].fetch_add(1, Ordering::SeqCst);
                }
                let finished_before = finished[pi].load(Ordering::SeqCst);
                let resp = call(&router, method, &path, who).await;
                if follows_p {
                    finished[pi].fetch_add(1, Ordering::SeqCst);
                }
                if withdraws_p && resp.status == 204 {
                    withdrawals.fetch_add(1, Ordering::SeqCst);
                    let (follow, request): (i64, i64) = sqlx::query_as(
                        "SELECT (SELECT count(*) FROM follows WHERE follower_id = $1 \
                           AND followee_id = $2), (SELECT count(*) FROM follow_requests \
                           WHERE requester_id = $1 AND target_id = $2)",
                    )
                    .bind(r.id)
                    .bind(p.id)
                    .fetch_one(&owner)
                    .await
                    .unwrap();
                    assert!(
                        follow + request == 0
                            || started[pi].load(Ordering::SeqCst) > finished_before,
                        "a withdrawal answered 204 and {follow} follow and {request} request \
                         of {} stayed",
                        p.id
                    );
                }
                assert!(
                    [200, 204, 404, 409].contains(&resp.status),
                    "{method} {path}: {} {}",
                    resp.status,
                    resp.body
                );
                if method == "POST" && resp.status == 204 {
                    approved += 1;
                }
            }
            approved
        }));
    }
    let mut approved = 0;
    for t in tasks {
        approved += t.await.unwrap();
    }
    let most = sampler.await.unwrap();
    assert!(approved > 0, "no approval ran");
    assert!(withdrawals.load(Ordering::SeqCst) > 0, "no withdrawal ran");
    assert!(most <= 7_500, "followees and requests reached {most}");
    let final_count = scalar_i64(
        &app,
        &format!(
            "SELECT (SELECT count(*) FROM follows WHERE follower_id = {0}) \
             + (SELECT count(*) FROM follow_requests WHERE requester_id = {0})",
            r.id
        ),
    )
    .await;
    assert!(final_count <= 7_500, "{final_count}");
    let both = scalar_i64(
        &app,
        "SELECT count(*) FROM follows f JOIN follow_requests q \
         ON q.requester_id = f.follower_id AND q.target_id = f.followee_id",
    )
    .await;
    assert_eq!(both, 0, "a follow and a request of one pair coexist");
    println!("{approved} approvals, at most {most} followees and requests");
}
