#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Migration 0007 of the passkeys: it applies in either merge order with the 0006 of another
//! track, and it runs while audited writers append without a deadlock.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use sqlx::PgPool;
use sqlx::migrate::Migrator;

/// A stand in for a later 0006, which touches neither `audit_log` nor `passkeys`.
const OTHER_0006: &str = "CREATE TABLE merge_order_probe (id BIGINT PRIMARY KEY);\n";

/// A migration set in a folder of its own: the repository's migrations up to 0005, then 0006
/// and 0007 when asked for.
async fn migrator(name: &str, with_0006: bool, with_0007: bool) -> &'static Migrator {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let dir: PathBuf =
        std::env::temp_dir().join(format!("sn-accounts-0007-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        let version: u32 = file[..4].parse().unwrap();
        if version <= 5 || (version == 7 && with_0007) {
            std::fs::copy(&path, dir.join(&file)).unwrap();
        }
    }
    if with_0006 {
        std::fs::write(dir.join("0006_other_track.sql"), OTHER_0006).unwrap();
    }
    let migrator = Migrator::new(dir.as_path()).await.unwrap();
    Box::leak(Box::new(migrator))
}

/// The versions applied, in the order they were, and whether the security events index names
/// the suspected clone.
async fn applied(owner: &PgPool) -> (Vec<i64>, bool) {
    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY installed_on, version")
            .fetch_all(owner)
            .await
            .unwrap();
    let def: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE indexname = 'audit_log_user_events'",
    )
    .fetch_one(owner)
    .await
    .unwrap();
    (versions, def.contains("auth.passkey_clone_suspected"))
}

#[tokio::test]
async fn migration_0007_applies_before_or_after_another_0006() {
    let all = migrator("all", true, true).await;
    let main = migrator("main", false, false).await;
    let only_0006 = migrator("only6", true, false).await;

    // Fresh, all of them.
    let Some(db) = sn_db::testing::test_db_with("mig_fresh", all).await else {
        return;
    };
    assert_eq!(
        applied(&db.owner).await,
        (vec![0, 1, 2, 3, 4, 5, 6, 7], true)
    );
    drop(db);

    // 0007 merged first, 0006 later.
    let db = sn_db::testing::test_db_with("mig_7_first", main)
        .await
        .unwrap();
    let only_0007 = migrator("only7", false, true).await;
    sn_db::migrate_with(&db.owner, only_0007).await.unwrap();
    sn_db::migrate_with(&db.owner, all).await.unwrap();
    assert_eq!(
        applied(&db.owner).await,
        (vec![0, 1, 2, 3, 4, 5, 7, 6], true)
    );
    drop(db);

    // 0006 merged first, 0007 later.
    let db = sn_db::testing::test_db_with("mig_6_first", main)
        .await
        .unwrap();
    sn_db::migrate_with(&db.owner, only_0006).await.unwrap();
    sn_db::migrate_with(&db.owner, all).await.unwrap();
    assert_eq!(
        applied(&db.owner).await,
        (vec![0, 1, 2, 3, 4, 5, 6, 7], true)
    );
}

