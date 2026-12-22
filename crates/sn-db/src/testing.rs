//! A migrated database of its own for each integration test (DESIGN 6.5).
//!
//! Every test process on the cluster serialises on one advisory lock while it makes sure the
//! roles and its template exist, copies the template, and drops stale templates and leftover
//! test databases. A template is named after the fingerprint of its migration set, so worktrees
//! with different migrations share the cluster without touching each other's templates.

use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};

use crate::roles::{check_name, database_exists, ddl, ensure_database, ensure_roles};

/// The advisory lock every test process takes before touching roles, templates or databases.
const LOCK_KEY: i64 = 727_001;
const OWNER_LOGIN: &str = "snd_owner_test";
const APP_LOGIN: &str = "snd_app_test";
const TEST_PASSWORD: &str = "snd_test";
const META_DB: &str = "sn_test_meta";
const TEST_DB_PREFIX: &str = "sn_test_";
/// A test database older than this is a leftover of a process that died before dropping it.
const TEST_DB_MAX_AGE_S: u64 = 3600;
const POOL_SIZE: u32 = 4;

/// A database of the test's own. Dropping it drops the database too.
pub struct TestDb {
    pub app: sqlx::PgPool,
    pub owner: sqlx::PgPool,
    pub name: String,
}

/// test_db_with(test_path, &MIGRATOR). See section 6.5 for the exact steps. None (and a
/// "SKIPPED <test_path>: SN_TEST_DATABASE_URL not set" line on stderr) when the variable is absent,
/// unless SN_REQUIRE_DB=1, then panics.
pub async fn test_db(test_path: &str) -> Option<TestDb> {
    test_db_with(test_path, &crate::MIGRATOR).await
}

/// The same with any migrator; tests of the template logic pass a migrator with one extra migration.
#[allow(
    clippy::panic,
    reason = "a test that asked for a database fails when it cannot have one"
)]
pub async fn test_db_with(test_path: &str, migrator: &'static Migrator) -> Option<TestDb> {
    let Some(url) = superuser_url() else {
        if std::env::var("SN_REQUIRE_DB").as_deref() == Ok("1") {
            panic!("{test_path}: SN_REQUIRE_DB=1 but SN_TEST_DATABASE_URL is not set");
        }
        eprintln!("SKIPPED {test_path}: SN_TEST_DATABASE_URL not set");
        return None;
    };
    match prepare(&url, migrator).await {
        Ok(db) => Some(db),
        // The error is sqlx's, which never carries the password of the URL.
        Err(e) => panic!("{test_path}: preparing the test database failed: {e}"),
    }
}

fn superuser_url() -> Option<String> {
    std::env::var("SN_TEST_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
}

async fn prepare(url: &str, migrator: &'static Migrator) -> Result<TestDb, sqlx::Error> {
    let superuser = PgConnectOptions::from_str(url)?;

    // Step 1: the lock comes before anything else, on a connection held until step 7.
    let mut lock = PgConnection::connect_with(&superuser).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut lock)
        .await?;
    let su = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(superuser.clone())
        .await;
    let created = match su {
        Ok(su) => {
            let created = locked_steps(&su, &superuser, migrator).await;
            su.close().await;
            created
        }
        Err(e) => Err(e),
    };
    // Step 7. Closing the connection would release the lock too; unlocking says so plainly.
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut lock)
        .await;
    let _ = lock.close().await;
    let name = created?;
    if let Err(e) = unlocked {
        drop_database(&superuser, &name).await;
        return Err(e);
    }
    match open_pools(&superuser, &name).await {
        Ok((app, owner)) => Ok(TestDb { app, owner, name }),
        Err(e) => {
            drop_database(&superuser, &name).await;
            Err(e)
        }
    }
}

