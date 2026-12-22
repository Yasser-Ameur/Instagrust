//! Measurements at scale, ignored by default. Run in release:
//!
//! ```text
//! SN_TEST_DATABASE_URL=... cargo test --release -p sn-graph --lib measure -- --ignored --nocapture
//! ```
//!
//! It seeds 1,000,000 users and about 10,000,000 follows (user 1 is followed by every other user,
//! user 2 follows 5,000, and every user follows 9 more), then measures the routes and the reads
//! the feed uses, the memory of the follower bitmaps, rebuild times and the generic plans.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "measurements fail loudly"
)]

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRef};
use axum::http::{Request, header};
use axum::middleware::from_fn_with_state;
use http_body_util::BodyExt;
use roaring::RoaringBitmap;
use sha2::{Digest, Sha256};
use sn_accounts::{Accounts, session_layer};
use sn_core::{Bus, Config, Id, IdGen, Metrics, RateLimiter, RateRule};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

use crate::Graph;

const USERS: i64 = 1_000_000;
/// Users following another 9 each, on top of the follows of users 1 and 2.
const EXTRA_FOLLOWS: i64 = 9;
const CLIENTS: usize = 16;

#[derive(Clone)]
struct State {
    accounts: Accounts,
    graph: Graph,
    limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}
impl FromRef<State> for Graph {
    fn from_ref(s: &State) -> Graph {
        s.graph.clone()
    }
}
impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

fn summary(name: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let n = samples.len();
    let at = |q: usize| samples[(n * q / 100).min(n - 1)];
    println!(
        "MEASURE {name}: n={n} p50={:.3} ms p99={:.3} ms max={:.3} ms",
        at(50).as_secs_f64() * 1e3,
        at(99).as_secs_f64() * 1e3,
        samples[n - 1].as_secs_f64() * 1e3
    );
}

fn token(n: i64) -> String {
    format!("tok{n:040}")
}

async fn call(router: &Router, method: &str, path: &str, sid: &str) -> u16 {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, format!("sid={sid}"));
    let body = if method == "PUT" {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from("{}")
    } else {
        Body::empty()
    };
    let mut req = builder.body(body).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(std::net::SocketAddr::from(([10, 0, 0, 1], 1))));
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let _ = resp.into_body().collect().await.unwrap();
    status
}

async fn timed(router: &Router, method: &str, path: &str, sid: &str, want: u16) -> Duration {
    let t = Instant::now();
    let status = call(router, method, path, sid).await;
    let took = t.elapsed();
    assert_eq!(status, want, "{method} {path}");
    took
}

async fn seed(owner: &sqlx::PgPool) {
    let t = Instant::now();
    let mut conn = owner.acquire().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SET maintenance_work_mem = '512MB'; \
         INSERT INTO users (id, username, is_private, show_activity, adult_from, \
           feed_mode_default, reels_mode_default, terms_version) \
         SELECT g, substr(md5(g::text), 1, 8) || g, g % 10 = 0, true, current_date - 7000, 3, 3, 1 \
         FROM generate_series(1, {USERS}) g; \
         UPDATE users SET is_private = false WHERE id <= 2; \
         ALTER TABLE follows DROP CONSTRAINT follows_pkey; \
         DROP INDEX follows_followee; \
         INSERT INTO follows (follower_id, followee_id) SELECT g, 1 FROM generate_series(2, {USERS}) g; \
         INSERT INTO follows (follower_id, followee_id) SELECT 2, g FROM generate_series(3, 5002) g; \
         INSERT INTO follows (follower_id, followee_id) \
           SELECT g, f FROM generate_series(3, {USERS}) g, generate_series(1, {EXTRA_FOLLOWS}) k, \
           LATERAL (SELECT ((g::bigint * 7919 + k * 104729) % {USERS}) + 1 AS f) x \
           WHERE f <> g AND f > 2; \
         ALTER TABLE follows ADD PRIMARY KEY (follower_id, followee_id); \
         CREATE INDEX follows_followee ON follows (followee_id, follower_id); \
         INSERT INTO user_counters (user_id, follower_count) \
           SELECT followee_id, count(*) FROM follows GROUP BY followee_id; \
         INSERT INTO user_counters (user_id, following_count) \
           SELECT follower_id, count(*) FROM follows GROUP BY follower_id \
           ON CONFLICT (user_id) DO UPDATE SET following_count = EXCLUDED.following_count; \
         INSERT INTO notifications (id, user_id, kind, actor_id, created_at) \
           SELECT ((((extract(epoch FROM now()) * 1000)::bigint - 1767225600000) << 22)) - g, 1, 3, 100000 + g, now() FROM generate_series(1, 100000) g;"
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    // VACUUM cannot run inside the implicit transaction of a string of several statements.
    for table in ["users", "follows", "user_counters", "notifications"] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("VACUUM ANALYZE {table}")))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    drop(conn);
    let edges: i64 = sqlx::query_scalar("SELECT count(*) FROM follows")
        .fetch_one(owner)
        .await
        .unwrap();
    println!(
        "MEASURE seed: {USERS} users, {edges} follows in {:.1} s",
        t.elapsed().as_secs_f64()
    );
}

