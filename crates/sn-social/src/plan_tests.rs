//! The cost of the home pull's statements, read from EXPLAIN (ANALYZE, BUFFERS) over 100,000
//! posts, at page 1 and deep in the feed, under custom and generic plans. Run with
//! `--nocapture` to read the figures.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use sqlx::{AssertSqlSafe, PgConnection};

use crate::reads::{followee_probe_sql, followee_window_sql, window_end_sql};

/// A page of 20 asks for 21, and its window is (21 * 4) clamped to 256..2000.
const LIMIT: i64 = 21;
const WINDOW: i64 = 256;
/// A cursor about 90,000 posts below the newest.
const DEEP: i64 = 10_000;

/// 3,000 authors and 6 viewers. Authors 2001 to 3000 have one post each, the oldest 1,000 of
/// the feed; authors 1 to 2000 take turns at the other 99,000. Viewer 1 follows the 1,000 even
/// authors (every other recent post), viewer 2 the same 1,000 and the 1,000 old authors, viewer
/// 3 follows 10 authors spread over the 2,000, viewer 4 only the 1,000 old authors. Viewer 5
/// follows 7,500 more authors, the follow cap, each with one post older than all the others.
const SEED_SQL: &str = "\
INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, state, \
  feed_mode_default, reels_mode_default, terms_version) \
SELECT 10000000 + g, 'author' || g, '', false, true, current_date - 3650, 0, 1, 2, 1 \
FROM generate_series(1, 3000) g;
INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, state, \
  feed_mode_default, reels_mode_default, terms_version) \
SELECT 20000000 + g, 'viewer' || g, '', false, true, current_date - 3650, 0, 1, 2, 1 \
FROM generate_series(1, 6) g;
INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
SELECT 50000000 + g, g, 10002000 + g, 1, 1, '', now() FROM generate_series(1, 1000) g;
INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
SELECT 50000000 + g, g, 10000001 + (g % 2000), 1, 1, '', now() FROM generate_series(1001, 100000) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000001, 10000000 + 2 * g FROM generate_series(1, 1000) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000002, 10000000 + 2 * g FROM generate_series(1, 1000) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000002, 10002000 + g FROM generate_series(1, 1000) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000003, 10000000 + 200 * g FROM generate_series(1, 10) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000004, 10002000 + g FROM generate_series(1, 1000) g;
INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, state, \
  feed_mode_default, reels_mode_default, terms_version) \
SELECT 30000000 + g, 'capped' || g, '', false, true, current_date - 3650, 0, 1, 2, 1 \
FROM generate_series(1, 7500) g;
INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at) \
SELECT 60000000 + g, -g, 30000000 + g, 1, 1, '', now() FROM generate_series(1, 7500) g;
INSERT INTO follows (follower_id, followee_id) SELECT 20000005, 30000000 + g FROM generate_series(1, 7500) g;
ANALYZE users; ANALYZE posts; ANALYZE follows; ANALYZE blocks; ANALYZE mutes; ANALYZE not_interested;";

/// Shared buffers touched and execution time of one statement.
#[derive(Clone, Copy, Debug, Default)]
struct Cost {
    buffers: i64,
    ms: f64,
    statements: usize,
}

impl std::ops::Add for Cost {
    type Output = Cost;
    fn add(self, o: Cost) -> Cost {
        Cost {
            buffers: self.buffers + o.buffers,
            ms: self.ms + o.ms,
            statements: self.statements + o.statements,
        }
    }
}

