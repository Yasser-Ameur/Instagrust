//! The lock order storm (DECISIONS Revisions 28 and 35): purges, alone and two at once, against
//! likes, unlikes, comments, comment deletes by the post's author, post and story deletes, story
//! expiry and its job, the moderation hooks each followed in the caller's transaction by a write
//! to the owner's `users` row, and the counter flusher running every 20 ms as production runs
//! it, so the purged users' posts carry pending deltas. Both id orders between the users of a
//! write occur. The bar: no deadlock, in the clients or in the database's own count, no 500 and
//! no 503, no post gone twice. One 503 is the design and not a lock order fault: a publish that
//! could not have the publish lock within `PUBLISH_LOCK_WAIT` (500 ms) answers 503 with
//! Retry-After, so a machine whose commits stall that long sheds a publish. It is counted apart
//! and must carry its Retry-After, and the share of the run it may reach is bounded.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use sn_core::{Id, SocialEvent};
use sn_social::TargetType;
use support::*;

const OPS: [&str; 16] = [
    "like",
    "unlike",
    "comment",
    "comment_delete",
    "post_delete",
    "purge",
    "purge_pair",
    "story",
    "story_expires",
    "story_job",
    "story_delete",
    "remove_post",
    "remove_comment",
    "restrict",
    "like_purged",
    "comment_purged",
];

/// The text of the 503 a publish answers when it could not have the publish lock in time.
const PUBLISH_SHED: &str = "posts are being published";

/// The most of the run's operations a machine too slow for the publish lock may shed: 0.5 per
/// cent. Quiet, the storm sheds none; measured on a loaded machine (CPU and disk saturated
/// beside it) it shed 2 of 43,044, so the bound is 100 times that.
const MAX_SHED_PER_THOUSAND: u64 = 5;

#[derive(Default)]
struct Tally {
    ops: [AtomicU64; OPS.len()],
    failures: [AtomicU64; OPS.len()],
    deadlocks: AtomicU64,
    server_errors: AtomicU64,
    unavailable: AtomicU64,
    /// The 503 of the publish lock, which is the server shedding load as designed.
    shed: AtomicU64,
    shed_without_retry_after: AtomicU64,
    slowest_ms: AtomicU64,
}

impl Tally {
    fn done(&self, op: usize, started: Instant) {
        self.ops[op].fetch_add(1, Ordering::Relaxed);
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.slowest_ms.fetch_max(ms, Ordering::Relaxed);
    }

    fn answer(&self, op: usize, r: &Resp) {
        if r.body.to_string().contains("deadlock") {
            self.deadlocks.fetch_add(1, Ordering::Relaxed);
        }
        if r.status == 503 && r.body.to_string().contains(PUBLISH_SHED) {
            self.shed.fetch_add(1, Ordering::Relaxed);
            if r.headers.get("retry-after").is_none() {
                self.shed_without_retry_after
                    .fetch_add(1, Ordering::Relaxed);
            }
            eprintln!("storm {}: shed, {}", OPS[op], r.body);
        } else if r.status == 503 {
            self.unavailable.fetch_add(1, Ordering::Relaxed);
            eprintln!("storm {}: 503 {}", OPS[op], r.body);
        } else if r.status >= 500 {
            self.server_errors.fetch_add(1, Ordering::Relaxed);
            eprintln!("storm {}: {} {}", OPS[op], r.status, r.body);
        }
    }

    fn failed(&self, op: usize, e: &str) {
        self.failures[op].fetch_add(1, Ordering::Relaxed);
        if e.contains("deadlock") {
            self.deadlocks.fetch_add(1, Ordering::Relaxed);
        }
        eprintln!("storm {} failed: {e}", OPS[op]);
    }
}

/// A small deterministic generator per task, so the storm needs no extra crate.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from((self.0 >> 33) % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
}