/// Steps 8 and 9 on the new database.
async fn open_pools(
    superuser: &PgConnectOptions,
    name: &str,
) -> Result<(PgPool, PgPool), sqlx::Error> {
    let owner = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE sn_owner").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(login(superuser, OWNER_LOGIN, name))
        .await?;

    // Step 8: the template may be days old, so the event partitions are refreshed.
    let has_partitions: bool =
        sqlx::query_scalar("SELECT to_regprocedure('ensure_event_partitions()') IS NOT NULL")
            .fetch_one(&owner)
            .await?;
    if has_partitions {
        sqlx::query("SELECT ensure_event_partitions()")
            .execute(&owner)
            .await?;
    }

    // Step 9.
    let app = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .connect_with(login(superuser, APP_LOGIN, name))
        .await?;
    Ok((app, owner))
}

/// Steps 2 to 6, under the lock. Returns the name of the new test database.
async fn locked_steps(
    su: &PgPool,
    superuser: &PgConnectOptions,
    migrator: &'static Migrator,
) -> Result<String, sqlx::Error> {
    // Step 2: creates the test roles only when missing; existing roles are never altered.
    ensure_roles(su, OWNER_LOGIN, TEST_PASSWORD, APP_LOGIN, TEST_PASSWORD).await?;

    // Step 3.
    if !database_exists(su, META_DB).await? {
        ddl(su, "CREATE DATABASE %I", &[META_DB]).await?;
    }
    let meta = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(superuser.clone().database(META_DB))
        .await?;
    let result = template_and_copy(su, &meta, superuser, migrator).await;
    meta.close().await;
    result
}

async fn template_and_copy(
    su: &PgPool,
    meta: &PgPool,
    superuser: &PgConnectOptions,
    migrator: &'static Migrator,
) -> Result<String, sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS templates \
         (name TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, last_used TIMESTAMPTZ NOT NULL)",
    )
    .execute(meta)
    .await?;

    // Step 4. A template is marked IS_TEMPLATE only after its migrations succeeded, so a
    // database of that name without the mark is the remains of a failed build.
    let fingerprint = crate::migrations_fingerprint(migrator);
    let template = format!("sn_tmpl_{}", fingerprint.get(..12).unwrap_or(&fingerprint));
    let is_template: Option<bool> =
        sqlx::query_scalar("SELECT datistemplate FROM pg_database WHERE datname = $1")
            .bind(&template)
            .fetch_optional(su)
            .await?;
    if is_template != Some(true) {
        if is_template.is_some() {
            check_name(&template)?;
            ddl(su, "DROP DATABASE %I WITH (FORCE)", &[&template]).await?;
        }
        build_template(su, superuser, migrator, &template).await?;
    }
    sqlx::query(
        "INSERT INTO templates (name, fingerprint, last_used) VALUES ($1, $2, now()) \
         ON CONFLICT (name) DO UPDATE SET fingerprint = EXCLUDED.fingerprint, last_used = now()",
    )
    .bind(&template)
    .bind(&fingerprint)
    .execute(meta)
    .await?;

    // Step 5.
    let now = unix_seconds();
    let name = format!("{TEST_DB_PREFIX}{now}_{}", random_hex()?);
    check_name(&name)?;
    ddl(
        su,
        "CREATE DATABASE %I TEMPLATE %I OWNER sn_owner",
        &[&name, &template],
    )
    .await?;

    // Step 6. The new database goes again when it fails, so no failed setup leaves one behind.
    if let Err(e) = drop_stale(su, meta, &template, now).await {
        let _ = ddl(su, "DROP DATABASE IF EXISTS %I WITH (FORCE)", &[&name]).await;
        return Err(e);
    }
    Ok(name)
}

async fn build_template(
    su: &PgPool,
    superuser: &PgConnectOptions,
    migrator: &'static Migrator,
    template: &str,
) -> Result<(), sqlx::Error> {
    ensure_database(su, template).await?;
    let owner = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(login(superuser, OWNER_LOGIN, template))
        .await?;
    let migrated = crate::migrate_with(&owner, migrator).await;
    // No connection may stay open on a template that databases are copied from.
    owner.close().await;
    migrated.map_err(|e| sqlx::Error::Migrate(Box::new(e)))?;
    ddl(
        su,
        "ALTER DATABASE %I WITH IS_TEMPLATE true ALLOW_CONNECTIONS false",
        &[template],
    )
    .await
}

