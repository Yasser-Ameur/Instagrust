#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use sn_accounts::{CurrentUser, UserState};
use sn_core::{Config, Id, IdGen, Role};
use sn_db::testing::TestDb;
use sn_events::EventLog;

/// How many database tests of one test binary run at once, so a suite run stays well under the
/// connections the shared server allows one run.
const DB_TEST_SLOTS: usize = 2;
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(DB_TEST_SLOTS);

/// A place among the database tests running at once, held for the life of the test.
pub async fn db_slot() -> tokio::sync::SemaphorePermit<'static> {
    DB_TESTS.acquire().await.unwrap()
}

/// A test database, or a return from the test when none is configured.
macro_rules! db {
    () => {{
        let slot = support::db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, db)
    }};
}

pub fn ids() -> Arc<IdGen> {
    static NODE: AtomicU64 = AtomicU64::new(900);
    let node = u16::try_from(NODE.fetch_add(1, Ordering::Relaxed) % 1000).unwrap();
    Arc::new(IdGen::new(node).unwrap())
}

/// A user and a session of theirs, as the session layer would hand them to a handler. Nothing
/// is stored: the event log never reads the users table.
pub fn viewer(ids: &IdGen, is_minor: bool) -> CurrentUser {
    CurrentUser {
        user_id: ids.next_id().unwrap(),
        dense_id: 1,
        session_id: ids.next_id().unwrap(),
        session_created_at: time::OffsetDateTime::now_utc(),
        role: Role::User,
        is_minor,
        state: UserState::Active,
    }
}

pub fn feed_cfg() -> sn_core::FeedConfig {
    Config::for_tests().feed
}

/// Runs SQL as the owner role.
pub async fn exec(db: &TestDb, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&db.owner)
        .await
        .unwrap();
}

pub async fn count(db: &TestDb, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&db.owner)
        .await
        .unwrap()
}

/// The partitions of `parent`, by name, oldest first.
pub async fn partitions(db: &TestDb, parent: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
         JOIN pg_class pc ON pc.oid = i.inhparent WHERE pc.relname = $1 ORDER BY 1",
    )
    .bind(parent)
    .fetch_all(&db.owner)
    .await
    .unwrap()
}

/// The partition name of `parent` for the UTC day `offset` days from today's UTC date.
pub async fn partition_name(db: &TestDb, parent: &str, offset: i32) -> String {
    format!("{parent}_{}", utc_day(db, offset, "YYYYMMDD").await)
}

/// The UTC date `offset` days from today, in the `to_char` format `fmt`.
pub async fn utc_day(db: &TestDb, offset: i32, fmt: &str) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + $1, $2)")
        .bind(offset)
        .bind(fmt)
        .fetch_one(&db.owner)
        .await
        .unwrap()
}

/// Drops every partition of the three per-row tables dated before today's UTC date. The test
/// template is cached across days, and the partition function keeps the days it made earlier
/// while they are inside the retention, so a database cloned from a template built on an
/// earlier UTC day starts with those days too. A test that counts partitions or makes a past
/// one calls this first, so it holds whatever day the template was built on.
pub async fn drop_days_before_today(db: &TestDb) {
    let today = utc_day(db, 0, "YYYYMMDD").await;
    for parent in TABLES {
        for p in partitions(db, parent).await {
            if p.rsplit('_').next().is_some_and(|day| day < today.as_str()) {
                exec(db, &format!("DROP TABLE {p}")).await;
            }
        }
    }
}

/// Makes the partition of `parent` for the UTC day `offset` days from today, as the owner, the
/// way an earlier run of the partition function made it.
pub async fn make_partition(db: &TestDb, parent: &str, offset: i32) {
    let name = partition_name(db, parent, offset).await;
    let from = utc_day(db, offset, "YYYY-MM-DD").await;
    let to = utc_day(db, offset + 1, "YYYY-MM-DD").await;
    exec(
        db,
        &format!(
            "CREATE TABLE {name} PARTITION OF {parent} \
             FOR VALUES FROM ('{from} 00:00:00+00') TO ('{to} 00:00:00+00')"
        ),
    )
    .await;
}

/// The SQLSTATE of a database error.
pub fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.into_owned())
}

/// One row of `feed_totals`: hour, surface, mode as served, impressions, views.
pub type Total = (time::OffsetDateTime, i16, String, i64, i64);

/// Every row of `feed_totals`, in key order.
pub async fn totals(db: &TestDb) -> Vec<Total> {
    sqlx::query_as(
        "SELECT hour, surface, feed_mode, impressions, views FROM feed_totals \
         ORDER BY hour, surface, feed_mode",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap()
}

pub const TABLES: [&str; 3] = ["feed_impressions", "view_events", "engagement_events"];

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn id(v: i64) -> Id {
    Id::from_i64(v)
}

/// Writes everything buffered, with the log's clock first moved past the current hour, so the
/// non-profiled totals of that hour are written too. The log stays open, and the clock is the
/// real one again afterwards.
pub async fn flush(log: &EventLog) {
    log.set_now(Some(
        time::OffsetDateTime::now_utc() + time::Duration::seconds(3601),
    ));
    log.flush_now().await;
    log.set_now(None);
}

/// A time in the current second with a microsecond part that is never zero, so a stored time
/// equal to it was kept exactly, not rounded to the second.
pub fn exact_now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
        .replace_microsecond(123_457)
        .unwrap()
}

/// Runs the flusher once and stops it, at whatever time the log's clock says. A stop writes
/// what is due and drops the non-profiled rows of the hour still running.
pub async fn stop_flusher(log: &EventLog) {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let flusher = log.spawn_flusher(Duration::from_secs(3600), rx);
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(30), flusher)
        .await
        .expect("the flusher stops on shutdown")
        .unwrap();
}

/// The start of the current UTC hour.
pub fn this_hour() -> time::OffsetDateTime {
    let now = time::OffsetDateTime::now_utc();
    now.replace_time(time::Time::MIDNIGHT) + time::Duration::hours(i64::from(now.hour()))
}

pub fn minutes(m: i64) -> time::Duration {
    time::Duration::minutes(m)
}
