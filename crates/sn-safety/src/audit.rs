//! The jobs `audit.verify` and `audit.prune` (DESIGN 4.3.1, 4.11), and the anchor kept outside
//! the database that closes the open item of THREAT-MODEL T33 as far as an anchor can.
//!
//! The anchor is a file, `audit_anchor.json` under the state directory (`storage.root`), holding
//! the chain's first row as last seen (its id, `prev_hash` and `at`) and the newest row the last
//! verification found intact (its id, hash and `at`). It is written atomically (a temporary file
//! flushed, then renamed over the old one) only after a verification found the chain intact, and
//! read first on every run:
//! - the anchored newest row must still exist with the same hash, unless it was old enough for
//!   `audit_prune` to take (inside the 3 year floor the database enforces, it never is): deleting
//!   the newest rows, or rewriting them with correct previous hashes, changes or removes it;
//! - the chain's first row must be the anchored one, id and `prev_hash` alike, always: only
//!   `audit.prune` moves it. The prune verifies first and refuses a broken log, writes the row
//!   that will be first as `pending_first` before it deletes, deletes, then promotes it; a
//!   verification that finds the pending row first (a prune stopped midway) promotes it too.
//!   Any other first row is a break, however old the anchored one was.
//!
//! What it cannot do: an append made with a correct previous hash after the last verification is
//! indistinguishable from a real one, since the hash has no key; the anchor bounds that window to
//! the rows appended since the last run (24 hours), where without it the whole log was open to
//! being cut back and rewritten. Rows appended and deleted again between two runs leave no trace.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sn_core::Timestamp;
use sn_db::audit::{ChainStatus, verify_chain};
use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::Inner;

/// The anchor's file name under the state directory.
pub const ANCHOR_FILE: &str = "audit_anchor.json";

/// The file an operator writes beside the anchor to accept the log as found, once: its first
/// line names who and why, and is logged at error level when the next verification anchors the
/// log anew and removes the file. It is how a first deployment, a lost anchor or a database
/// restored from a backup older than the anchor is accepted (DESIGN 4.3.1).
pub const ACCEPT_FILE: &str = "audit_anchor.accept";

/// What the state directory holds.
enum Found {
    /// No anchor file.
    Missing,
    /// The anchor of an empty log.
    Empty,
    Rows(Anchor),
}

/// One end of the chain as the anchor records it: id, the hash (the newest row's own, the first
/// row's `prev_hash`) and `at` in microseconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
struct End {
    id: i64,
    hash: Vec<u8>,
    at_us: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Anchor {
    first: End,
    last: End,
    /// The row a prune in progress will leave first, written before it deletes.
    pending_first: Option<End>,
}

/// Whether two ends name the same row: id and hash (`at` is informative only).
fn same(a: &End, b: &End) -> bool {
    a.id == b.id && a.hash == b.hash
}

/// What a verification found.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The chain verifies and agrees with the anchor; `rows` were checked.
    Intact { rows: u64 },
    /// The chain or the anchor says the log was changed; the reason names how. The anchor is left
    /// as it was.
    Broken { reason: String },
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            text.get(i..i + 2)
                .and_then(|p| u8::from_str_radix(p, 16).ok())
        })
        .collect()
}

fn micros(at: Timestamp) -> i64 {
    i64::try_from(at.unix_timestamp_nanos().div_euclid(1000)).unwrap_or(i64::MAX)
}

impl End {
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "hash": hex(&self.hash), "at_us": self.at_us })
    }

    fn from_json(v: &Value) -> Option<End> {
        Some(End {
            id: v.get("id")?.as_i64()?,
            hash: unhex(v.get("hash")?.as_str()?).filter(|h| h.len() == 32)?,
            at_us: v.get("at_us")?.as_i64()?,
        })
    }
}

impl Anchor {
    fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "first": self.first.to_json(),
            "last": self.last.to_json(),
            "pending_first": self.pending_first.as_ref().map(End::to_json),
        })
    }

    fn from_json(v: &Value) -> Option<Anchor> {
        if v.get("version")?.as_i64()? != 1 {
            return None;
        }
        Some(Anchor {
            first: End::from_json(v.get("first")?)?,
            last: End::from_json(v.get("last")?)?,
            pending_first: match v.get("pending_first") {
                None | Some(Value::Null) => None,
                Some(p) => Some(End::from_json(p)?),
            },
        })
    }
}

