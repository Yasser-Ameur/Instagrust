//! Blob rows, reference counts and garbage collection (DESIGN 4.6).
//!
//! The lock on a `blobs` row decides every interleaving of a file and its row:
//! - a writer raises the row (`INSERT ... ON CONFLICT DO UPDATE SET refcount = refcount + n`),
//!   then calls `put_file`, then commits, so a committed count above 0 always has its file;
//! - `blob.gc` locks rows at count 0 `FOR UPDATE`, rechecks the count and the holds, unlinks the
//!   files and deletes the rows in one transaction;
//! - the sweep inserts a count 0 row for a file older than 24 hours that has none, locks it, and
//!   either unlinks and deletes it or rolls back;
//! - a transaction taking several rows locks them in ascending `(key, ext)` order.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use sn_store::{BlobName, StoreError};
use sqlx::{Connection, PgConnection};

use crate::Media;
use crate::media::blob_name;

/// Rows `blob.gc` takes in one transaction: the locks are held while their files are unlinked, a
/// few milliseconds each, so a batch bounds how long an upload of one of them can wait.
pub(crate) const GC_BATCH: i64 = 100;
/// The sweep takes only files older than this, so an upload in flight is never swept.
pub(crate) const SWEEP_MIN_AGE: Duration = Duration::from_secs(24 * 3600);

/// Count 0 rows at 0 for an hour (DESIGN 4.6, a design choice) and without a live hold, oldest
/// first, through the partial index `blobs_zero`.
pub(crate) const GC_CANDIDATES_SQL: &str = "SELECT key, ext FROM blobs WHERE refcount = 0 \
     AND zero_since < now() - interval '1 hour' \
     AND NOT EXISTS (SELECT 1 FROM evidence_holds h WHERE h.blob_key = blobs.key \
                     AND h.blob_ext = blobs.ext AND h.until > now()) \
     ORDER BY zero_since LIMIT @LIMIT@";

/// The candidates that are still at 0 past the grace, locked in key order (a row raised and
/// lowered again since it was chosen has a new `zero_since` and waits for its own hour).
const GC_LOCK_SQL: &str = "SELECT key, ext FROM blobs \
     WHERE (key, ext) IN (SELECT * FROM unnest($1::bytea[], $2::smallint[])) \
     AND refcount = 0 AND zero_since < now() - interval '1 hour' \
     ORDER BY key, ext FOR UPDATE";

/// `sql` with its `@LIMIT@` marker replaced by `limit` clamped to 0 to 10,000. The limit is a
/// literal, so a generic plan (`plan_cache_mode = force_generic_plan`) still knows the statement
/// reads few rows and keeps its index scan. The text comes only from an integer.
pub(crate) fn with_limit(sql: &str, limit: i64) -> String {
    sql.replace("@LIMIT@", &limit.clamp(0, 10_000).to_string())
}

