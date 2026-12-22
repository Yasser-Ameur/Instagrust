#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests fail loudly"
)]

use std::sync::Arc;
use std::time::Duration;

use roaring::RoaringBitmap;

use crate::{prune, routes};

/// The smallest id minted one day ago, as an SQL expression: the first id of the notification
/// dedup window.
const WINDOW_START: &str = "((((extract(epoch FROM now() - interval '1 day') * 1000)::bigint \
     - 1767225600000) << 22))";

/// Every statement of a hot path, with arguments to plan it with: a user followed by 40,000 and
/// following 5,000 (user 1), a viewer (user 7) and a list cursor in the middle.
pub(crate) fn statements() -> Vec<(&'static str, String, String)> {
    let mut all: Vec<(&'static str, String, String)> = vec![
        (
            "visible_authors",
            crate::VISIBLE_AUTHORS_SQL.to_owned(),
            "7, ARRAY[1,2,3,40005]::bigint[]".to_owned(),
        ),
        (
            "relationship",
            crate::RELATIONSHIP_SQL.to_owned(),
            "7, 1".to_owned(),
        ),
        ("hidden_set", crate::HIDDEN_SQL.to_owned(), "7".to_owned()),
        (
            "follower_load_page",
            crate::FOLLOWER_LOAD_PAGE_SQL.to_owned(),
            "1, 0, 8192".to_owned(),
        ),
        (
            "follower_counts",
            crate::FOLLOWER_COUNTS_SQL.to_owned(),
            "ARRAY[1,2,3]::bigint[]".to_owned(),
        ),
        (
            "followee_ids",
            crate::FOLLOWEE_IDS_SQL.to_owned(),
            "1".to_owned(),
        ),
        (
            "may_message",
            crate::MAY_MESSAGE_SQL.to_owned(),
            "7, 1".to_owned(),
        ),
        (
            "follows_all",
            crate::FOLLOWS_ALL_SQL.to_owned(),
            "1, ARRAY[40002,40003]::bigint[]".to_owned(),
        ),
        (
            "notify_check",
            crate::NOTIFY_CHECK_SQL.to_owned(),
            format!("1, 7, 3::smallint, NULL::bigint, {WINDOW_START}, true"),
        ),
        ("prune", prune::prune_sql(180), String::new()),
    ];
    for (name, sql) in routes::hot_statements() {
        let args = match name {
            "profile" => "7, 'usr1'",
            "search" => "7, 'usr1', 'usr2'",
            "popular_shown" => "7, ARRAY[1,2,3]::bigint[]",
            "followers_page" | "following_page" => "7, 1, 20000",
            "notifications_page" => "1, 9223372036854775807",
            "lock_users" => "ARRAY[1,7]::bigint[]",
            _ => "7, 1",
        };
        all.push((name, sql, args.to_owned()));
    }
    all
}

/// 50,000 users, user 1 followed by 40,000 and following 5,000, blocks, mutes, counters, and
/// 300,000 notifications inside the dedup window: 50,000 for users 1 to 50, 50,000 more for
/// user 1 from 1,000 actors, and 200,000 more for user 1, each about its own post: a third
/// likes from actor 7000, a third comments from actor 7000, a third likes from other actors.
const SEED: &str = "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
       feed_mode_default, reels_mode_default, terms_version) \
     SELECT g, 'usr' || g, false, true, current_date - 7000, 3, 3, 1 \
     FROM generate_series(1, 50000) g; \
     INSERT INTO follows (follower_id, followee_id) SELECT g, 1 FROM generate_series(2, 40001) g; \
     INSERT INTO follows (follower_id, followee_id) SELECT 1, g FROM generate_series(40002, 45001) g; \
     INSERT INTO follows (follower_id, followee_id) SELECT g, g + 1 FROM generate_series(2, 49999) g; \
     INSERT INTO blocks (blocker_id, blocked_id) SELECT g, g + 7 FROM generate_series(10, 2000) g; \
     INSERT INTO mutes (muter_id, muted_id) SELECT g, g + 3 FROM generate_series(10, 2000) g; \
     INSERT INTO user_counters (user_id, follower_count) SELECT g, g % 100 FROM generate_series(1, 50000) g; \
     INSERT INTO notifications (id, user_id, kind, actor_id) \
     SELECT ((((extract(epoch FROM now()) * 1000)::bigint - 1767225600000) << 22)) - g, \
       CASE WHEN g <= 50000 THEN 1 + (g % 50) ELSE 1 END, 1 + (g % 3), 2 + (g % 1000) \
     FROM generate_series(1, 100000) g; \
     INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
     SELECT ((((extract(epoch FROM now()) * 1000)::bigint - 1767225600000) << 22)) - 100000 - g, \
       1, CASE g % 3 WHEN 1 THEN 2 ELSE 1 END, CASE g % 3 WHEN 2 THEN 2 + g % 1000 ELSE 7000 END, g \
     FROM generate_series(1, 200000) g; \
     ANALYZE users; ANALYZE follows; ANALYZE notifications; ANALYZE user_counters; \
     ANALYZE blocks; ANALYZE mutes;";