/// Audited writers append through `sn_db::audit::append` while 0007 runs on a large
/// `audit_log`: the migration commits, no writer meets a deadlock, and the writers go on after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_0007_under_audited_writers_commits_without_a_deadlock() {
    let main = migrator("lock_main", false, false).await;
    let Some(db) = sn_db::testing::test_db_with("mig_lock", main).await else {
        return;
    };
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, \
         prev_hash, hash) \
         SELECT g, now() - make_interval(secs => 3000 - g / 1000.0), g % 5000, \
                CASE WHEN g % 100 = 0 THEN 'auth.password_changed' ELSE 'auth.login' END, \
                'user', g % 5000, '{}', decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, 1000000) g",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE audit_log")
        .execute(&db.owner)
        .await
        .unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let migrated = Arc::new(AtomicBool::new(false));
    let ids = Arc::new(sn_core::IdGen::new(1001).unwrap());
    // Commits of each writer, in total and after the migration committed.
    let commits: Vec<Arc<AtomicU32>> = (0..2).map(|_| Arc::new(AtomicU32::new(0))).collect();
    let after: Vec<Arc<AtomicU32>> = (0..2).map(|_| Arc::new(AtomicU32::new(0))).collect();
    let mut writers = Vec::new();
    for w in 0..2_usize {
        let pool = db.app.clone();
        let (stop, migrated, ids) = (stop.clone(), migrated.clone(), ids.clone());
        let (commits, after) = (commits[w].clone(), after[w].clone());
        writers.push(tokio::spawn(async move {
            let mut errors = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                let mut tx = pool.begin().await.unwrap();
                let entry = sn_db::audit::AuditEntry {
                    actor_id: None,
                    action: "auth.password_changed",
                    object_type: "user",
                    object_id: sn_core::Id::from_i64(7 + i64::try_from(w).unwrap()),
                    detail: serde_json::json!({}),
                };
                match sn_db::audit::append(&mut tx, &ids, entry).await {
                    Ok(_) => {
                        tx.commit().await.unwrap();
                        commits.fetch_add(1, Ordering::Relaxed);
                        if migrated.load(Ordering::Relaxed) {
                            after.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(e) => errors.push(e.to_string()),
                }
                tokio::time::sleep(WRITER_PAUSE).await;
            }
            errors
        }));
    }
    // The migration starts once both writers are appending, however long a loaded machine takes
    // to get them going, and it ends the test only once both have appended after it.
    wait_until(&commits, 3).await;

    let mut conn = db.owner.acquire().await.unwrap();
    sqlx::query("SET ROLE sn_owner")
        .execute(&mut *conn)
        .await
        .unwrap();
    let all = migrator("lock_all", false, true).await;
    let started = std::time::Instant::now();
    let result = all.run(&mut *conn).await;
    eprintln!("migration 0007 under writers took {:?}", started.elapsed());
    drop(conn);
    migrated.store(true, Ordering::Relaxed);
    wait_until(&after, 1).await;
    stop.store(true, Ordering::Relaxed);

    assert!(result.is_ok(), "{result:?}");
    for writer in writers {
        let errors = writer.await.unwrap();
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(applied(&db.owner).await, (vec![0, 1, 2, 3, 4, 5, 7], true));
}

/// How long a writer rests after each append. The migration gets its two locks only at an
/// instant when no writer's transaction is open, tried every 100 ms for 5 s. A writer that
/// appends again 5 ms after its commit is in a transaction for `latency / (latency + 5 ms)` of
/// the time, and that share grows as the machine gets busy, because the latency is the machine's
/// and the rest is not: measured here on a loaded machine (three to ten processes writing and
/// syncing 8 MiB blocks, eight copies of this test at once) it reached 0.89, and the
/// whole migration run rose from 0.2 s to 2.6 s of the 5 s the locks may take. A fixed rest of 100 ms,
/// the interval of the tries, leaves at least that much of every cycle free whatever the latency,
/// so whether the migration gets its locks no longer depends on how busy the machine is, while
/// the writers still append across the whole run, before, during and after the migration.
const WRITER_PAUSE: Duration = Duration::from_millis(100);

/// The longest the test waits for the writers, so a writer that never appends fails the test
/// instead of hanging it.
const WRITER_WAIT: Duration = Duration::from_secs(120);

/// Waits until every counter has reached `at_least`.
async fn wait_until(counters: &[Arc<AtomicU32>], at_least: u32) {
    let deadline = std::time::Instant::now() + WRITER_WAIT;
    while counters
        .iter()
        .any(|c| c.load(Ordering::Relaxed) < at_least)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "a writer did not reach {at_least} appends within {WRITER_WAIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Runs `read` in a transaction of its own and holds its read lock for `hold`.
fn hold_reader(pool: &PgPool, read: &'static str, hold: Duration) -> tokio::task::JoinHandle<()> {
    let pool = pool.clone();
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(read).execute(&mut *tx).await.unwrap();
        tokio::time::sleep(hold).await;
        tx.rollback().await.unwrap();
    })
}