/// One reference per entry raised on each name, in ascending `(key, ext)` order whatever order
/// `names` has; each entry is (name, byte size, references).
pub(crate) async fn raise(
    conn: &mut PgConnection,
    names: &[(BlobName, i64, i32)],
) -> Result<(), sqlx::Error> {
    let mut ordered = names.to_vec();
    ordered.sort_by(|a, b| key_order(&a.0, &b.0));
    for (name, size, n) in ordered {
        sqlx::query(
            "INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (key, ext) DO UPDATE SET refcount = blobs.refcount + EXCLUDED.refcount, \
             zero_since = NULL",
        )
        .bind(name.key.0.to_vec())
        .bind(name.ext.as_i16())
        .bind(size)
        .bind(n)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Takes `n` references off one row; a count reaching 0 sets `zero_since`. False when the row
/// does not exist. A count that would go below 0 fails the statement (the CHECK of the table).
pub(crate) async fn lower(
    conn: &mut PgConnection,
    name: BlobName,
    n: i32,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE blobs SET refcount = refcount - $3, \
         zero_since = CASE WHEN refcount - $3 = 0 THEN now() ELSE zero_since END \
         WHERE key = $1 AND ext = $2",
    )
    .bind(name.key.0.to_vec())
    .bind(name.ext.as_i16())
    .bind(n)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The order of `blobs` rows: key bytes as PostgreSQL compares bytea, then the stored extension.
pub(crate) fn key_order(a: &BlobName, b: &BlobName) -> std::cmp::Ordering {
    (a.key.0, a.ext.as_i16()).cmp(&(b.key.0, b.ext.as_i16()))
}

fn store_error(e: StoreError) -> sqlx::Error {
    sqlx::Error::Io(match e {
        StoreError::Io(e) => e,
        StoreError::NotFound => std::io::Error::from(std::io::ErrorKind::NotFound),
    })
}

/// How long one run keeps taking batches; the rest waits for the next run, and the run says so.
const RUN_BUDGET: Duration = Duration::from_secs(600);

/// Collects count 0 rows older than the grace and without a live hold, in batches until no
/// candidate is left or the run's time budget is spent; the rows removed.
pub(crate) async fn collect(media: &Media) -> Result<u64, sqlx::Error> {
    let inner = &media.inner;
    let candidates_sql = with_limit(GC_CANDIDATES_SQL, GC_BATCH);
    let started = std::time::Instant::now();
    let mut removed = 0;
    loop {
        if started.elapsed() >= RUN_BUDGET {
            tracing::warn!(
                removed,
                "blob.gc used its whole time budget and leaves the rest for the next run"
            );
            return Ok(removed);
        }
        let candidates: Vec<(Vec<u8>, i16)> =
            sqlx::query_as(sqlx::AssertSqlSafe(candidates_sql.clone()))
                .fetch_all(&inner.pool)
                .await?;
        if candidates.is_empty() {
            return Ok(removed);
        }
        let mut conn = inner.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        // The locks are held until the transaction ends, so it ends explicitly on every path.
        let batch = collect_batch(media, &mut tx, &candidates).await;
        let n = match batch {
            Ok(n) => {
                tx.commit().await?;
                n
            }
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        };
        removed += n;
        if candidates.len() < usize::try_from(GC_BATCH).unwrap_or(usize::MAX) {
            return Ok(removed);
        }
    }
}

/// One batch of `collect` inside its transaction: lock the candidates in key order, keep those
/// still at 0 past the grace, drop those with a live hold, unlink their files while the locks are
/// held, delete their rows.
async fn collect_batch(
    media: &Media,
    tx: &mut PgConnection,
    candidates: &[(Vec<u8>, i16)],
) -> Result<u64, sqlx::Error> {
    let (keys, exts): (Vec<Vec<u8>>, Vec<i16>) = candidates.iter().cloned().unzip();
    let locked: Vec<(Vec<u8>, i16)> = sqlx::query_as(GC_LOCK_SQL)
        .bind(&keys)
        .bind(&exts)
        .fetch_all(&mut *tx)
        .await?;
    if locked.is_empty() {
        return Ok(0);
    }
    let (keys, exts): (Vec<Vec<u8>>, Vec<i16>) = locked.into_iter().unzip();
    // A hold committed before the locks were granted is visible to this new statement.
    let held: HashSet<(Vec<u8>, i16)> = sqlx::query_as(
        "SELECT DISTINCT blob_key, blob_ext FROM evidence_holds \
         WHERE (blob_key, blob_ext) IN (SELECT * FROM unnest($1::bytea[], $2::smallint[])) \
         AND until > now()",
    )
    .bind(&keys)
    .bind(&exts)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let mut gone_keys = Vec::new();
    let mut gone_exts = Vec::new();
    for (key, ext) in keys.into_iter().zip(exts) {
        if held.contains(&(key.clone(), ext)) {
            continue;
        }
        if let Some(name) = blob_name(&key, ext) {
            media.inner.store.delete(name).await.map_err(store_error)?;
        }
        gone_keys.push(key);
        gone_exts.push(ext);
    }
    let done = sqlx::query(
        "DELETE FROM blobs WHERE (key, ext) IN (SELECT * FROM unnest($1::bytea[], $2::smallint[]))",
    )
    .bind(&gone_keys)
    .bind(&gone_exts)
    .execute(&mut *tx)
    .await?;
    Ok(done.rows_affected())
}

/// Deletes the evidence holds whose date has passed; the rows deleted.
pub(crate) async fn prune_holds(media: &Media) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM evidence_holds WHERE until <= now()")
        .execute(&media.inner.pool)
        .await?;
    Ok(done.rows_affected())
}

/// The weekly sweep: every file in the store without a row and older than 24 hours is removed,
/// each in a transaction of its own (DESIGN 4.6). The store is listed one first level shard at
/// a time, so memory follows a shard, not the store. The files removed.
pub(crate) async fn sweep(media: &Media) -> Result<u64, sqlx::Error> {
    let inner = &media.inner;
    let mut removed = 0;
    for shard in 0..=255u8 {
        let names = inner
            .store
            .list_prefix(&format!("{shard:02x}"))
            .await
            .map_err(store_error)?;
        if names.is_empty() {
            continue;
        }
        let keys: Vec<Vec<u8>> = names.iter().map(|n| n.key.0.to_vec()).collect();
        let exts: Vec<i16> = names.iter().map(|n| n.ext.as_i16()).collect();
        let rows: HashSet<(Vec<u8>, i16)> = sqlx::query_as(
            "SELECT key, ext FROM blobs \
             WHERE (key, ext) IN (SELECT * FROM unnest($1::bytea[], $2::smallint[]))",
        )
        .bind(&keys)
        .bind(&exts)
        .fetch_all(&inner.pool)
        .await?
        .into_iter()
        .collect();
        let root = inner.store.blobs_root();
        for name in names {
            if rows.contains(&(name.key.0.to_vec(), name.ext.as_i16())) {
                continue;
            }
            let path = root.join(name.rel_path());
            let Some(size) = old_file_size(&path).await else {
                continue;
            };
            if sweep_one(media, name, size).await? {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// The size of a regular file whose modification time is more than 24 hours ago; None for a
/// younger file, one dated in the future, a link or one that is gone.
async fn old_file_size(path: &std::path::Path) -> Option<i64> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let meta = std::fs::symlink_metadata(&path).ok()?;
        let age = SystemTime::now()
            .duration_since(meta.modified().ok()?)
            .ok()?;
        (meta.file_type().is_file() && age > SWEEP_MIN_AGE)
            .then(|| i64::try_from(meta.len()).unwrap_or(i64::MAX))
    })
    .await
    .ok()
    .flatten()
}

/// One orphan file: insert its row at count 0, lock it (which waits for an upload's insert of the
/// same row), recheck, then unlink and delete, or roll back. True when the file was removed.
async fn sweep_one(media: &Media, name: BlobName, size: i64) -> Result<bool, sqlx::Error> {
    let mut conn = media.inner.pool.acquire().await?;
    let mut tx = conn.begin().await?;
    let decided = sweep_in(media, &mut tx, name, size).await;
    match decided {
        Ok(true) => {
            tx.commit().await?;
            Ok(true)
        }
        Ok(false) => {
            tx.rollback().await?;
            Ok(false)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn sweep_in(
    media: &Media,
    tx: &mut PgConnection,
    name: BlobName,
    size: i64,
) -> Result<bool, sqlx::Error> {
    let key = name.key.0.to_vec();
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount, zero_since) VALUES ($1, $2, $3, 0, now()) \
         ON CONFLICT (key, ext) DO NOTHING",
    )
    .bind(&key)
    .bind(name.ext.as_i16())
    .bind(size)
    .execute(&mut *tx)
    .await?;
    let free: Option<bool> = sqlx::query_scalar(
        "SELECT refcount = 0 AND NOT EXISTS (SELECT 1 FROM evidence_holds h \
           WHERE h.blob_key = blobs.key AND h.blob_ext = blobs.ext AND h.until > now()) \
         FROM blobs WHERE key = $1 AND ext = $2 FOR UPDATE",
    )
    .bind(&key)
    .bind(name.ext.as_i16())
    .fetch_optional(&mut *tx)
    .await?;
    if free != Some(true) {
        return Ok(false);
    }
    media.inner.store.delete(name).await.map_err(store_error)?;
    sqlx::query("DELETE FROM blobs WHERE key = $1 AND ext = $2")
        .bind(&key)
        .bind(name.ext.as_i16())
        .execute(&mut *tx)
        .await?;
    Ok(true)
}