async fn seeded() -> Option<sn_db::testing::TestDb> {
    let db = sn_db::testing::test_db(module_path!()).await?;
    sqlx::raw_sql(SEED).execute(&db.owner).await.unwrap();
    Some(db)
}

/// Under `plan_cache_mode = force_generic_plan`, which is what a prepared statement gets after
/// its fifth run when the generic plan looks no worse, every hot statement keeps an index plan:
/// no sequential scan of follows, users or notifications. The popular ranking reads all of
/// `user_counters` by design, once a minute; it is planned too, and must not scan follows or
/// notifications.
#[tokio::test]
async fn hot_statements_keep_index_plans() {
    let Some(db) = seeded().await else {
        return;
    };
    let mut conn = db.app.acquire().await.unwrap();
    sqlx::query("SET plan_cache_mode = force_generic_plan")
        .execute(&mut *conn)
        .await
        .unwrap();
    let mut all = statements();
    all.push((
        "popular_ranking",
        crate::POPULAR_SQL.to_owned(),
        String::new(),
    ));
    let mut seen = 0;
    for (i, (name, sql, args)) in all.into_iter().enumerate() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE p{i} AS {sql}")))
            .execute(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let call = if args.is_empty() {
            format!("EXPLAIN EXECUTE p{i}")
        } else {
            format!("EXPLAIN EXECUTE p{i}({args})")
        };
        let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(call))
            .fetch_all(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let plan = lines.join("\n");
        let tables: &[&str] = if name == "popular_ranking" {
            &["follows", "notifications"]
        } else {
            &["follows", "users", "notifications"]
        };
        for table in tables {
            assert!(
                !plan.contains(&format!("Seq Scan on {table}")),
                "{name} scans {table}:\n{plan}"
            );
        }
        // A search must bound its scan by the prefix range, not walk the whole name index.
        if name == "search" {
            assert!(
                lines
                    .iter()
                    .any(|l| l.contains("Index Cond") && l.contains("~>=~") && l.contains("~<~")),
                "search does not bound the index scan by the prefix:\n{plan}"
            );
        }
        if name == "notify_check" {
            assert!(plan.contains("notifications_dedup"), "{plan}");
        }
        seen += 1;
    }
    assert!(seen >= 22);
    drop(conn);
}

/// A purge deletes the notifications the user acted in and the mutes of the user through an
/// index, not a scan of the table under the user's row lock: with a million notifications and
/// 50,000 mutes, under both plan modes, for user 7001, who acted in 14 notifications. Actor
/// 7000, in 133,000 of them, a seventh of the table, is measured and may be scanned.
#[tokio::test]
async fn purge_deletes_through_indexes() {
    let Some(db) = seeded().await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO notifications (id, user_id, kind, actor_id) \
         SELECT ((((extract(epoch FROM now()) * 1000)::bigint - 1767225600000) << 22)) \
           - 300000 - g, 2 + (g % 49999), 1 + (g % 3), 2 + (g % 49000) \
         FROM generate_series(1, 700000) g; \
         INSERT INTO mutes (muter_id, muted_id) \
         SELECT g, 1 + (g * 7) % 50000 FROM generate_series(2001, 50000) g \
         WHERE 1 + (g * 7) % 50000 <> g; \
         INSERT INTO mutes (muter_id, muted_id) VALUES (3, 7000), (4, 7000); \
         ANALYZE notifications; ANALYZE mutes;",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    for (user, mode) in [
        (7001, "force_custom_plan"),
        (7001, "force_generic_plan"),
        (7000, "force_custom_plan"),
    ] {
        for (name, sql, table) in [
            (
                "notifications",
                crate::purge::PURGE_NOTIFICATIONS_SQL,
                "notifications",
            ),
            ("mutes", crate::purge::PURGE_MUTES_SQL, "mutes"),
        ] {
            let mut tx = db.owner.begin().await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "SET LOCAL plan_cache_mode = {mode}; PREPARE d AS {sql}"
            )))
            .execute(&mut *tx)
            .await
            .unwrap();
            let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS) EXECUTE d({user})"
            )))
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            let plan = lines.join("\n");
            let took = lines
                .iter()
                .find(|l| l.starts_with("Execution Time"))
                .cloned()
                .unwrap_or_default();
            println!(
                "purge of {name} of {user}, {mode}: {took}, {} buffers",
                buffers(&lines)
            );
            sqlx::raw_sql("DEALLOCATE d")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.rollback().await.unwrap();
            assert!(
                user == 7000 || !plan.contains(&format!("Seq Scan on {table}")),
                "the purge of {name} scans {table} ({mode}):\n{plan}"
            );
        }
    }
}