async fn sessions(owner: &sqlx::PgPool, users: &[i64]) {
    for u in users {
        sqlx::query(
            "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             VALUES ($1, $1, $2, now() + interval '30 days')",
        )
        .bind(*u)
        .bind(Sha256::digest(token(*u).as_bytes()).to_vec())
        .execute(owner)
        .await
        .unwrap();
    }
}

async fn app_pool(db_name: &str, connections: u32, generic: bool) -> sqlx::PgPool {
    let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    let options = PgConnectOptions::from_str(&url)
        .unwrap()
        .username("snd_app_test")
        .password("snd_test")
        .database(db_name);
    PgPoolOptions::new()
        .max_connections(connections)
        .min_connections(connections)
        .after_connect(move |conn, _| {
            Box::pin(async move {
                if generic {
                    sqlx::query("SET plan_cache_mode = force_generic_plan")
                        .execute(conn)
                        .await?;
                }
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .unwrap()
}

fn open_rules() -> Vec<RateRule> {
    Config::for_tests()
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 100_000_000,
            burst: 10_000_000,
            ..r
        })
        .collect()
}

fn build(pool: sqlx::PgPool) -> (Graph, Router) {
    let limiter = RateLimiter::new(&open_rules());
    let ids = Arc::new(IdGen::new(1002).unwrap());
    let accounts = Accounts::new(
        pool.clone(),
        ids.clone(),
        &Config::for_tests().auth,
        limiter.clone(),
        "http://localhost/m/",
        Metrics::new(),
    )
    .unwrap();
    let graph = Graph::new(
        pool,
        ids,
        accounts.clone(),
        Bus::new(65_536),
        &Config::for_tests().safety,
        Metrics::new(),
    );
    let router = Router::new()
        .nest("/api/v1", crate::router::<State>())
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts,
            graph: graph.clone(),
            limiter,
        });
    (graph, router)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "seeds 10,000,000 rows; run by hand in release"]
