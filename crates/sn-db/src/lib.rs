//! The database layer: the pool, migrations, roles, the audit log and the test database
//! procedure (DESIGN 4.2.2, 4.3.0, 4.3.1, 6.5).

use std::str::FromStr;
use std::time::Duration;

use sha2::{Digest, Sha256};
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub mod audit;
pub mod purge;
pub mod roles;
pub mod testing;

pub use sqlx::PgPool;

/// Opens a pool with the configured size, acquire timeout, statement timeout and idle in
/// transaction timeout. The timeouts are startup options, so they hold on every connection the
/// pool opens.
pub async fn connect(url: &str, cfg: &sn_core::DatabaseConfig) -> Result<PgPool, sqlx::Error> {
    let options = PgConnectOptions::from_str(url)?.options([
        (
            "statement_timeout",
            format!("{}ms", cfg.statement_timeout_ms),
        ),
        (
            "idle_in_transaction_session_timeout",
            format!("{}ms", cfg.idle_in_transaction_timeout_ms),
        ),
    ]);
    PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .acquire_timeout(Duration::from_millis(cfg.acquire_timeout_ms))
        .connect_with(options)
        .await
}

/// Every migration of the repository, embedded at build time.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

/// Runs MIGRATOR on a connection whose role is a member of sn_owner, after `SET ROLE sn_owner`, so every object is owned by
/// the NOLOGIN role sn_owner whatever login role ran it (section 4.3.0). snd serve never calls it.
pub async fn migrate(owner_pool: &PgPool) -> Result<(), MigrateError> {
    migrate_with(owner_pool, &MIGRATOR).await
}

/// The same with any migrator. `_sqlx_migrations` is created as sn_owner before the first
/// migration runs, so the default privileges of migration 0000 never reach it.
pub async fn migrate_with(owner_pool: &PgPool, migrator: &Migrator) -> Result<(), MigrateError> {
    let mut conn = owner_pool.acquire().await?;
    sqlx::query("SET ROLE sn_owner").execute(&mut *conn).await?;
    migrator.run(&mut *conn).await
}

/// SHA-256 over every migration's version and checksum, hex; names the test template.
/// Each migration contributes its version as 8 big-endian bytes followed by its checksum.
pub fn migrations_fingerprint(migrator: &Migrator) -> String {
    let mut hasher = Sha256::new();
    for migration in migrator.iter() {
        hasher.update(migration.version.to_be_bytes());
        hasher.update(&migration.checksum);
    }
    hex(&hasher.finalize())
}

/// The message of every 503 this function answers for the database; it never carries the
/// statement or its error.
const BUSY: &str = "the database is busy, try again shortly";

/// Unique violation -> Conflict; a pool acquire timeout or a SQLSTATE of `unavailable_code`
/// -> Unavailable (503) with `BUSY`, logged at warn; an id the generator refused for a while
/// (`IdError::is_unavailable`, carried as `sqlx::Error::Encode` by the code that mints inside a
/// transaction) -> what `ApiError::from(IdError)` answers and logs, which names the generator,
/// not the database; else Internal. An I/O error stays Internal: on a commit it leaves the
/// outcome unknown, and "try again" would be wrong. The internal case logs the error with its
/// context and answers a bare message, so no database detail reaches the client.
pub fn map_err(context: &str, e: sqlx::Error) -> sn_core::ApiError {
    match &e {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            sn_core::ApiError::new(sn_core::ErrorCode::Conflict, "conflict")
        }
        sqlx::Error::PoolTimedOut => busy(context, &e),
        sqlx::Error::Database(db) if db.code().as_deref().is_some_and(unavailable_code) => {
            busy(context, &e)
        }
        sqlx::Error::Encode(inner) => match inner.downcast_ref::<sn_core::IdError>() {
            Some(id) if id.is_unavailable() => sn_core::ApiError::from(id.clone()),
            _ => sn_core::ApiError::internal(context, &e),
        },
        _ => sn_core::ApiError::internal(context, &e),
    }
}

/// SQLSTATEs that say the database cannot serve now and nothing was applied, so the client
/// should try again: a statement timeout or cancel (57014), and a connection the server refused
/// (08001, 08004), had too many of (53300), could not take while starting or stopping (57P03),
/// or for a database that does not accept connections (55000, `ALLOW_CONNECTIONS false`).
fn unavailable_code(code: &str) -> bool {
    matches!(
        code,
        "57014" | "08001" | "08004" | "53300" | "57P03" | "55000"
    )
}

fn busy(context: &str, e: &sqlx::Error) -> sn_core::ApiError {
    tracing::warn!(context, error = %e, "database unavailable");
    sn_core::ApiError::new(sn_core::ErrorCode::Unavailable, BUSY)
}

/// Lower case hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Starts an integration test with a database of its own, or returns from the test when
/// `SN_TEST_DATABASE_URL` is not set (see `testing::test_db`).
#[macro_export]
macro_rules! db_or_skip {
    () => {
        match $crate::testing::test_db(module_path!()).await {
            Some(d) => d,
            None => return,
        }
    };
}