/// The buffers a statement read, from the first `Buffers:` line of EXPLAIN (ANALYZE, BUFFERS).
fn buffers(lines: &[String]) -> u64 {
    let line = lines
        .iter()
        .find(|l| l.contains("Buffers:"))
        .unwrap_or_else(|| panic!("no Buffers line:\n{}", lines.join("\n")));
    line.split_whitespace()
        .filter_map(|w| w.split_once('=').map(|(_, n)| n.trim_end_matches(',')))
        .filter_map(|n| n.parse::<u64>().ok())
        .sum()
}

/// The dedup check of `notify` uses `notifications_dedup` and reads a bounded number of buffers
/// under both plan modes when the user holds 250,000 notifications inside the window, 133,000
/// of them likes and comments from the very actor checked, so a follow holds its locks for as long as a
/// few index pages take, not the user's whole window.
#[tokio::test]
async fn notify_dedup_reads_bounded_buffers() {
    let Some(db) = seeded().await else {
        return;
    };
    // Actor 7000 has one earlier follow notification for user 1.
    sqlx::raw_sql(
        "INSERT INTO notifications (id, user_id, kind, actor_id) \
         VALUES (((((extract(epoch FROM now()) * 1000)::bigint - 1767225600000) << 22)) + 1, 1, 3, 7000)",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let mut conn = db.app.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET plan_cache_mode = {mode}; PREPARE d AS {}",
            crate::NOTIFY_CHECK_SQL
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        // A follow from the commenting actor, a follow from another actor, and a like from the
        // commenting actor about a post nobody liked.
        for (actor, kind, post) in [(7000, 3, "NULL"), (4242, 3, "NULL"), (7000, 1, "999999999")] {
            let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS) EXECUTE d(1, {actor}, {kind}::smallint, \
                 {post}::bigint, {WINDOW_START}, true)"
            )))
            .fetch_all(&mut *conn)
            .await
            .unwrap();
            let read = buffers(&lines);
            println!("notify dedup check, {mode}, actor {actor}, kind {kind}: {read} buffers");
            assert!(
                lines.iter().any(|l| l.contains("notifications_dedup")),
                "{mode}, actor {actor}: the check does not use notifications_dedup\n{}",
                lines.join("\n")
            );
            assert!(
                read <= 30,
                "{mode}, actor {actor}: {read} buffers\n{}",
                lines.join("\n")
            );
        }
        sqlx::raw_sql("DEALLOCATE d; RESET plan_cache_mode")
            .execute(&mut *conn)
            .await
            .unwrap();
    }
}

/// Private bytes and the working set of this process on Windows, the resident set twice on
/// Linux.
fn process_memory() -> (u64, u64) {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "$p = Get-Process -Id {}; [string]$p.PrivateMemorySize64 + ' ' + [string]$p.WorkingSet64",
                    std::process::id()
                ),
            ])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut fields = text.split_whitespace().map(|f| f.parse().unwrap());
        (fields.next().unwrap(), fields.next().unwrap())
    }
    #[cfg(not(windows))]
    {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
        let pages: u64 = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
        (pages * 4096, pages * 4096)
    }
}

/// A bitmap of `n` followers, five of every six dense ids, held in bitset containers like a
/// popular author's.
fn popular_bitmap(n: u32) -> RoaringBitmap {
    RoaringBitmap::from_sorted_iter((0..n).map(|i| i + i / 5)).unwrap()
}