/// The `pick`th row of `sql`, which takes the offset as $1 and answers two ids.
async fn pick(pool: &sqlx::PgPool, sql: &'static str, pick: usize) -> Option<(i64, i64)> {
    sqlx::query_as(sql)
        .bind(i64::try_from(pick).unwrap())
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

const LIVE_POST: &str =
    "SELECT id, author_id FROM posts WHERE state = 1 ORDER BY id OFFSET $1 LIMIT 1";
/// The oldest live post of user $1, for the writes aimed at a user a purge may take.
const LIVE_POST_OF: &str = "SELECT id, author_id FROM posts WHERE state = 1 AND author_id = $1 \
     ORDER BY id LIMIT 1";
const VISIBLE_COMMENT: &str = "SELECT c.id, p.author_id FROM comments c \
     JOIN posts p ON p.id = c.post_id WHERE c.state = 1 AND p.state = 1 \
     ORDER BY c.id DESC OFFSET $1 LIMIT 1";
const REMOVABLE_POST: &str =
    "SELECT id, author_id FROM posts WHERE state IN (0, 1, 4) ORDER BY id OFFSET $1 LIMIT 1";

/// A moderation hook in a transaction of its own, followed in it by the write a moderation
/// caller makes to the owner's `users` row (a restriction or a suspension), then the commit.
async fn moderate(
    app: &App,
    pool: &sqlx::PgPool,
    what: &str,
    target: i64,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let id = Id::from_i64(target);
    let owner = match what {
        "post" => app
            .social
            .remove_by_moderation(&mut tx, TargetType::Post, id)
            .await?
            .map(|r| r.owner_id),
        "comment" => app
            .social
            .remove_by_moderation(&mut tx, TargetType::Comment, id)
            .await?
            .map(|r| r.owner_id),
        _ => app.social.restrict_post(&mut tx, id).await?,
    };
    if let Some(owner) = owner {
        sqlx::query("UPDATE users SET restricted = restricted WHERE id = $1")
            .bind(owner.as_i64())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn lock_order_storm_never_deadlocks() {
    let _slot = db_slot_alone().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let pool = app_pool(&db, 14).await;
    // The test's own pools too, so no request of the run waits for a connection to open.
    warm_pool(&db.owner, 4).await;
    warm_pool(&db.app, 4).await;
    let app = Arc::new(app_on(db, pool.clone(), &open_rules()).await);
    let secs: u64 = std::env::var("SN_STORM_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let mut users = Vec::new();
    for i in 0..16 {
        let u = seed(&app, &format!("storm{i}")).await;
        for _ in 0..3 {
            published(&app, &u).await;
        }
        story(&app, &u).await;
        users.push(u);
    }
    let by_id: Arc<HashMap<i64, User>> =
        Arc::new(users.iter().map(|u| (u.id, u.clone())).collect());
    let users = Arc::new(users);
    let tally = Arc::new(Tally::default());
    let job_lock = Arc::new(tokio::sync::Mutex::new(()));
    let gone: Arc<Mutex<HashMap<i64, u32>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut rx = app.bus.subscribe();
    let collector = {
        let gone = gone.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(SocialEvent::PostGone { post_id, .. }) => {
                        *gone.lock().unwrap().entry(post_id.as_i64()).or_default() += 1;
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        panic!("the storm's event reader fell {n} events behind");
                    }
                    Err(_) => return,
                }
            }
        })
    };
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = app
        .social
        .spawn_counter_flusher(Duration::from_millis(20), stopped);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut tasks = Vec::new();
    for worker in 0..10_u64 {
        let (app, users, by_id, tally, pool, job_lock) = (
            app.clone(),
            users.clone(),
            by_id.clone(),
            tally.clone(),
            pool.clone(),
            job_lock.clone(),
        );
        tasks.push(tokio::spawn(async move {
            let mut rng = Lcg(worker * 7919 + 17);
            let owner = app.db.owner.clone();
            while Instant::now() < deadline {
                let actor = &users[rng.below(users.len())];
                let other = &users[rng.below(users.len())];
                let op = rng.below(OPS.len());
                let k = rng.below(64);
                let started = Instant::now();
                match OPS[op] {
                    "like" | "unlike" | "comment" | "like_purged" | "comment_purged" => {
                        // The last two aim at the posts of a user a purge may be taking.
                        let target = if OPS[op].ends_with("purged") {
                            sqlx::query_as(LIVE_POST_OF)
                                .bind(other.id)
                                .fetch_optional(&owner)
                                .await
                                .ok()
                                .flatten()
                        } else {
                            pick(&owner, LIVE_POST, k).await
                        };
                        let Some((post, _)) = target else { continue };
                        let r = match OPS[op] {
                            "like" | "like_purged" => {
                                put_json(&app, &format!("/api/v1/posts/{post}/like"), &json!({"request_id": null}), actor).await
                            }
                            "unlike" => delete(&app, &format!("/api/v1/posts/{post}/like"), actor).await,
                            _ => {
                                post_json(&app, &format!("/api/v1/posts/{post}/comments"), &json!({"body": "storm", "request_id": null}), actor).await
                            }
                        };
                        tally.answer(op, &r);
                    }
                    "comment_delete" => {
                        let Some((c, author)) = pick(&owner, VISIBLE_COMMENT, k % 16).await else {
                            continue;
                        };
                        let Some(author) = by_id.get(&author) else { continue };
                        let r = delete(&app, &format!("/api/v1/comments/{c}"), author).await;
                        tally.answer(op, &r);
                    }
                    "post_delete" | "story_delete" => {
                        let kind: i16 = if OPS[op] == "post_delete" { 1 } else { 4 };
                        let row: Option<i64> = sqlx::query_scalar(
                            "SELECT id FROM posts WHERE author_id = $1 AND state = 1 AND kind = $2 \
                             ORDER BY id LIMIT 1",
                        )
                        .bind(actor.id)
                        .bind(kind)
                        .fetch_optional(&owner)
                        .await
                        .ok()
                        .flatten();
                        if let Some(post) = row {
                            let r = delete(&app, &format!("/api/v1/posts/{post}"), actor).await;
                            tally.answer(op, &r);
                        }
                        let m = app.media.add(actor.id(), "post_image", "ready").await;
                        let kind = if kind == 1 { "photo" } else { "story" };
                        let r = create_kind(&app, actor, kind, &[m]).await;
                        tally.answer(op, &r);
                    }
                    "purge" | "purge_pair" => {
                        let result = if OPS[op] == "purge" {
                            app.social.purge_user(actor.id()).await
                        } else {
                            let (a, b) = tokio::join!(
                                app.social.purge_user(actor.id()),
                                app.social.purge_user(other.id())
                            );
                            a.and(b)
                        };
                        if let Err(e) = result {
                            tally.failed(op, &e.to_string());
                        }
                        // The purged users post again, so purges keep meeting live content.
                        for u in [actor, other] {
                            let m = app.media.add(u.id(), "post_image", "ready").await;
                            let r = create(&app, u, &[m]).await;
                            tally.answer(op, &r);
                            if OPS[op] == "purge" {
                                break;
                            }
                        }
                    }
                    "story" => {
                        let m = app.media.add(actor.id(), "post_image", "ready").await;
                        let r = create_kind(&app, actor, "story", &[m]).await;
                        tally.answer(op, &r);
                    }
                    "story_expires" => {
                        let r = sqlx::query(
                            "UPDATE posts SET expires_at = now() - interval '1 second' WHERE id = ( \
                               SELECT id FROM posts WHERE kind = 4 AND state = 1 AND expires_at > now() \
                               ORDER BY id OFFSET $1 LIMIT 1)",
                        )
                        .bind(i64::try_from(k % 8).unwrap())
                        .execute(&owner)
                        .await;
                        if let Err(e) = r {
                            tally.failed(op, &e.to_string());
                        }
                    }
                    "story_job" => {
                        // The job runs one at a time, as its concurrency of 1 has it.
                        let _one = job_lock.lock().await;
                        if let Err(e) = run_handler(&app, "story.expire", json!({})).await {
                            tally.failed(op, &e);
                        }
                    }
                    "remove_post" | "restrict" => {
                        let sql = if OPS[op] == "restrict" { LIVE_POST } else { REMOVABLE_POST };
                        let Some((post, _)) = pick(&owner, sql, k).await else { continue };
                        let what = if OPS[op] == "restrict" { "restrict" } else { "post" };
                        if let Err(e) = moderate(&app, &pool, what, post).await {
                            tally.failed(op, &e.to_string());
                        }
                        let m = app.media.add(actor.id(), "post_image", "ready").await;
                        let r = create(&app, actor, &[m]).await;
                        tally.answer(op, &r);
                    }
                    "remove_comment" => {
                        let Some((c, _)) = pick(&owner, VISIBLE_COMMENT, k % 16).await else {
                            continue;
                        };
                        if let Err(e) = moderate(&app, &pool, "comment", c).await {
                            tally.failed(op, &e.to_string());
                        }
                    }
                    _ => unreachable!(),
                }
                tally.done(op, started);
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    stop.send(true).unwrap();
    flusher.await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    collector.abort();
    // The statistics reach pg_stat_database within about a second of the transaction's end.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let deadlocks_in_db: i64 = sqlx::query_scalar(
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let mut total = 0;
    let mut failures = 0;
    for (i, name) in OPS.iter().enumerate() {
        total += get(&tally.ops[i]);
        failures += get(&tally.failures[i]);
        eprintln!(
            "storm {name}: {} done, {} failed",
            get(&tally.ops[i]),
            get(&tally.failures[i])
        );
    }
    let twice: Vec<(i64, u32)> = gone
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(p, n)| (*p, *n))
        .collect();
    let released_twice =
        scalar_i64(&app, "SELECT count(*) FROM fake_media WHERE releases > 1").await;
    let purges = get(&tally.ops[5]) + 2 * get(&tally.ops[6]);
    eprintln!(
        "lock order storm: {secs} s, {total} operations, {purges} purges, {} hooks, \
         {failures} failures, {} deadlocks seen, {deadlocks_in_db} deadlocks counted by the \
         database, {} 500s, {} 503s, {} posts gone twice, {released_twice} media released more \
         than once, {} publishes shed with Retry-After, slowest {} ms",
        get(&tally.ops[11]) + get(&tally.ops[12]) + get(&tally.ops[13]),
        get(&tally.deadlocks),
        get(&tally.server_errors),
        get(&tally.unavailable),
        twice.len(),
        get(&tally.shed),
        get(&tally.slowest_ms),
    );
    assert!(purges > 0);
    assert_eq!(get(&tally.deadlocks), 0);
    assert_eq!(deadlocks_in_db, 0);
    assert_eq!(failures, 0);
    assert_eq!(get(&tally.server_errors), 0);
    assert_eq!(get(&tally.unavailable), 0);
    assert_eq!(
        get(&tally.shed_without_retry_after),
        0,
        "a publish was shed without Retry-After"
    );
    assert!(
        get(&tally.shed) * 1000 <= total * MAX_SHED_PER_THOUSAND,
        "{} of {total} operations were shed by the publish lock",
        get(&tally.shed)
    );
    assert!(twice.is_empty(), "posts gone twice: {twice:?}");
}

fn unavailable(message: &str, retry_after: bool) -> Resp {
    let mut headers = axum::http::HeaderMap::new();
    if retry_after {
        headers.insert("retry-after", "1".parse().unwrap());
    }
    Resp {
        status: 503,
        headers,
        body: json!({"error": {"code": "unavailable", "message": message}}),
    }
}

/// The publish lock's 503 is told apart from every other: it is counted as shed, and one without
/// Retry-After is a defect of its own; a busy database or a busy post stays a failure.
#[test]
fn only_the_publish_lock_may_shed_and_it_must_say_when_to_retry() {
    let tally = Tally::default();
    tally.answer(
        0,
        &unavailable("posts are being published, try again shortly", true),
    );
    tally.answer(
        0,
        &unavailable("posts are being published, try again shortly", false),
    );
    tally.answer(
        0,
        &unavailable("the database is busy, try again shortly", true),
    );
    tally.answer(0, &unavailable("the post is busy, try again shortly", true));
    let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
    assert_eq!(get(&tally.shed), 2);
    assert_eq!(get(&tally.shed_without_retry_after), 1);
    assert_eq!(get(&tally.unavailable), 2);
}