/// Reads the anchor; an error when a file exists and cannot be read or parsed, which counts as a
/// break (the file is never overwritten then).
fn read_found(path: &Path) -> Result<Found, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Found::Missing),
        Err(e) => return Err(format!("the anchor cannot be read: {e}")),
    };
    let value = serde_json::from_str::<Value>(&text).ok();
    if value.as_ref().is_some_and(|v| {
        v.get("version").and_then(Value::as_i64) == Some(1)
            && v.get("empty").and_then(Value::as_bool) == Some(true)
    }) {
        return Ok(Found::Empty);
    }
    value
        .as_ref()
        .and_then(Anchor::from_json)
        .map(Found::Rows)
        .ok_or_else(|| "the anchor file is not an anchor".to_owned())
}

/// The anchor of a log that holds rows, None otherwise.
fn read_anchor(path: &Path) -> Result<Option<Anchor>, String> {
    Ok(match read_found(path)? {
        Found::Rows(a) => Some(a),
        Found::Missing | Found::Empty => None,
    })
}

/// Who accepts the log as found, from the first line of the accept file beside the anchor, at
/// most 200 characters, escaped for the log line.
fn accepted_by(anchor: &Path) -> Option<String> {
    let text = std::fs::read_to_string(anchor.with_file_name(ACCEPT_FILE)).ok()?;
    let line: String = text
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    Some(line.escape_debug().to_string())
}

fn write_anchor(path: &Path, anchor: &Anchor) -> std::io::Result<()> {
    write_json(path, &anchor.to_json())
}

