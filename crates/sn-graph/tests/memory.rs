#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The follower cache's memory through real loads: the memory probe, seed and load
//! pattern alike, one fresh process per shape. Seeding 25 million follows takes minutes, so the
//! test is ignored and run by the gates on its own:
//! `cargo test -p sn-graph --test memory -- --ignored --nocapture`.

mod common;

use std::time::Duration;

use common::*;
use sn_core::Id;

/// The working set of this process in MiB (the resident set on Linux), as the probe reads it.
fn working_set_mib() -> f64 {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {}).WorkingSet64", std::process::id()),
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<f64>()
            .unwrap()
            / 1_048_576.0
    }
    #[cfg(not(windows))]
    {
        resident_bytes() / 1_048_576.0
    }
}

#[cfg(not(windows))]
fn resident_bytes() -> f64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: f64 = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
    pages * 4096.0
}

/// Samples the working set every few milliseconds until dropped and keeps the largest, in
/// bytes: a long lived PowerShell on Windows, a thread reading `/proc` on Linux. The process
/// high water mark would include the start up's own peak.
struct PeakSampler {
    peak: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(windows)]
    child: std::process::Child,
}

impl PeakSampler {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let peak = std::sync::Arc::new(AtomicU64::new(0));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        {
            use std::io::BufRead;
            let mut child = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "$p = Get-Process -Id {}; while ($true) {{ $p.Refresh();                          $p.WorkingSet64; Start-Sleep -Milliseconds 20 }}",
                        std::process::id()
                    ),
                ])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
            let max = peak.clone();
            std::thread::spawn(move || {
                for line in lines.map_while(Result::ok) {
                    if let Ok(bytes) = line.trim().parse::<u64>() {
                        max.fetch_max(bytes, Ordering::Relaxed);
                    }
                }
            });
            // The first sample shows the sampler runs.
            while peak.load(Ordering::Relaxed) == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            PeakSampler { peak, stop, child }
        }
        #[cfg(not(windows))]
        {
            let (max, halt) = (peak.clone(), stop.clone());
            std::thread::spawn(move || {
                while !halt.load(Ordering::Relaxed) {
                    max.fetch_max(resident_bytes() as u64, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            PeakSampler { peak, stop }
        }
    }

    fn peak_mib(&self) -> f64 {
        self.peak.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1_048_576.0
    }
}

impl Drop for PeakSampler {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        #[cfg(windows)]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The cache's cap in MiB.
const CAP_MIB: f64 = 24.0;
/// A tripwire, not a bound: with 16 loads in parallel (`large16`) the process total, at its
/// peak and 5 s after the loads, grows by at most this many times the cap. Above what the
/// process holds reachable it counts free heap the allocator keeps (allocator retention), which
/// DESIGN 4.7.1 records as measured, not guaranteed.
const PROCESS_TRIPWIRE: f64 = 2.00;
/// One page of a load: `FOLLOWER_PAGE_ROWS` decoded pairs of a follower id and a dense id,
/// 16 bytes each, and the page's dense ids sorted, 4 bytes each.
const PAGE_BYTES: f64 = sn_graph::FOLLOWER_PAGE_ROWS as f64 * 20.0;
/// What a load costs besides its data, whatever the follower count: its connection's buffers
/// and statements and the runtime's first use, measured 0.4 to 0.8 MB for loads of 1,000,000
/// and 4,000,000 followers less their page and bitmap.
const LOAD_FIXED_BYTES: f64 = 1_048_576.0;
/// One load's working memory for a bitmap of `weight` bytes: a page, the bitmap it builds and
/// the copy it caches, and the fixed cost.
fn load_bound(weight: f64) -> f64 {
    PAGE_BYTES + 2.0 * weight + LOAD_FIXED_BYTES
}

/// The authors of a shape: one author (`one`, `one4m`, `sparse`, `spread`), the four followed
/// each by one user at the largest dense ids (`sparse4`), the 263 large ones (`large` and
/// `large16`), the 100,000 small ones, or the small ones with a large one after every 400th.
fn authors(shape: &str) -> Vec<i64> {
    let large: Vec<i64> = (1..=3).chain(10..270).collect();
    let small: Vec<i64> = (300_000..400_000).collect();
    match shape {
        "one" => vec![1],
        "one4m" => vec![5],
        "sparse" => vec![6],
        "sparse4" => vec![6, 7, 8, 9],
        "spread" => vec![270],
        "large" | "large16" => large,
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
    }
}

/// One shape, in this process, on the database `SN_MEM_DB` seeded by the parent: `large`,
/// `one` (author 1, 999,997 followers), `one4m` (author 5, 3,999,995 followers), `sparse`
/// (author 6, one follower at dense id 2,147,483,647) and `spread` (author 270, 1,000 followers
/// one per container) load one author at a time through a pool of 2, timing the first pass; the
/// others (`sparse4` four authors like `sparse`, `large16` the large authors) in chunks of
/// 20,000 split over 16 tasks through a pool of 16; then the last 20,000 authors again in
/// reverse. Prints the growth of the working set as multiples of the cache's 24 MiB cap at its
/// peak, sampled while the loads run, and 5 s after they ended (the steady state of this live
/// process), with the cache's own weight as a multiple of the cap.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by followers_cache_memory_through_loads, one fresh process per shape"]
async fn memory_shape() {
    let (Ok(db_name), Ok(shape)) = (std::env::var("SN_MEM_DB"), std::env::var("SN_MEM_SHAPE"))
    else {
        return;
    };
    let authors = authors(&shape);
    let sequential = matches!(
        shape.as_str(),
        "large" | "one" | "one4m" | "sparse" | "spread"
    );
    let pool = app_pool(&db_name, if sequential { 2 } else { 16 }, false).await;
    let graph = build(pool.clone(), &open_rules()).1;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r0 = working_set_mib();
    let sampler = PeakSampler::start();
    let started = std::time::Instant::now();
    let mut load_ms = 0.0;
    if sequential {
        for a in &authors {
            drop(graph.followers_dense(Id::from_i64(*a)).await.unwrap());
        }
        load_ms = started.elapsed().as_secs_f64() * 1000.0;
        for a in authors.iter().rev().take(20_000) {
            drop(graph.followers_dense(Id::from_i64(*a)).await.unwrap());
        }
    } else {
        for chunk in authors.chunks(20_000) {
            let mut set = tokio::task::JoinSet::new();
            for part in chunk.chunks(chunk.len().div_ceil(16)) {
                let (graph, part) = (graph.clone(), part.to_vec());
                set.spawn(async move {
                    for a in part {
                        drop(graph.followers_dense(Id::from_i64(a)).await.unwrap());
                    }
                });
            }
            while let Some(done) = set.join_next().await {
                done.unwrap();
            }
        }
        let tail: Vec<i64> = authors.iter().rev().take(20_000).copied().collect();
        let mut set = tokio::task::JoinSet::new();
        for part in tail.chunks(1250) {
            let (graph, part) = (graph.clone(), part.to_vec());
            set.spawn(async move {
                for a in part {
                    drop(graph.followers_dense(Id::from_i64(a)).await.unwrap());
                }
            });
        }
        while let Some(done) = set.join_next().await {
            done.unwrap();
        }
    }
    let peak = sampler.peak_mib();
    drop(sampler);
    // The steady state is this live process after its loads settled.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let r1 = working_set_mib();
    let peak = peak.max(r1);
    let weight = graph.cached_followers_weight();
    let held = weight as f64 / (CAP_MIB * 1_048_576.0);
    // Dropping the graph and closing the pool frees everything the loads left reachable; what
    // the process still holds after that is heap the allocator keeps, printed as evidence.
    drop(graph);
    pool.close().await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let r2 = working_set_mib();
    println!(
        "MEM {shape} end={:.3} peak={:.3} dropped={:.3} held={held:.3} peak_bytes={:.0} \
         weight={weight} load_ms={load_ms:.0}",
        (r1 - r0) / CAP_MIB,
        (peak - r0) / CAP_MIB,
        (r2 - r0) / CAP_MIB,
        (peak - r0) * 1_048_576.0,
    );
}

/// The memory probe: 4,000,000 users and 25 million follows, four followers at the
/// largest dense ids and 1,000 spread one per container, then each shape in a fresh process of
/// this binary. The bounds it asserts: the page statement reads at most one page of users at
/// any offset; one load needs at most `load_bound` of its bitmap's weight at 1,000,000 and
/// 4,000,000 followers, one far follower and 1,000 spread ones (checked through the process
/// growth of a fresh process, which also counts what the allocator keeps, so the check errs on
/// the strict side); 4,000,000 followers load in at most 5 times the time of 1,000,000; and in
/// every shape the cache holds at most its cap by weight. The process total of `large16` is
/// held under `PROCESS_TRIPWIRE`; every other process figure is printed, not asserted.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "seeds 25 million follows, minutes; the gates run it on its own"]
async fn followers_cache_memory_through_loads() {
    let db = sn_db::db_or_skip!();
    sqlx::raw_sql(
        "SET maintenance_work_mem = '512MB'; \
         INSERT INTO users (id, username, is_private, show_activity, adult_from, \
           feed_mode_default, reels_mode_default, terms_version) \
         SELECT g, 'mem' || g, false, true, current_date - 7000, 3, 3, 1 \
         FROM generate_series(1, 4000000) g; \
         ALTER TABLE follows DROP CONSTRAINT follows_pkey; DROP INDEX follows_followee; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, a FROM generate_series(1, 3) a, generate_series(4, 1000000) g; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, 5 FROM generate_series(6, 4000000) g; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, a FROM generate_series(10, 269) a, generate_series(300, 1000000) g \
         WHERE (g + a) % 15 = 0; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT g, 300000 + (g::bigint * 7919) % 100000 FROM generate_series(1, 1000000) g \
         WHERE 300000 + (g::bigint * 7919) % 100000 <> g ON CONFLICT DO NOTHING; \
         INSERT INTO users (id, username, is_private, show_activity, adult_from, \
           feed_mode_default, reels_mode_default, terms_version, dense_id) OVERRIDING SYSTEM VALUE \
         SELECT 5000000 + g, 'far' || g, false, true, current_date - 7000, 3, 3, 1, \
           2147483647 - g FROM generate_series(0, 3) g; \
         INSERT INTO users (id, username, is_private, show_activity, adult_from, \
           feed_mode_default, reels_mode_default, terms_version, dense_id) OVERRIDING SYSTEM VALUE \
         SELECT 5000100 + g, 'spread' || g, false, true, current_date - 7000, 3, 3, 1, \
           4194304 + g * 2143000 FROM generate_series(0, 999) g; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT 5000000 + g, 6 + g FROM generate_series(0, 3) g; \
         INSERT INTO follows (follower_id, followee_id) \
         SELECT 5000100 + g, 270 FROM generate_series(0, 999) g; \
         ALTER TABLE follows ADD PRIMARY KEY (follower_id, followee_id); \
         CREATE INDEX follows_followee ON follows (followee_id, follower_id); \
         RESET maintenance_work_mem",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    for table in ["follows", "users"] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("VACUUM ANALYZE {table}")))
            .execute(&db.owner)
            .await
            .unwrap();
    }
    let run = |shape: &str| -> String {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "memory_shape",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("SN_MEM_DB", &db.name)
            .env("SN_MEM_SHAPE", shape)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let line = text
            .lines()
            .find_map(|l| l.find("MEM ").map(|at| l[at..].to_owned()))
            .unwrap_or_else(|| {
                panic!(
                    "no MEM line for {shape}:\n{text}\n{}",
                    String::from_utf8_lossy(&out.stderr)
                )
            });
        println!("{line}");
        line
    };
    let number = |line: &str, name: &str| -> f64 {
        line.split_whitespace()
            .find_map(|w| w.strip_prefix(name))
            .unwrap()
            .parse()
            .unwrap()
    };
    println!(
        "bounds: page {PAGE_BYTES} bytes, fixed {LOAD_FIXED_BYTES} bytes, cache weight at most \
         1 cap; tripwire {PROCESS_TRIPWIRE} on large16"
    );
    let mut over = Vec::new();
    over.extend(page_plans(&db.name).await);
    let mut load_ms = Vec::new();
    let mut lines = Vec::new();
    for shape in ["one", "one4m", "sparse", "spread"] {
        let line = run(shape);
        lines.push(line.clone());
        let bound = load_bound(number(&line, "weight="));
        println!("  one load bound {bound:.0} bytes");
        if number(&line, "peak_bytes=") > bound {
            over.push(format!("one load over {bound:.0} bytes: {line}"));
        }
        load_ms.push(number(&line, "load_ms="));
    }
    println!(
        "load time: 1,000,000 followers {:.0} ms, 4,000,000 followers {:.0} ms",
        load_ms[0], load_ms[1]
    );
    if load_ms[1] > 5.0 * load_ms[0] {
        over.push(format!(
            "4,000,000 followers took over 5 times 1,000,000: {load_ms:?}"
        ));
    }
    for shape in ["sparse4", "large", "large16", "small", "mix"] {
        let line = run(shape);
        if shape == "large16" {
            for figure in ["peak=", "end="] {
                if number(&line, figure) > PROCESS_TRIPWIRE {
                    over.push(format!("process {figure} over {PROCESS_TRIPWIRE}: {line}"));
                }
            }
        }
        lines.push(line);
    }
    for line in &lines {
        if number(line, "weight=") > CAP_MIB * 1_048_576.0 {
            over.push(format!("cache over its cap by weight: {line}"));
        }
    }
    assert!(over.is_empty(), "memory over its bounds: {over:?}");
}

/// The page statement's plan for the first page of author 5 and for a page past follower id
/// 3,000,000, as a prepared statement under a custom and under a generic plan: the rows it reads
/// from `users` must not exceed one page. Returns what failed.
async fn page_plans(db_name: &str) -> Vec<String> {
    let pool = app_pool(db_name, 1, false).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "PREPARE follower_page(bigint, bigint, bigint) AS {}",
        sn_graph::FOLLOWER_LOAD_PAGE_SQL
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    let mut failed = Vec::new();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        for after in [0_i64, 3_000_000] {
            let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE follower_page(5, {after}, {})",
                sn_graph::FOLLOWER_PAGE_ROWS
            )))
            .fetch_one(&mut *conn)
            .await
            .unwrap();
            let (mut users, mut buffers) = (0.0, 0.0);
            plan_rows(&plan[0]["Plan"], &mut users, &mut buffers);
            let ms = plan[0]["Execution Time"].as_f64().unwrap();
            println!(
                "PLAN {mode} after {after}: users rows {users}, buffers {buffers}, {ms:.1} ms"
            );
            if users > sn_graph::FOLLOWER_PAGE_ROWS as f64 {
                failed.push(format!(
                    "{mode} after {after}: the page read {users} rows of users"
                ));
            }
        }
    }
    failed
}

/// Sums the rows read from `users` (actual rows times loops) and the shared buffers of every node
/// of a plan.
fn plan_rows(node: &serde_json::Value, users: &mut f64, buffers: &mut f64) {
    if node["Relation Name"] == "users" {
        *users += node["Actual Rows"].as_f64().unwrap() * node["Actual Loops"].as_f64().unwrap();
    }
    *buffers += node["Shared Hit Blocks"].as_f64().unwrap_or(0.0)
        + node["Shared Read Blocks"].as_f64().unwrap_or(0.0);
    if let Some(children) = node["Plans"].as_array() {
        for child in children {
            plan_rows(child, users, buffers);
        }
    }
}