/// The followers of `author` in the memory seed (users 1 to 1,000,000 hold dense ids
/// 1 to 1,000,000): authors 1 to 3 are followed by every user from 4, authors 10 to 269 by the
/// users from 300 whose id plus the author's is a multiple of 15, and authors 300,000 to
/// 399,999 by the users g, other than the author, with 300,000 + (g * 7,919) mod 100,000 equal
/// to the author (`inverse` is 7,919's inverse modulo 100,000). Built as a load builds them.
fn gate_followers(author: u32, inverse: u64) -> RoaringBitmap {
    match author {
        1..=3 => RoaringBitmap::from_sorted_iter(4..=1_000_000).unwrap(),
        10..=269 => RoaringBitmap::from_sorted_iter(
            (300..=1_000_000u32).filter(|g| (g + author).is_multiple_of(15)),
        )
        .unwrap(),
        _ => {
            let first = u32::try_from(u64::from(author - 300_000) * inverse % 100_000).unwrap();
            RoaringBitmap::from_sorted_iter(
                (0..=10u32)
                    .map(|k| first + k * 100_000)
                    .filter(|g| (1..=1_000_000).contains(g) && *g != author),
            )
            .unwrap()
        }
    }
}

/// Loads one shape of the memory probe through a follower cache at its real cap, in
/// this process, and prints the growth of the process; `followers_cache_memory_within_budget`
/// runs it in a fresh process per shape. The shapes are the probe's: the 263 large authors,
/// the 100,000 small ones, and the small ones with a large one after every 400th, each list
/// loaded in order and its last 20,000 authors read again in reverse.
#[test]
#[ignore = "run by followers_cache_memory_within_budget, one fresh process per shape"]
fn cache_memory_shape() {
    let Ok(shape) = std::env::var("SN_CACHE_SHAPE") else {
        return;
    };
    let large: Vec<u32> = (1..=3).chain(10..270).collect();
    let small: Vec<u32> = (300_000..400_000).collect();
    let authors = match shape.as_str() {
        "large" => large,
        "small" => small,
        _ => {
            let mut mix = Vec::new();
            for (i, s) in small.iter().enumerate() {
                mix.push(*s);
                if i % 400 == 0 {
                    mix.push(large[(i / 400) % large.len()]);
                }
            }
            mix
        }
    };
    let inverse = (1..100_000u64).find(|x| x * 7919 % 100_000 == 1).unwrap();
    let before = process_memory();
    let cache = crate::followers_cache(crate::FOLLOWERS_CACHE_BYTES, Duration::from_secs(600));
    let mut offered: u64 = 0;
    let mut load = |author: u32| {
        let key = i64::from(author);
        if cache.get(&key).is_none() {
            let b = gate_followers(author, inverse);
            offered += u64::from(crate::bitmap_weight(&b));
            cache.insert(key, Arc::new(b));
        }
    };
    for (i, a) in authors.iter().enumerate() {
        load(*a);
        if i % 256 == 255 {
            cache.run_pending_tasks();
        }
    }
    for a in authors.iter().rev().take(20_000) {
        load(*a);
    }
    cache.run_pending_tasks();
    let after = process_memory();
    println!(
        "SHAPE {shape} private={} working={} weight={} entries={} offered={offered}",
        after.0.saturating_sub(before.0),
        after.1.saturating_sub(before.1),
        cache.weighted_size(),
        cache.entry_count()
    );
    drop(cache);
}

/// Runs `cache_memory_shape` for `shape` in a fresh process of this test binary: (growth of
/// private bytes, growth of the working set, weight the cache holds, entries).
fn shape_growth(shape: &str) -> (u64, u64, u64, u64) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "tests::cache_memory_shape",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("SN_CACHE_SHAPE", shape)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text
        .lines()
        .find_map(|l| l.find("SHAPE ").map(|at| &l[at..]))
        .unwrap_or_else(|| panic!("no SHAPE line for {shape}:\n{text}"));
    println!("{line}");
    let field = |name: &str| -> u64 {
        line.split_whitespace()
            .find_map(|w| w.strip_prefix(name))
            .unwrap()
            .parse()
            .unwrap()
    };
    (
        field("private="),
        field("working="),
        field("weight="),
        field("entries="),
    )
}

/// The process growth, in private bytes and the working set (the resident set on Linux), may
/// exceed this many times the cache's cap only on a regression. It is a tripwire on a noisy
/// process figure, not a bound: run alone 60 times on 2026-12-07, `large` measured 1.08 to 1.26
/// (a spread of 0.18) and `small` and `mix` 0.71 to 0.78, so 1.45 leaves more than one whole
/// spread above the highest figure seen.
const PROCESS_TRIPWIRE: f64 = 1.45;