/// Writes the anchor file atomically: a temporary file beside it, flushed, renamed over it.
fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(value.to_string().as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        // The rename itself is made durable by flushing the directory, where the platform allows
        // opening one; Windows does not, and its rename is already durable on NTFS.
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

const HEAD_SQL: &str = "SELECT id, hash, at FROM audit_log ORDER BY id DESC LIMIT 1";
const FIRST_SQL: &str = "SELECT id, prev_hash, at FROM audit_log ORDER BY id LIMIT 1";
const ROW_HASH_SQL: &str = "SELECT hash FROM audit_log WHERE id = $1";
async fn end_of(pool: &sqlx::PgPool, sql: &'static str) -> Result<Option<End>, sqlx::Error> {
    let row: Option<(i64, Vec<u8>, Timestamp)> = sqlx::query_as(sql).fetch_optional(pool).await?;
    Ok(row.map(|(id, hash, at)| End {
        id,
        hash,
        at_us: micros(at),
    }))
}

/// One verification: the anchor first, then the chain, then the anchor's two ends against the
/// chain; an intact log moves the anchor to the newest row verified.
pub(crate) async fn verify(
    pool: &sqlx::PgPool,
    path: Option<&Path>,
) -> Result<Verdict, sqlx::Error> {
    let broken = |reason: &str| {
        Ok(Verdict::Broken {
            reason: reason.to_owned(),
        })
    };
    // An operator's accept file sets the anchor aside for this one run.
    let accept = path.and_then(accepted_by);
    let found = match path {
        Some(p) if accept.is_none() => match read_found(p) {
            Ok(found) => Some(found),
            Err(reason) => return broken(&reason),
        },
        _ => None,
    };
    let head = end_of(pool, HEAD_SQL).await?;
    let first = end_of(pool, FIRST_SQL).await?;
    let rows = match verify_chain(pool).await? {
        ChainStatus::Intact { rows } => rows,
        ChainStatus::Broken { first_bad_id } => {
            return broken(&format!("the hash chain breaks at row {first_bad_id}"));
        }
    };
    if matches!(found, Some(Found::Missing)) && head.is_some() {
        return broken(&format!(
            "there is no anchor for a log that holds rows: an operator accepts the log as found \
             by writing {ACCEPT_FILE}"
        ));
    }
    if let Some(Found::Rows(a)) = &found {
        let stored: Option<Vec<u8>> = sqlx::query_scalar(ROW_HASH_SQL)
            .bind(a.last.id)
            .fetch_optional(pool)
            .await?;
        match stored {
            Some(h) if h == a.last.hash => {}
            Some(_) => {
                return broken(&format!("the anchored row {} was rewritten", a.last.id));
            }
            None => {
                return broken(&format!(
                    "the anchored row {} is gone: the newest rows were deleted",
                    a.last.id
                ));
            }
        }
        let Some(f) = &first else {
            return broken("the log is empty, but the anchor names its rows");
        };
        let pending = a.pending_first.as_ref().is_some_and(|p| same(f, p));
        if !same(f, &a.first) && !pending {
            return broken(&format!(
                "the chain starts at row {} where the anchor names row {}: only audit.prune moves it",
                f.id, a.first.id
            ));
        }
        if pending {
            tracing::warn!(
                first = f.id,
                "a prune stopped after its delete: its first row is promoted"
            );
        }
    }
    let Some(path) = path else {
        return Ok(Verdict::Intact { rows });
    };
    if let Some(who) = &accept {
        tracing::error!(by = %who, "an operator accepts the audit log as found: it is anchored anew");
    }
    let (Some(head), Some(first)) = (head, first) else {
        // An empty log: its anchor says so, and the first rows appended are accepted.
        if let Err(e) = write_json(path, &json!({ "version": 1, "empty": true })) {
            tracing::error!(error = %e, "writing the audit anchor failed");
        } else if accept.is_some() {
            let _ = std::fs::remove_file(path.with_file_name(ACCEPT_FILE));
        }
        return Ok(Verdict::Intact { rows });
    };
    // The newest row the chain check covered, read again: a change between the two reads is a
    // change made while the check ran.
    let again: Option<Vec<u8>> = sqlx::query_scalar(ROW_HASH_SQL)
        .bind(head.id)
        .fetch_optional(pool)
        .await?;
    if again.as_ref() != Some(&head.hash) {
        return broken(&format!("row {} changed during the check", head.id));
    }
    let anchor = Anchor {
        first,
        last: head,
        pending_first: None,
    };
    if let Err(e) = write_anchor(path, &anchor) {
        // The log is intact; only the anchor did not move, so the next run checks against the
        // older one, which still holds.
        tracing::error!(error = %e, "writing the audit anchor failed");
    } else if accept.is_some() {
        let _ = std::fs::remove_file(path.with_file_name(ACCEPT_FILE));
    }
    Ok(Verdict::Intact { rows })
}

/// The cut of a prune: rows older than the retention, never inside the 3 years the database
/// keeps, and never the newest row, so the anchored last row always survives a prune.
const CUTOFF_SQL: &str = "SELECT least(now() - make_interval(days => $1::INTEGER), \
     now() - interval '3 years', (SELECT at FROM audit_log ORDER BY id DESC LIMIT 1))";
/// The row that will be first once rows before the cut are gone.
const NEW_FIRST_SQL: &str =
    "SELECT id, prev_hash, at FROM audit_log WHERE at >= $1 ORDER BY id LIMIT 1";

/// Sets `sn_audit_chain_broken` and logs a verdict; true when intact.
fn record(inner: &Inner, verdict: &Verdict) -> bool {
    match verdict {
        Verdict::Intact { rows } => {
            inner.chain_broken.set(0);
            tracing::info!(rows, "audit log verified");
            true
        }
        Verdict::Broken { reason } => {
            inner.chain_broken.set(1);
            tracing::error!(reason, "the audit log was changed");
            false
        }
    }
}

/// One prune with the anchor kept: verify against it (a broken log is not pruned), write the
/// row that will be first as `pending_first`, delete, then promote it. A stop between the
/// steps leaves a file the next verification accepts. Answers the rows deleted.
async fn prune(inner: &Inner, days: u32) -> Result<i64, String> {
    let pool = &inner.pool;
    let days = i32::try_from(days).unwrap_or(i32::MAX);
    let cutoff: Timestamp = sqlx::query_scalar(CUTOFF_SQL)
        .bind(days)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("reading the cut: {e}"))?;
    let path = anchor_path(inner);
    if let Some(path) = &path {
        let verdict = verify(pool, Some(path))
            .await
            .map_err(|e| format!("verifying before a prune: {e}"))?;
        if !record(inner, &verdict) {
            tracing::error!("audit.prune refuses a log that does not verify");
            return Ok(0);
        }
        let new_first = end_of_at(pool, cutoff).await?;
        let Some(mut anchor) = read_anchor(path)? else {
            return Ok(0);
        };
        if let Some(new_first) = new_first
            && !same(&new_first, &anchor.first)
        {
            anchor.pending_first = Some(new_first);
            write_anchor(path, &anchor).map_err(|e| format!("writing the anchor: {e}"))?;
        }
    }
    let pruned: i64 = sqlx::query_scalar("SELECT audit_prune($1)")
        .bind(cutoff)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("pruning the audit log: {e}"))?;
    if let Some(path) = &path
        && let Some(mut anchor) = read_anchor(path)?
        && let Some(pending) = anchor.pending_first.take()
    {
        let first = end_of(pool, FIRST_SQL)
            .await
            .map_err(|e| format!("reading the first row: {e}"))?;
        if first.as_ref().is_some_and(|f| same(f, &pending)) {
            anchor.first = pending;
            write_anchor(path, &anchor).map_err(|e| format!("writing the anchor: {e}"))?;
        }
        // Otherwise the pending row stays written, and the next verification reports the log.
    }
    Ok(pruned)
}