async fn measure_at_scale() {
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    seed(&db.owner).await;
    let clients: Vec<i64> = (10..10 + CLIENTS as i64).collect();
    let mut with_sessions = clients.clone();
    with_sessions.extend([1, 2, 3]);
    sessions(&db.owner, &with_sessions).await;
    let pool = app_pool(&db.name, 20, false).await;
    let (graph, router) = build(pool);

    // The profile route is measured on a real name.
    let name: String = sqlx::query_scalar("SELECT username FROM users WHERE id = 4")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    let viewer = token(3);
    for _ in 0..10 {
        call(
            &router,
            "GET",
            &format!("/api/v1/users/by-username/{name}"),
            &viewer,
        )
        .await;
    }
    let mut s = Vec::new();
    for _ in 0..2000 {
        s.push(
            timed(
                &router,
                "GET",
                &format!("/api/v1/users/by-username/{name}"),
                &viewer,
                200,
            )
            .await,
        );
    }
    summary("GET /users/by-username", s);

    for (list, owner) in [("followers", 1), ("following", 2)] {
        let mut first = Vec::new();
        let mut deep = Vec::new();
        for i in 0..500 {
            first.push(
                timed(
                    &router,
                    "GET",
                    &format!("/api/v1/users/{owner}/{list}?limit=50"),
                    &viewer,
                    200,
                )
                .await,
            );
            let cursor = if list == "followers" {
                900_000 + i
            } else {
                4_900 + i % 50
            };
            deep.push(
                timed(
                    &router,
                    "GET",
                    &format!("/api/v1/users/{owner}/{list}?limit=50&cursor={cursor}"),
                    &viewer,
                    200,
                )
                .await,
            );
        }
        summary(
            &format!("GET /users/{owner}/{list} limit 50, first page"),
            first,
        );
        summary(
            &format!("GET /users/{owner}/{list} limit 50, deep page"),
            deep,
        );
    }
    // The same deep page on connections forced to generic plans.
    let (_, generic_router) = build(app_pool(&db.name, 4, true).await);
    let mut deep = Vec::new();
    for i in 0..500 {
        let path = format!("/api/v1/users/1/followers?limit=50&cursor={}", 900_000 + i);
        deep.push(timed(&generic_router, "GET", &path, &viewer, 200).await);
    }
    summary(
        "GET /users/1/followers limit 50, deep page, force_generic_plan",
        deep,
    );
    for prefix in ["a", "3f", "3fa9c"] {
        let mut s = Vec::new();
        for _ in 0..1000 {
            s.push(
                timed(
                    &router,
                    "GET",
                    &format!("/api/v1/search/users?q={prefix}"),
                    &viewer,
                    200,
                )
                .await,
            );
        }
        summary(
            &format!("GET /search/users q={prefix} ({} chars)", prefix.len()),
            s,
        );
    }
    let mut s = Vec::new();
    for _ in 0..1000 {
        s.push(timed(&router, "GET", "/api/v1/notifications", &token(1), 200).await);
    }
    summary("GET /notifications, 100,000 stored", s);
    let mut s = Vec::new();
    for _ in 0..200 {
        s.push(
            timed(
                &router,
                "GET",
                "/api/v1/suggestions/popular-users",
                &viewer,
                200,
            )
            .await,
        );
    }
    summary(
        "GET /suggestions/popular-users (cache warm after the first)",
        s,
    );

    // Follow and unfollow, 16 clients, each on targets of its own.
    let started = Instant::now();
    let mut tasks = Vec::new();
    for (i, c) in clients.iter().enumerate() {
        let (router, sid) = (router.clone(), token(*c));
        tasks.push(tokio::spawn(async move {
            let mut put = Vec::new();
            let mut del = Vec::new();
            for round in 0..200i64 {
                let target = 500_000 + (i as i64) * 1000 + round;
                let target = if target % 10 == 0 { target + 1 } else { target };
                put.push(
                    timed(
                        &router,
                        "PUT",
                        &format!("/api/v1/users/{target}/follow"),
                        &sid,
                        200,
                    )
                    .await,
                );
                del.push(
                    timed(
                        &router,
                        "DELETE",
                        &format!("/api/v1/users/{target}/follow"),
                        &sid,
                        204,
                    )
                    .await,
                );
            }
            (put, del)
        }));
    }
    let mut put = Vec::new();
    let mut del = Vec::new();
    for t in tasks {
        let (p, d) = t.await.unwrap();
        put.extend(p);
        del.extend(d);
    }
    let elapsed = started.elapsed().as_secs_f64();
    let total = put.len() + del.len();
    summary("PUT /users/{id}/follow, 16 clients", put);
    summary("DELETE /users/{id}/follow, 16 clients", del);
    println!(
        "MEASURE follow and unfollow throughput, 16 clients: {total} requests in {elapsed:.2} s = {:.0}/s",
        total as f64 / elapsed
    );

    // 16 clients following one popular target at once (the target's counter row is shared, and
    // the target holds 100,000 notifications inside the dedup window from other actors).
    graph.followers_dense(Id::from_i64(1)).await.unwrap();
    let started = Instant::now();
    let mut tasks = Vec::new();
    for c in clients.iter().copied() {
        let (router, sid) = (router.clone(), token(c));
        tasks.push(tokio::spawn(async move {
            let mut put = Vec::new();
            for _ in 0..100 {
                call(&router, "DELETE", "/api/v1/users/1/follow", &sid).await;
                put.push(timed(&router, "PUT", "/api/v1/users/1/follow", &sid, 200).await);
            }
            put
        }));
    }
    let mut put = Vec::new();
    for t in tasks {
        put.extend(t.await.unwrap());
    }
    summary(
        "PUT /users/1/follow, 16 clients on one target with 100,000 notifications in the window",
        put,
    );
    println!(
        "MEASURE 16 clients unfollow and follow user 1 (1,000,000 followers) 100 times each: {:.0} requests/s",
        3200.0 / started.elapsed().as_secs_f64()
    );

    // The reads the feed uses.
    let followees = graph.followee_ids(Id::from_i64(2)).await.unwrap();
    let mut s = Vec::new();
    let mut visible = 0;
    for _ in 0..200 {
        let t = Instant::now();
        visible = graph
            .visible_authors(Some(Id::from_i64(2)), &followees)
            .await
            .unwrap()
            .len();
        s.push(t.elapsed());
    }
    summary(
        &format!(
            "visible_authors(user following {}, all followees)",
            followees.len()
        ),
        s,
    );
    println!(
        "MEASURE visible_authors result: {visible} ids, about {} bytes as a HashSet<Id>",
        visible * 9 * 8 / 7
    );
    let mut s = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        graph
            .visible_authors(Some(Id::from_i64(3)), &[Id::from_i64(1)])
            .await
            .unwrap();
        s.push(t.elapsed());
    }
    summary("visible_authors(follower of user 1, [user 1])", s);
    let mut s = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        graph.followee_ids(Id::from_i64(2)).await.unwrap();
        s.push(t.elapsed());
    }
    summary("followee_ids(user following 5,000)", s);

    for author in [1i64, 2, 5000] {
        let fresh = build(app_pool(&db.name, 2, false).await).0;
        let t = Instant::now();
        let set = fresh.followers_dense(Id::from_i64(author)).await.unwrap();
        let cold = t.elapsed();
        let t = Instant::now();
        fresh.followers_dense(Id::from_i64(author)).await.unwrap();
        let warm = t.elapsed();
        println!(
            "MEASURE followers_dense(user {author}): {} followers, cold {:.1} ms, cached {:.4} ms, {} bytes serialized",
            set.len(),
            cold.as_secs_f64() * 1e3,
            warm.as_secs_f64() * 1e3,
            set.serialized_size()
        );
    }
    // The same rebuild with generic plans, as a prepared statement may run it.
    let generic = build(app_pool(&db.name, 2, true).await).0;
    let t = Instant::now();
    generic.followers_dense(Id::from_i64(1)).await.unwrap();
    println!(
        "MEASURE followers_dense(user 1) cold under force_generic_plan: {:.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );

    // Every author's follower bitmap at once, from one scan: the most the cache could hold.
    let t = Instant::now();
    let rows: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT f.followee_id, u.dense_id FROM follows f JOIN users u ON u.id = f.follower_id",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    let mut all: HashMap<i64, RoaringBitmap> = HashMap::new();
    for (followee, dense) in &rows {
        all.entry(*followee)
            .or_default()
            .insert(u32::try_from(*dense).unwrap());
    }
    let rebuild = t.elapsed();
    let bytes: usize = all.values().map(|b| b.serialized_size()).sum();
    let counted: usize = all
        .values()
        .map(|b| usize::try_from(crate::bitmap_weight(b)).unwrap())
        .sum();
    println!(
        "MEASURE every follower bitmap: {} authors, {} edges, {:.1} MiB serialized, {:.1} MiB as the cache weighs them, built from one scan in {:.1} s",
        all.len(),
        rows.len(),
        bytes as f64 / 1048576.0,
        counted as f64 / 1048576.0,
        rebuild.as_secs_f64()
    );

    plans(&db.app).await;
}

/// The generic plan of every hot statement at this size; none may scan follows, users or
/// notifications whole.
async fn plans(app: &sqlx::PgPool) {
    let mut conn = app.acquire().await.unwrap();
    sqlx::query("SET plan_cache_mode = force_generic_plan")
        .execute(&mut *conn)
        .await
        .unwrap();
    for (i, (name, sql, args)) in crate::tests::statements().into_iter().enumerate() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE m{i} AS {sql}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        let call = if args.is_empty() {
            format!("EXPLAIN EXECUTE m{i}")
        } else {
            format!("EXPLAIN EXECUTE m{i}({args})")
        };
        let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(call))
            .fetch_all(&mut *conn)
            .await
            .unwrap();
        let plan = lines.join("\n");
        let scans = ["follows", "users", "notifications"]
            .iter()
            .any(|t| plan.contains(&format!("Seq Scan on {t}")));
        println!(
            "MEASURE plan {name}: {} | {}",
            if scans { "SEQ SCAN" } else { "index" },
            lines.first().map(String::as_str).unwrap_or("")
        );
        assert!(!scans, "{name}:\n{plan}");
    }
}