/// Drops every other template unused for a day, and every test database over an hour old. Only
/// names of the exact shapes this module creates are dropped: `sn_tmpl_` and 12 hex digits for a
/// template, `sn_test_`, 10 digits, `_` and 8 hex digits for a test database.
async fn drop_stale(
    su: &PgPool,
    meta: &PgPool,
    current: &str,
    now: u64,
) -> Result<(), sqlx::Error> {
    let stale: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM templates WHERE name <> $1 AND last_used < now() - interval '1 day'",
    )
    .bind(current)
    .fetch_all(meta)
    .await?;
    for template in stale {
        if !is_template_name(&template) {
            continue;
        }
        if database_exists(su, &template).await? {
            ddl(su, "ALTER DATABASE %I WITH IS_TEMPLATE false", &[&template]).await?;
            ddl(su, "DROP DATABASE %I", &[&template]).await?;
        }
        sqlx::query("DELETE FROM templates WHERE name = $1")
            .bind(&template)
            .execute(meta)
            .await?;
    }

    let test_dbs: Vec<String> =
        sqlx::query_scalar("SELECT datname::text FROM pg_database WHERE starts_with(datname, $1)")
            .bind(TEST_DB_PREFIX)
            .fetch_all(su)
            .await?;
    for name in test_dbs {
        if let Some(created) = test_db_created(&name)
            && now.saturating_sub(created) > TEST_DB_MAX_AGE_S
        {
            ddl(su, "DROP DATABASE IF EXISTS %I WITH (FORCE)", &[&name]).await?;
        }
    }
    Ok(())
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `sn_tmpl_` followed by 12 lower case hex digits.
fn is_template_name(name: &str) -> bool {
    name.strip_prefix("sn_tmpl_").is_some_and(|h| is_hex(h, 12))
}

/// The creation second of a name `sn_test_<10 digits>_<8 hex digits>`, or None for any other
/// name, such as `sn_test_meta`.
fn test_db_created(name: &str) -> Option<u64> {
    let (secs, suffix) = name.strip_prefix(TEST_DB_PREFIX)?.split_once('_')?;
    let well_formed =
        secs.len() == 10 && secs.bytes().all(|b| b.is_ascii_digit()) && is_hex(suffix, 8);
    if well_formed { secs.parse().ok() } else { None }
}

/// Drops a test database WITH (FORCE), on a connection of its own that waits at most 2 s. A
/// failure is reported and left to step 6 of a later run.
async fn drop_database(superuser: &PgConnectOptions, name: &str) {
    let dropped = async {
        check_name(name)?;
        let su = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(2))
            .connect_with(superuser.clone())
            .await?;
        let dropped = ddl(&su, "DROP DATABASE IF EXISTS %I WITH (FORCE)", &[name]).await;
        su.close().await;
        dropped
    }
    .await;
    if let Err(e) = dropped {
        eprintln!("dropping test database {name}: {e}");
    }
}

/// Connection options for `user` on `database`, with the password every test login role has.
fn login(superuser: &PgConnectOptions, user: &str, database: &str) -> PgConnectOptions {
    superuser
        .clone()
        .username(user)
        .password(TEST_PASSWORD)
        .database(database)
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn random_hex() -> Result<String, sqlx::Error> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes)
        .map_err(|e| sqlx::Error::InvalidArgument(format!("no random bytes: {e}")))?;
    Ok(crate::hex(&bytes))
}

impl Drop for TestDb {
    /// Drops the test's database, so a test run leaves only templates and roles behind. The
    /// drop runs on a thread of its own with its own runtime, because `Drop` cannot await and
    /// may run inside the test's runtime. A failure is reported and left to step 6 of a later
    /// run, which drops test databases over an hour old.
    fn drop(&mut self) {
        let Some(options) = superuser_url().and_then(|url| PgConnectOptions::from_str(&url).ok())
        else {
            return;
        };
        let name = self.name.clone();
        let joined =
            std::thread::spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(drop_database(&options, &name)),
                    Err(e) => eprintln!("dropping test database {name}: {e}"),
                }
            })
            .join();
        if joined.is_err() {
            eprintln!("dropping test database {}: the thread panicked", self.name);
        }
    }
}