async fn end_of_at(pool: &sqlx::PgPool, cutoff: Timestamp) -> Result<Option<End>, String> {
    let row: Option<(i64, Vec<u8>, Timestamp)> = sqlx::query_as(NEW_FIRST_SQL)
        .bind(cutoff)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("reading the new first row: {e}"))?;
    Ok(row.map(|(id, hash, at)| End {
        id,
        hash,
        at_us: micros(at),
    }))
}

/// The anchor's path, when a state directory was given.
pub(crate) fn anchor_path(inner: &Inner) -> Option<PathBuf> {
    inner.state_dir.get().map(|d| d.join(ANCHOR_FILE))
}

struct AuditVerify {
    inner: Arc<Inner>,
}

impl JobHandler for AuditVerify {
    fn kind(&self) -> &'static str {
        "audit.verify"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Read only towards the database. A break sets `sn_audit_chain_broken` to 1, which pages
    /// (DESIGN 4.14), and logs the reason; the run itself succeeds, since a retry changes
    /// nothing. An intact log sets it back to 0.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let _one = self.inner.anchor_lock.lock().await;
            let path = anchor_path(&self.inner);
            if path.is_none() {
                tracing::warn!("audit.verify runs without an anchor: no state directory was set");
            }
            let verdict = verify(&self.inner.pool, path.as_deref())
                .await
                .map_err(|e| JobError::Retryable(format!("verifying the audit log: {e}")))?;
            record(&self.inner, &verdict);
            Ok(())
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

struct AuditPrune {
    inner: Arc<Inner>,
}

/// The days `audit.prune` keeps: `safety.audit_retention_days`, and never less than
/// `safety.evidence_hold_days`, so the `evidence.held` row of a hold still in force stays: a
/// hold's row is written when its `until` is set, `evidence_hold_days` before it. The database
/// keeps 3 years whatever is passed.
pub(crate) fn kept_days(audit_retention_days: u32, evidence_hold_days: u32) -> u32 {
    audit_retention_days.max(evidence_hold_days).min(36_500)
}

impl JobHandler for AuditPrune {
    fn kind(&self) -> &'static str {
        "audit.prune"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// `audit_prune` before the cut, with the anchor kept through it ([`prune`]). Repeating it
    /// is safe.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let _one = self.inner.anchor_lock.lock().await;
            let days = kept_days(
                self.inner.audit_retention_days,
                self.inner.evidence_hold_days,
            );
            let pruned = prune(&self.inner, days)
                .await
                .map_err(JobError::Retryable)?;
            tracing::info!(pruned, "audit log pruned");
            Ok(())
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        _job: &'a ClaimedJob,
        _last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) fn handlers(inner: &Arc<Inner>) -> Vec<Arc<dyn JobHandler>> {
    vec![
        Arc::new(AuditVerify {
            inner: inner.clone(),
        }),
        Arc::new(AuditPrune {
            inner: inner.clone(),
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_refuses_odd_input() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(unhex(&hex(&bytes)), Some(bytes));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn kept_days_never_cut_a_live_hold() {
        assert_eq!(kept_days(1_095, 180), 1_095);
        assert_eq!(kept_days(1_095, 2_000), 2_000);
    }
}