fn number_after(line: &str, key: &str) -> i64 {
    line.split(key)
        .nth(1)
        .map(|rest| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// EXPLAIN (ANALYZE, BUFFERS) of `sql` as a prepared statement with bigint `args`, its plan
/// forced generic or custom.
async fn explain(conn: &mut PgConnection, generic: bool, sql: &str, args: &[i64]) -> Cost {
    let mode = if generic {
        "force_generic_plan"
    } else {
        "force_custom_plan"
    };
    let types = vec!["bigint"; args.len()].join(", ");
    let values: Vec<String> = args.iter().map(i64::to_string).collect();
    sqlx::raw_sql(AssertSqlSafe(format!(
        "SET plan_cache_mode = {mode}; PREPARE q ({types}) AS {sql}"
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    let call = format!(
        "EXPLAIN (ANALYZE, BUFFERS) EXECUTE q ({})",
        values.join(", ")
    );
    // Twice: the second run is the warm one.
    let _: Vec<String> = sqlx::query_scalar(AssertSqlSafe(call.clone()))
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let lines: Vec<String> = sqlx::query_scalar(AssertSqlSafe(call))
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql("DEALLOCATE q; RESET plan_cache_mode")
        .execute(&mut *conn)
        .await
        .unwrap();
    // The first Buffers line is the top node's, which counts its children's.
    let top = lines
        .iter()
        .find(|l| l.trim_start().starts_with("Buffers: shared"))
        .cloned()
        .unwrap_or_default();
    let ms = lines
        .iter()
        .find_map(|l| l.trim().strip_prefix("Execution Time: "))
        .and_then(|t| t.trim_end_matches(" ms").parse().ok())
        .unwrap_or(0.0);
    Cost {
        buffers: number_after(&top, "hit=") + number_after(&top, "read="),
        ms,
        statements: 1,
    }
}

/// The statements `followee_posts` runs for one page of `viewer` below `before`, and their cost.
async fn page(conn: &mut PgConnection, generic: bool, viewer: i64, before: i64) -> Cost {
    let window = followee_window_sql(WINDOW, LIMIT);
    let found = sqlx::query(AssertSqlSafe(window.clone()))
        .bind(viewer)
        .bind(before)
        .fetch_all(&mut *conn)
        .await
        .unwrap()
        .len();
    let mut cost = explain(conn, generic, &window, &[viewer, before]).await;
    let missing = LIMIT - i64::try_from(found).unwrap();
    if missing <= 0 {
        return cost;
    }
    let end_sql = window_end_sql(WINDOW);
    let end: Option<i64> = sqlx::query_scalar(AssertSqlSafe(end_sql.clone()))
        .bind(before)
        .fetch_optional(&mut *conn)
        .await
        .unwrap();
    cost = cost + explain(conn, generic, &end_sql, &[before]).await;
    if let Some(end) = end {
        cost = cost + explain(conn, generic, &followee_probe_sql(missing), &[viewer, end]).await;
    }
    cost
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_pull_cost_holds_with_followees_and_depth() {
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    sqlx::raw_sql(SEED_SQL).execute(&db.owner).await.unwrap();
    let mut conn = db.owner.acquire().await.unwrap();
    let shapes = [
        ("1,000 followees, half the posts", 20_000_001_i64),
        ("2,000 followees, half the posts", 20_000_002),
        ("10 followees, sparse", 20_000_003),
        ("1,000 followees, all posts old", 20_000_004),
        ("7,500 followees, all posts old", 20_000_005),
    ];
    let mut costs = std::collections::HashMap::new();
    for generic in [false, true] {
        for (name, viewer) in shapes {
            for (depth, before) in [("page 1", i64::MAX), ("deep", DEEP)] {
                let c = page(&mut conn, generic, viewer, before).await;
                let plan = if generic { "generic" } else { "custom" };
                eprintln!(
                    "home pull | {name} | {depth} | {plan} plan | {} statements | {} buffers | {:.3} ms",
                    c.statements, c.buffers, c.ms
                );
                costs.insert((generic, viewer, before), c);
            }
        }
    }
    for generic in [false, true] {
        let cost = |viewer: i64, before: i64| costs[&(generic, viewer, before)].buffers;
        // The window path: the same cost deep in the feed, and with twice the followees.
        let base = cost(20_000_001, i64::MAX);
        for (viewer, before) in [
            (20_000_001, DEEP),
            (20_000_002, i64::MAX),
            (20_000_002, DEEP),
        ] {
            let c = cost(viewer, before);
            assert!(
                c * 10 <= base * 12,
                "generic {generic}: {c} buffers against {base} at page 1"
            );
        }
        // The probe path pays the window, at most 4 buffers a row, then at most 10 buffers per
        // followee, and no more deep in the feed than at page 1.
        for (viewer, followees) in [(20_000_003, 10), (20_000_004, 1_000), (20_000_005, 7_500)] {
            let (top, deep) = (cost(viewer, i64::MAX), cost(viewer, DEEP));
            assert!(
                deep * 10 <= top * 12,
                "generic {generic}, viewer {viewer}: {top} buffers at page 1, {deep} deep"
            );
            assert!(
                top.max(deep) <= 4 * WINDOW + 10 * followees,
                "generic {generic}, viewer {viewer}: {top} and {deep} buffers"
            );
        }
    }
    // The time at the follow cap is printed, not asserted: it doubles when the suite's other
    // tests share the machine, and the buffer bound above is what the code controls.
}

/// Removing a comment's notification reads `notifications_dedup`, not every notification of
/// the post's author through `notifications_user`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comment_notification_delete_uses_the_dedup_index() {
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO users (id, username, display_name, is_private, show_activity, adult_from, \
           state, feed_mode_default, reels_mode_default, terms_version) \
         SELECT g, 'user' || g, '', false, true, current_date - 3650, 0, 1, 2, 1 \
         FROM generate_series(1, 201) g; \
         INSERT INTO notifications (id, user_id, kind, actor_id, post_id, comment_id) \
         SELECT g, 1, 1 + g % 2, 2 + g % 200, 1000 + g % 500, CASE WHEN g % 2 = 1 THEN g END \
         FROM generate_series(1, 50000) g; \
         ANALYZE notifications;",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    let sql = format!(
        "EXPLAIN (GENERIC_PLAN) {}",
        crate::comments::DELETE_COMMENT_NOTIFICATION_SQL
    );
    // The simple protocol: the extended one would ask for the parameters' values.
    let rows = sqlx::raw_sql(AssertSqlSafe(sql))
        .fetch_all(&db.owner)
        .await
        .unwrap();
    let plan = rows
        .iter()
        .map(|r| sqlx::Row::get::<String, _>(r, 0))
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!("{plan}");
    assert!(plan.contains("notifications_dedup"), "{plan}");
    // Every key column the delete relies on is an index condition, not a filter after it: the
    // kind term and the post term written as the index's expression.
    let cond = plan
        .lines()
        .find(|l| l.contains("Index Cond"))
        .unwrap_or_default();
    for term in [
        "(user_id = $1)",
        "(actor_id = $2)",
        "(kind = 2)",
        "COALESCE(post_id",
    ] {
        assert!(
            cond.contains(term),
            "{term} missing from {cond:?} in {plan}"
        );
    }
}