/// Reads passkeys every 20 ms until stopped; returns the longest read.
fn passkeys_reader(pool: &PgPool, stop: Arc<AtomicBool>) -> tokio::task::JoinHandle<Duration> {
    let pool = pool.clone();
    tokio::spawn(async move {
        let mut worst = Duration::ZERO;
        while !stop.load(Ordering::Relaxed) {
            let started = std::time::Instant::now();
            sqlx::query("SELECT count(*) FROM passkeys WHERE user_id = 1")
                .execute(&pool)
                .await
                .unwrap();
            worst = worst.max(started.elapsed());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        worst
    })
}

/// Runs 0007 as `snd migrate` does, as `sn_owner`, under `statement_timeout_ms` when given;
/// returns the outcome and how long it took.
async fn run_0007(
    db: &sn_db::testing::TestDb,
    name: &str,
    statement_timeout_ms: Option<u32>,
) -> (Result<(), sqlx::migrate::MigrateError>, Duration) {
    let mut conn = db.owner.acquire().await.unwrap();
    sqlx::query("SET ROLE sn_owner")
        .execute(&mut *conn)
        .await
        .unwrap();
    if let Some(ms) = statement_timeout_ms {
        sqlx::query("SELECT set_config('statement_timeout', $1, false)")
            .bind(ms.to_string())
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let all = migrator(name, false, true).await;
    let started = std::time::Instant::now();
    let result = all.run(&mut *conn).await;
    (result, started.elapsed())
}

/// A reader holds passkeys for 4.5 s and another holds audit_log for 12 s. The migration never
/// holds passkeys while it waits for audit_log, so readers of passkeys are not held up; it stops
/// with its own error after about 5 s and applies nothing, with no statement limit, under the 5 s
/// limit of `snd migrate` and under a limit of 1 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_0007_waits_holding_nothing_and_says_why_it_stops() {
    for (n, limit) in [None, Some(5000), Some(1000)].into_iter().enumerate() {
        let main = migrator(&format!("wait_main_{n}"), false, false).await;
        let Some(db) = sn_db::testing::test_db_with(&format!("mig_wait_{n}"), main).await else {
            return;
        };
        let passkeys = hold_reader(
            &db.owner,
            "SELECT count(*) FROM passkeys",
            Duration::from_millis(4500),
        );
        let audit = hold_reader(
            &db.owner,
            "SELECT count(*) FROM audit_log",
            Duration::from_secs(12),
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        let stop = Arc::new(AtomicBool::new(false));
        let reader = passkeys_reader(&db.app, stop.clone());

        let (result, took) = run_0007(&db, &format!("wait_all_{n}"), limit).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        stop.store(true, Ordering::Relaxed);
        let worst = reader.await.unwrap();

        let said = format!("{result:?}");
        assert!(
            said.contains("could not lock passkeys and audit_log within 5 seconds"),
            "limit {limit:?}: {said}"
        );
        assert!(
            took >= Duration::from_millis(4900) && took < Duration::from_millis(7000),
            "limit {limit:?}: stopped after {took:?}"
        );
        assert!(
            worst < Duration::from_secs(1),
            "limit {limit:?}: a passkeys read waited {worst:?}"
        );
        assert_eq!(applied(&db.owner).await, (vec![0, 1, 2, 3, 4, 5], false));
        passkeys.await.unwrap();
        audit.await.unwrap();
    }
}

/// A reader holds audit_log for 2 s: the migration tries again until it has both tables, then
/// applies, under the 5 s limit of `snd migrate`, and readers of passkeys are not held up while
/// it waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_0007_tries_again_until_it_has_both_tables() {
    let main = migrator("retry_main", false, false).await;
    let Some(db) = sn_db::testing::test_db_with("mig_retry", main).await else {
        return;
    };
    let audit = hold_reader(
        &db.owner,
        "SELECT count(*) FROM audit_log",
        Duration::from_secs(2),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stop = Arc::new(AtomicBool::new(false));
    let reader = passkeys_reader(&db.app, stop.clone());

    let (result, took) = run_0007(&db, "retry_all", Some(5000)).await;
    stop.store(true, Ordering::Relaxed);
    let worst = reader.await.unwrap();

    assert!(result.is_ok(), "{result:?}");
    assert!(
        took >= Duration::from_millis(1500),
        "applied after {took:?}, before audit_log was free"
    );
    assert!(
        worst < Duration::from_secs(1),
        "a passkeys read waited {worst:?}"
    );
    assert_eq!(applied(&db.owner).await, (vec![0, 1, 2, 3, 4, 5, 7], true));
    audit.await.unwrap();
}

/// How long 0007 takes on a quiet audit_log of `MIG_ROWS` rows (default 1,000,000): run by hand
/// for the figure in DECISIONS Revision 26.
#[tokio::test]
#[ignore = "a measurement, run by hand"]
async fn migration_0007_time_on_a_large_audit_log() {
    let rows: i64 = std::env::var("MIG_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000);
    let main = migrator("time_main", false, false).await;
    let Some(db) = sn_db::testing::test_db_with("mig_time", main).await else {
        return;
    };
    let mut from = 1_i64;
    while from <= rows {
        let to = (from + 999_999).min(rows);
        sqlx::query(
            "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, \
             prev_hash, hash) \
             SELECT g, now() - make_interval(secs => 30000 - g / 1000.0), g % 5000, \
                    CASE WHEN g % 100 = 0 THEN 'auth.password_changed' ELSE 'auth.login' END, \
                    'user', g % 5000, '{}', decode('00', 'hex'), decode('00', 'hex') \
             FROM generate_series($1::bigint, $2::bigint) g",
        )
        .bind(from)
        .bind(to)
        .execute(&db.owner)
        .await
        .unwrap();
        from = to + 1;
    }
    sqlx::query("ANALYZE audit_log")
        .execute(&db.owner)
        .await
        .unwrap();
    let size: String =
        sqlx::query_scalar("SELECT pg_size_pretty(pg_total_relation_size('audit_log'))")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    let (result, took) = run_0007(&db, "time_all", Some(5000)).await;
    assert!(result.is_ok(), "{result:?}");
    println!(
        "MEASURE 0007 on {rows} audit_log rows ({size}), statement_timeout 5000: {:.1} s",
        took.as_secs_f64()
    );
}

/// The repository's migrations up to and including `last`, in a folder of their own.
async fn migrator_up_to(name: &str, last: u32) -> &'static Migrator {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let dir: PathBuf =
        std::env::temp_dir().join(format!("sn-accounts-upto-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        let version: u32 = file[..4].parse().unwrap();
        if version <= last {
            std::fs::copy(&path, dir.join(&file)).unwrap();
        }
    }
    Box::leak(Box::new(Migrator::new(dir.as_path()).await.unwrap()))
}

/// Migration 0019 runs on a database that holds adults, minors and a minor whose day has passed:
/// it keeps one date for everyone whose day has come, leaves a date still ahead alone, and its
/// text can be run again with no further effect.
#[tokio::test]
async fn migration_0019_replaces_the_dates_of_people_who_are_adults_now() {
    let before = migrator_up_to("before_0019", 16).await;
    let all = migrator_up_to("all_0019", 99).await;
    let Some(db) = sn_db::testing::test_db_with("mig_0019", before).await else {
        return;
    };
    let today = "(now() AT TIME ZONE 'UTC')::date";
    for (id, date) in [
        (1_i64, "DATE '2001-02-01'".to_owned()),
        (2, "DATE '2009-07-01'".to_owned()),
        (3, today.to_string()),
        (4, format!("{today} + 1")),
        (5, format!("{today} + 2000")),
        (6, "DATE '1970-01-01'".to_owned()),
        (7, format!("{today} - 1")),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
             feed_mode_default, reels_mode_default, terms_version) \
             VALUES ($1, 'mig_' || $1, false, true, {date}, 3, 3, 1)"
        )))
        .bind(id)
        .execute(&db.owner)
        .await
        .unwrap();
    }
    sn_db::migrate_with(&db.owner, all).await.unwrap();
    let dates = || async {
        sqlx::query_scalar::<_, time::Date>("SELECT adult_from FROM users ORDER BY id")
            .fetch_all(&db.owner)
            .await
            .unwrap()
    };
    let after = dates().await;
    let sentinel = time::Date::from_calendar_date(1970, time::Month::January, 1).unwrap();
    // 1, 2, 3, 6 and 7 are adults: 2001, 2009, today, the sentinel and yesterday.
    for index in [0, 1, 2, 5, 6] {
        assert_eq!(after[index], sentinel, "user {}", index + 1);
    }
    // 4 turns 18 tomorrow and 5 in years: the dates are kept.
    assert!(after[3] > sentinel && after[4] > after[3]);
    // The file run again changes nothing.
    let file = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/0019_adult_date.sql"),
    )
    .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(file))
        .execute(&db.owner)
        .await
        .unwrap();
    assert_eq!(dates().await, after);
}
