//! The append-only audit log and its hash chain (DESIGN 4.3.1).
//!
//! Each row's hash covers the previous row's hash and every field of the row, so a changed row,
//! a deleted row that has a successor, or a reordered pair breaks the chain at a row
//! `verify_chain` can name. The hash has no key: whoever may insert can extend the chain with a
//! correct hash, and deleting the newest rows leaves a shorter chain that still verifies. Only
//! an anchor kept outside the database (the last verified id and hash) can catch those. The
//! application role may insert and read but not update, delete or truncate.

use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use sqlx::Connection;
use sqlx::types::time::OffsetDateTime;

/// The transaction level advisory lock that serialises appends, so each row chains to the last.
const APPEND_LOCK_KEY: i64 = 7001;
/// Rows `verify_chain` reads per query.
const VERIFY_PAGE: i64 = 1000;
/// A row whose id is further ahead of the clock than this is logged by `verify_chain`.
const AHEAD_WARN_MS: i64 = 5000;

pub struct AuditEntry {
    pub actor_id: Option<sn_core::Id>,
    pub action: &'static str, // values in section 4.3.1
    pub object_type: &'static str,
    pub object_id: sn_core::Id,
    pub detail: serde_json::Value,
}

/// Takes pg_advisory_xact_lock(7001), reads the last row's id and hash, mints an id and writes
/// the larger of that id and the last row's id plus one, sets `at` to the current UTC time
/// truncated to microseconds, serialises detail once with serde_json::to_string, computes the
/// hash in Rust over the id written (section 4.3.1 gives the exact bytes) and inserts the row
/// with that detail text.
///
/// Refused unless the transaction isolation is READ COMMITTED: a snapshot taken before the lock
/// would read a stale last row and fork the chain.
///
/// Every append holds the lock, so the last row's id plus one is unique in the table and keeps
/// ids increasing in chain order even when another node minted a larger id in the same
/// millisecond or its clock runs ahead; append never waits for the clock. The id's time part
/// can therefore differ a little from `at`, which stays the row's time.
///
/// On its own connection, append runs in a transaction of its own, which it commits or rolls
/// back before returning, so the lock never outlives the call. Inside a caller's transaction it
/// runs in a savepoint: the lock is transaction scoped, so the caller's COMMIT or ROLLBACK
/// releases it, also after a failed append.
pub async fn append(
    conn: &mut sqlx::PgConnection,
    ids: &sn_core::IdGen,
    entry: AuditEntry,
) -> Result<sn_core::Id, sqlx::Error> {
    let detail =
        serde_json::to_string(&entry.detail).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let isolation: String = sqlx::query_scalar("SELECT current_setting('transaction_isolation')")
        .fetch_one(&mut *conn)
        .await?;
    if isolation != "read committed" {
        return Err(sqlx::Error::InvalidArgument(format!(
            "audit append needs read committed isolation, not {isolation}"
        )));
    }

    let mut tx = conn.begin().await?;
    match locked(&mut tx, ids, &entry, &detail).await {
        Ok(id) => {
            tx.commit().await?;
            Ok(id)
        }
        Err(e) => {
            // The first error is the one worth reporting; a failed rollback closes nothing more.
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn locked(
    tx: &mut sqlx::PgConnection,
    ids: &sn_core::IdGen,
    entry: &AuditEntry,
    detail: &str,
) -> Result<sn_core::Id, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(APPEND_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let last: Option<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT id, hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    let (last_id, prev_hash) = match last {
        Some((id, hash)) => (Some(id), hash),
        None => (None, vec![0u8; 32]),
    };

    let minted = ids
        .next_id()
        .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let id = sn_core::Id::from_i64(chain_id(minted.as_i64(), last_id)?);

    let at = now_micros()?;
    let row = Row {
        id: id.as_i64(),
        at_micros: micros(at)?,
        actor_id: entry.actor_id.map(sn_core::Id::as_i64),
        action: entry.action,
        object_type: entry.object_type,
        object_id: entry.object_id.as_i64(),
        detail,
    };
    let hash = row.hash(&prev_hash)?;
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(row.id)
    .bind(at)
    .bind(row.actor_id)
    .bind(row.action)
    .bind(row.object_type)
    .bind(row.object_id)
    .bind(row.detail)
    .bind(&prev_hash)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    Ok(id)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChainStatus {
    Intact { rows: u64 },
    Broken { first_bad_id: sn_core::Id },
}

/// Recomputes every hash in id order. The oldest remaining row's `prev_hash` is trusted,
/// because pruning removes the rows before it (DESIGN 4.3.1); every later row must point at the
/// hash of the row before it, so a deleted row is reported at the row after it. A row whose id
/// is more than 5 s ahead of this machine's clock is logged as a warning: every later append
/// continues from that id until the clock passes it.
pub async fn verify_chain(pool: &sqlx::PgPool) -> Result<ChainStatus, sqlx::Error> {
    type Stored = (
        i64,
        OffsetDateTime,
        Option<i64>,
        String,
        String,
        i64,
        String,
        Vec<u8>,
        Vec<u8>,
    );
    let mut rows: u64 = 0;
    let mut after: Option<i64> = None;
    let mut expected_prev: Option<Vec<u8>> = None;
    loop {
        let page: Vec<Stored> = sqlx::query_as(
            "SELECT id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash \
             FROM audit_log WHERE $1::bigint IS NULL OR id > $1 ORDER BY id LIMIT $2",
        )
        .bind(after)
        .bind(VERIFY_PAGE)
        .fetch_all(pool)
        .await?;
        if page.is_empty() {
            return Ok(ChainStatus::Intact { rows });
        }
        let now_ms = unix_ms_now();
        for (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) in page {
            let ahead_ms = sn_core::Id::from_i64(id).unix_ms() - now_ms;
            if ahead_ms > AHEAD_WARN_MS {
                tracing::warn!(
                    id,
                    ahead_ms,
                    "audit row id is ahead of the clock; later ids continue from it until the clock passes it"
                );
            }
            let linked = match &expected_prev {
                Some(expected) => *expected == prev_hash,
                None => prev_hash.len() == 32,
            };
            let row = Row {
                id,
                at_micros: micros(at)?,
                actor_id,
                action: &action,
                object_type: &object_type,
                object_id,
                detail: &detail,
            };
            if !linked || row.hash(&prev_hash)? != hash {
                return Ok(ChainStatus::Broken {
                    first_bad_id: sn_core::Id::from_i64(id),
                });
            }
            rows += 1;
            after = Some(id);
            expected_prev = Some(hash);
        }
    }
}

/// The id written after `last`: the minted id when it is larger, else `last` plus one. The chain
/// is read in id order, so each id must be larger than the one before it.
fn chain_id(minted: i64, last: Option<i64>) -> Result<i64, sqlx::Error> {
    let Some(last) = last else {
        return Ok(minted);
    };
    if minted > last {
        return Ok(minted);
    }
    last.checked_add(1).ok_or_else(|| {
        sqlx::Error::InvalidArgument(format!("no audit id follows the last row's id {last}"))
    })
}

/// The hashed fields of one row.
struct Row<'a> {
    id: i64,
    at_micros: i64,
    actor_id: Option<i64>,
    action: &'a str,
    object_type: &'a str,
    object_id: i64,
    detail: &'a str,
}

impl Row<'_> {
    /// SHA-256(prev_hash || id || at || actor_id (0 when NULL) || len(action) || action ||
    /// len(object_type) || object_type || object_id || len(detail) || detail), integers
    /// big-endian, lengths as u32.
    fn hash(&self, prev_hash: &[u8]) -> Result<Vec<u8>, sqlx::Error> {
        let mut h = Sha256::new();
        h.update(prev_hash);
        h.update(self.id.to_be_bytes());
        h.update(self.at_micros.to_be_bytes());
        h.update(self.actor_id.unwrap_or(0).to_be_bytes());
        for text in [self.action, self.object_type] {
            h.update(len_u32(text)?.to_be_bytes());
            h.update(text.as_bytes());
        }
        h.update(self.object_id.to_be_bytes());
        h.update(len_u32(self.detail)?.to_be_bytes());
        h.update(self.detail.as_bytes());
        Ok(h.finalize().to_vec())
    }
}

fn len_u32(text: &str) -> Result<u32, sqlx::Error> {
    u32::try_from(text.len())
        .map_err(|_| sqlx::Error::InvalidArgument("audit field longer than 4 GiB".to_owned()))
}

/// The current UTC time truncated to microseconds, which PostgreSQL stores unchanged.
fn now_micros() -> Result<OffsetDateTime, sqlx::Error> {
    let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
    OffsetDateTime::from_unix_timestamp_nanos(nanos - nanos.rem_euclid(1000))
        .map_err(|e| sqlx::Error::InvalidArgument(e.to_string()))
}

/// Microseconds since 1970-01-01T00:00:00Z.
fn micros(at: OffsetDateTime) -> Result<i64, sqlx::Error> {
    i64::try_from(at.unix_timestamp_nanos().div_euclid(1000))
        .map_err(|_| sqlx::Error::InvalidArgument("audit time out of range".to_owned()))
}

/// Milliseconds since the Unix epoch by this machine's clock.
fn unix_ms_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::chain_id;

    #[test]
    fn chain_id_follows_the_last_id() {
        assert_eq!(chain_id(7, None).ok(), Some(7));
        assert_eq!(chain_id(9, Some(5)).ok(), Some(9));
        assert_eq!(chain_id(5, Some(5)).ok(), Some(6));
        assert_eq!(chain_id(3, Some(5)).ok(), Some(6));
        assert_eq!(chain_id(1, Some(i64::MAX - 1)).ok(), Some(i64::MAX));
        assert!(chain_id(1, Some(i64::MAX)).is_err());
        assert!(chain_id(i64::MAX, Some(i64::MAX)).is_err());
    }
}
