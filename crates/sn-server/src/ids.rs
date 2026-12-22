//! The id rules of DESIGN 4.2.1 across processes: one process mints with a node id at a time,
//! and a restart never mints below what an earlier run stored.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sqlx::Connection;

/// `snd` commands that mint ids with `cli_node_id` hold `pg_advisory_lock(CLI_LOCK_BASE +
/// cli_node_id)` while they do: keys 727,100 to 728,123.
pub const CLI_LOCK_BASE: i64 = 727_100;
/// `snd serve` holds `pg_try_advisory_lock(SERVE_LOCK_BASE + node_id)` for its whole life: keys
/// 728,200 to 729,223, apart from the CLI keys, since a node id below 1024 never reaches them.
pub const SERVE_LOCK_BASE: i64 = 728_200;

/// Every column that stores an id `IdGen` minted, as (table, column). Each is a primary key or
/// unique, so its max is one index step. A test fails when a migration adds a bigint column
/// that alone is a primary key or unique, refers to no other table, and is not listed here.
pub const MINTED_IDS: &[(&str, &str)] = &[
    ("audit_log", "id"),
    ("chat_welcomes", "id"),
    ("comments", "id"),
    ("conversations", "id"),
    ("devices", "id"),
    ("exports", "id"),
    ("instants", "id"),
    ("jobs", "id"),
    ("key_packages", "id"),
    ("media_assets", "id"),
    ("moderation_actions", "id"),
    ("notes", "id"),
    ("notifications", "id"),
    ("posts", "id"),
    ("posts", "feed_id"),
    ("reports", "id"),
    ("sessions", "id"),
    ("statements_of_reasons", "id"),
    ("uploads", "id"),
    ("users", "id"),
];

/// The longest single sleep of `wait_for_clock`, so its log line repeats while it waits.
const WAIT_STEP: Duration = Duration::from_secs(1);

/// The CLI lock of one `cli_node_id`, held on a connection of its own. PostgreSQL releases a
/// session advisory lock when its connection ends, so the lock goes with the process even when
/// it dies without `release`.
pub struct CliLock(sqlx::PgConnection);

/// Waits until no other process holds the lock of `cli_node_id`, then takes it. The connection
/// is opened from `url` without the pool's statement timeout, so the wait has no limit.
pub async fn cli_lock(url: &str, cli_node_id: u16) -> Result<CliLock, sqlx::Error> {
    let mut conn = sqlx::PgConnection::connect(url).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(CLI_LOCK_BASE + i64::from(cli_node_id))
        .execute(&mut conn)
        .await?;
    Ok(CliLock(conn))
}

impl CliLock {
    /// Ends the connection, which releases the lock.
    pub async fn release(self) {
        // The lock goes with the connection whether the goodbye reaches the server or not.
        let _ = self.0.close().await;
    }
}

/// The node lock of `snd serve`, held on a connection of its own for the life of the process.
pub struct NodeLock(sqlx::PgConnection);

impl NodeLock {
    /// Whether the connection, and so the lock, is still there. The lock goes only with its
    /// connection, which the database may drop (a terminated backend, a restart or a failover).
    pub async fn held(&mut self) -> bool {
        sqlx::query("SELECT 1").execute(&mut self.0).await.is_ok()
    }

    /// Ends the connection, which releases the lock.
    pub async fn release(self) {
        let _ = self.0.close().await;
    }
}

/// Takes the lock of `node_id` on a new connection with the options of `pool`; None when
/// another process holds it.
pub async fn serve_lock(
    pool: &sqlx::PgPool,
    node_id: u16,
) -> Result<Option<NodeLock>, sqlx::Error> {
    let options = (*pool.connect_options()).clone();
    let mut conn = sqlx::PgConnection::connect_with(&options).await?;
    let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(SERVE_LOCK_BASE + i64::from(node_id))
        .fetch_one(&mut conn)
        .await?;
    if taken {
        Ok(Some(NodeLock(conn)))
    } else {
        let _ = conn.close().await;
        Ok(None)
    }
}

/// The largest stored minted id and the `table.column` it is in.
pub async fn largest_stored_id(pool: &sqlx::PgPool) -> Result<Option<(i64, String)>, sqlx::Error> {
    let mut largest: Option<(i64, String)> = None;
    for (table, column) in MINTED_IDS {
        // Identifiers from the constant list above, never from input.
        let statement = format!("SELECT max({column}) FROM {table}");
        let max: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .fetch_one(pool)
            .await?;
        if let Some(max) = max
            && largest.as_ref().is_none_or(|(l, _)| max > *l)
        {
            largest = Some((max, format!("{table}.{column}")));
        }
    }
    Ok(largest)
}

/// Why `wait_for_clock` did not wait.
#[derive(Debug)]
pub enum WaitError {
    Db(sqlx::Error),
    /// The largest stored id is further ahead of this clock than the limit allows.
    TooFarAhead {
        column: String,
        at_unix_ms: i64,
        ahead_ms: i64,
    },
}

impl std::fmt::Display for WaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WaitError::Db(e) => write!(f, "reading the largest stored id: {e}"),
            WaitError::TooFarAhead {
                column,
                at_unix_ms,
                ahead_ms,
            } => {
                let at = time::OffsetDateTime::from_unix_timestamp_nanos(
                    i128::from(*at_unix_ms) * 1_000_000,
                )
                .ok()
                .and_then(|t| {
                    t.format(&time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .unwrap_or_else(|| format!("{at_unix_ms} ms after 1970"));
                write!(
                    f,
                    "the largest stored id, in {column}, is from {at}, {} s ahead of this clock; \
                     fix the clock, or start with --wait-for-clock to wait for it",
                    ahead_ms / 1000
                )
            }
        }
    }
}

/// Waits until this machine's clock is past the time of `largest_stored_id`, so the first id
/// this process mints sorts after every id stored. Returns how long it waited. With a `limit`,
/// a stored id further ahead than that is refused at once; without one the wait has no end
/// and is logged every second.
pub async fn wait_for_clock(
    pool: &sqlx::PgPool,
    limit: Option<Duration>,
) -> Result<Duration, WaitError> {
    let started = Instant::now();
    let Some((largest, column)) = largest_stored_id(pool).await.map_err(WaitError::Db)? else {
        return Ok(Duration::ZERO);
    };
    let target_ms = sn_core::Id::from_i64(largest).unix_ms();
    let ahead_ms = target_ms - unix_ms_now();
    if let Some(limit) = limit
        && ahead_ms > i64::try_from(limit.as_millis()).unwrap_or(i64::MAX)
    {
        return Err(WaitError::TooFarAhead {
            column,
            at_unix_ms: target_ms,
            ahead_ms,
        });
    }
    loop {
        let behind_ms = target_ms - unix_ms_now();
        if behind_ms < 0 {
            return Ok(started.elapsed());
        }
        tracing::warn!(
            behind_ms,
            largest_id = largest,
            column = column.as_str(),
            "the clock is behind the largest stored id; waiting before minting ids"
        );
        let step = Duration::from_millis(u64::try_from(behind_ms + 1).unwrap_or(0));
        tokio::time::sleep(step.min(WAIT_STEP)).await;
    }
}

fn unix_ms_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