/// The follower cache holds at most its cap by weight, and the process growth stays under
/// `PROCESS_TRIPWIRE`, for each shape of the memory probe, measured in a fresh process
/// per shape. Each shape offers more than the cap.
#[test]
fn followers_cache_memory_within_budget() {
    let cap = crate::FOLLOWERS_CACHE_BYTES;
    let mut over = Vec::new();
    for shape in ["small", "large", "mix"] {
        let (private, working, weight, entries) = shape_growth(shape);
        let ratio = |bytes: u64| bytes as f64 / cap as f64;
        println!(
            "{shape}: {entries} entries weighing {weight} bytes; private grew {:.2} and the \
             working set {:.2} times the cap",
            ratio(private),
            ratio(working)
        );
        assert!(weight <= cap);
        for (what, growth) in [("private", private), ("working set", working)] {
            if ratio(growth) > PROCESS_TRIPWIRE {
                over.push(format!(
                    "{shape}: {what} grew {growth} bytes, {:.2} times the cap",
                    ratio(growth)
                ));
            }
        }
    }
    assert!(over.is_empty(), "{over:?}");
}

/// A popular author's bitmap weighs what it holds: within 10 percent of its serialized size plus
/// the entry overhead, so the cache does not evict it as if it were many times larger.
#[test]
fn popular_bitmap_weighs_its_size() {
    let b = popular_bitmap(1_000_000);
    let weight = f64::from(crate::bitmap_weight(&b));
    let real = (b.serialized_size() + crate::ENTRY_OVERHEAD) as f64;
    assert!(
        (weight - real).abs() <= real / 10.0,
        "a 1,000,000 follower bitmap weighs {weight} bytes against {real}"
    );
}

/// A bitmap expires its time to live after it was loaded, and an update in place does not
/// extend that, so a second process's follows are seen within the time to live.
#[test]
fn followers_cache_entries_expire_from_load() {
    let cache = crate::followers_cache(1 << 20, Duration::from_millis(300));
    cache.insert(1, Arc::new(RoaringBitmap::from_iter([1u32])));
    std::thread::sleep(Duration::from_millis(150));
    // An update in place, as a follow makes it.
    cache.insert(1, Arc::new(RoaringBitmap::from_iter([1u32, 2])));
    assert!(cache.get(&1).is_some());
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        cache.get(&1).is_none(),
        "the update extended the time to live"
    );
}

/// The value of a counter in the registry's rendering, 0 when absent.
fn rendered(metrics: &sn_core::Metrics, series: &str) -> u64 {
    metrics
        .render()
        .lines()
        .find_map(|l| l.strip_prefix(series).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

/// More unknown commit outcomes at once than the quarantine holds (10,000 keys): the first
/// ones stay in quarantine, and each further one clears the whole follower cache, counted.
#[test]
fn quarantine_overflow_clears_the_cache() {
    let metrics = sn_core::Metrics::new();
    let quarantines = metrics.counter("sn_graph_cache_quarantine_total", &[]);
    let overflows = metrics.counter("sn_graph_cache_quarantine_overflow_total", &[]);
    let cache =
        crate::VersionedCache::new(crate::followers_cache(1 << 20, Duration::from_secs(600)));
    let lose = |key: i64| {
        crate::FollowersWrite {
            cache: &cache,
            key,
            outcome: crate::Outcome::Unknown,
            quarantines: &quarantines,
            overflows: &overflows,
        }
        .lost();
    };
    for key in 0..10_000 {
        lose(key);
    }
    cache
        .cache
        .insert(-1, Arc::new(RoaringBitmap::from_iter([1u32])));
    lose(10_000);
    assert!(
        cache.get(-1).is_none(),
        "a full quarantine left the rest of the cache in place"
    );
    assert_eq!(
        (
            rendered(&metrics, "sn_graph_cache_quarantine_total"),
            rendered(&metrics, "sn_graph_cache_quarantine_overflow_total")
        ),
        (10_000, 1)
    );
    assert!(
        cache.ticket(0).open.is_none(),
        "the first quarantine was dropped"
    );
}

/// A bitmap heavier than the cache's cap is never held: the load that built it serves it, and
/// the cache drops it at once. A lighter one is held.
#[test]
fn bitmap_heavier_than_the_cap_is_not_cached() {
    let heavy: RoaringBitmap = (0..20_u32).map(|i| i * 65_536).collect();
    let weight = u64::from(crate::bitmap_weight(&heavy));
    let cache = crate::followers_cache(weight - 1, Duration::from_secs(600));
    cache.insert(1, Arc::new(heavy));
    cache.insert(2, Arc::new(RoaringBitmap::from_iter([7_u32])));
    cache.run_pending_tasks();
    assert!(cache.get(&1).is_none(), "a bitmap over the cap was cached");
    assert!(
        cache.get(&2).is_some(),
        "a bitmap under the cap was not cached"
    );
}
