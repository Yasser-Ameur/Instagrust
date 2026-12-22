//! The export: the request, the status, and the job that builds the archive (PRD R48,
//! THREAT-MODEL T36).
//!
//! The archive holds one JSON file for each crate that keeps data of the user, built only from
//! that crate's `export_user` (rows the user owns, by their own statements), and the largest
//! rendition of each of the user's images or the poster and the largest rung of each video
//! (`Media::export_files`): `account.json`, `social.json`, `graph.json`, `devices.json`,
//! `chat.json`, `safety.json`, `manifest.json` and `media/...`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, RateAction, RateKey, RateLimiter, Timestamp};
use sn_jobs::{ClaimedJob, JobError, JobHandler, NewJob};
use sn_store::{BlobKey, BlobName, Ext};

use crate::tar::TarWriter;
use crate::{Inner, Privacy, TAR_EXT, db, lower_blob, rfc3339};

/// States of an export row.
const QUEUED: i16 = 0;
const READY: i16 = 1;
const FAILED: i16 = 2;
const EXPIRED: i16 = 3;

/// An export row as the status route reads it: state, blob key, expiry, and whether the expiry
/// still lies ahead.
type StatusRow = (i16, Option<Vec<u8>>, Option<Timestamp>, bool);

/// Attempts of one build. Past them the job is dead and the row is marked failed.
const MAX_ATTEMPTS: i32 = 5;

/// Builds an account can ask for in any 24 hours however often it deletes and restores: its one
/// export, and the one a restore gives back (DECISIONS Revision 80).
const MAX_BUILDS_A_DAY: i64 = 2;

impl Privacy {
    /// `POST /me/export`: at most one export a user in 24 hours, whatever became of the last
    /// (a failed one counts, so a broken export cannot be asked for in a loop), and at most two
    /// builds in 24 hours across deletions and restores. A 409 says when the next is possible. The user's
    /// `users` row is locked `FOR NO KEY UPDATE` first, so two requests at once meet there and
    /// the second sees the first's row; the `export` rate rule is spent only once the day check
    /// has passed, so a refusal for the day is a 409 and not a 429; the row, the job and the
    /// audit row are one transaction, the audit row last.
    pub(crate) async fn request_export(
        &self,
        user: &CurrentUser,
        limiter: &RateLimiter,
    ) -> Result<Id, ApiError> {
        let inner = &self.inner;
        let mut tx = inner.pool.begin().await.map_err(db("starting an export"))?;
        let found: Option<i16> =
            sqlx::query_scalar("SELECT state FROM users WHERE id = $1 FOR NO KEY UPDATE")
                .bind(user.user_id.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("locking the user"))?;
        if found != Some(0) {
            // A user who is gone, suspended or pending deletion has no session to ask with.
            return Err(ApiError::new(ErrorCode::Unauthenticated, "sign in first"));
        }
        // The day rule: a row of the last 24 hours, whatever became of it, is one request. The cap
        // counts the audit rows instead, which a restore never removes, so delete and restore
        // cycles cannot lift it: at most `MAX_BUILDS_A_DAY` builds in any 24 hours (Revision 80).
        let day_until: Option<Timestamp> = sqlx::query_scalar(
            "SELECT max(created_at) + interval '24 hours' FROM exports WHERE user_id = $1 \
             AND created_at > now() - interval '24 hours'",
        )
        .bind(user.user_id.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(db("reading the last export"))?;
        let asked: Vec<Timestamp> = sqlx::query_scalar(
            "SELECT at + interval '24 hours' FROM audit_log WHERE object_type = 'user' \
             AND object_id = $1 AND action = 'export.requested' \
             AND at > now() - interval '24 hours' ORDER BY at DESC LIMIT $2",
        )
        .bind(user.user_id.as_i64())
        .bind(MAX_BUILDS_A_DAY)
        .fetch_all(&mut *tx)
        .await
        .map_err(db("counting the exports of the day"))?;
        let cap_until = (asked.len() as i64 >= MAX_BUILDS_A_DAY)
            .then(|| asked.last().copied())
            .flatten();
        if let Some(until) = day_until.into_iter().chain(cap_until).max() {
            return Err(
                ApiError::new(ErrorCode::Conflict, "one export is allowed every 24 hours")
                    .with_extra(json!({ "available_at": rfc3339(until) })),
            );
        }
        limiter.check(RateAction::Export, &RateKey::User(user.user_id))?;
        let id = inner.ids.next_id().map_err(ApiError::from)?;
        sqlx::query("INSERT INTO exports (id, user_id) VALUES ($1, $2)")
            .bind(id.as_i64())
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("queueing an export"))?;
        inner
            .jobs
            .enqueue(
                &mut tx,
                NewJob {
                    kind: "user.export",
                    dedup_key: id.to_string(),
                    payload: json!({ "export_id": id.to_string() }),
                    delay: Duration::ZERO,
                    owner_id: None,
                    max_attempts: MAX_ATTEMPTS,
                },
            )
            .await
            .map_err(db("queueing the export job"))?;
        inner
            .audit(
                &mut tx,
                Some(user.user_id),
                "export.requested",
                user.user_id,
                json!({ "export_id": id }),
            )
            .await
            .map_err(db("writing the audit row"))?;
        tx.commit().await.map_err(db("queueing an export"))?;
        Ok(id)
    }

    /// `GET /me/export/{export_id}`: the state of the user's own export, and for a ready one
    /// that has not expired the link. None for an id that is unknown and for another user's,
    /// which cannot be told apart. The first time a link is handed out the audit row
    /// `export.downloaded` is written with it, in the transaction that marks the row.
    pub(crate) async fn export_status(
        &self,
        user: &CurrentUser,
        id: Id,
    ) -> Result<Option<Value>, ApiError> {
        let inner = &self.inner;
        let mut tx = inner.pool.begin().await.map_err(db("reading an export"))?;
        let row: Option<StatusRow> = sqlx::query_as(
            "SELECT state, blob_key, expires_at, \
                 expires_at IS NOT NULL AND expires_at > clock_timestamp() \
                 FROM exports WHERE id = $1 AND user_id = $2",
        )
        .bind(id.as_i64())
        .bind(user.user_id.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db("reading an export"))?;
        let Some((state, key, expires_at, live)) = row else {
            return Ok(None);
        };
        let answer = |state: &str, url: Option<String>, at: Option<sn_core::Timestamp>| {
            json!({
                "state": state,
                "download_url": url,
                "expires_at": at.map(rfc3339),
            })
        };
        Ok(Some(match state {
            QUEUED => answer("queued", None, None),
            FAILED => answer("failed", None, None),
            READY if live => {
                let name = key
                    .and_then(|k| <[u8; 32]>::try_from(k).ok())
                    .map(|k| BlobName {
                        key: BlobKey(k),
                        ext: Ext::Tar,
                    })
                    .ok_or_else(|| {
                        ApiError::internal("reading an export", &"a ready export has no blob")
                    })?;
                let first: Option<i64> = sqlx::query_scalar(
                    "UPDATE exports SET downloaded_at = now() \
                     WHERE id = $1 AND downloaded_at IS NULL RETURNING id",
                )
                .bind(id.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("marking a download"))?;
                if first.is_some() {
                    inner
                        .audit(
                            &mut tx,
                            Some(user.user_id),
                            "export.downloaded",
                            user.user_id,
                            json!({ "export_id": id }),
                        )
                        .await
                        .map_err(db("writing the audit row"))?;
                }
                tx.commit().await.map_err(db("marking a download"))?;
                answer(
                    "ready",
                    Some(sn_store::media_url(&inner.public_media_prefix, name)),
                    expires_at,
                )
            }
            _ => answer("expired", None, None),
        }))
    }
}

struct UserExport(Arc<Inner>);

pub(crate) fn handlers(inner: &Arc<Inner>) -> Vec<Arc<dyn JobHandler>> {
    vec![Arc::new(UserExport(inner.clone()))]
}

impl JobHandler for UserExport {
    fn kind(&self) -> &'static str {
        "user.export"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(30 * 60)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Writes into the exports row by id: a row that is gone or not queued is nothing to do,
    /// so a retry after a commit, or a second delivery, changes nothing.
    fn run<'a>(&'a self, job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            let id = job
                .payload
                .get("export_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Id>().ok())
                .ok_or_else(|| JobError::Permanent("the payload names no export".to_owned()))?;
            build(&self.0, id).await
        })
    }

    /// The last attempt failed: the row says so, and the user may read it.
    fn on_dead<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            let id = job
                .payload
                .get("export_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Id>().ok());
            if let Some(id) = id {
                tracing::warn!(export = %id, error = %last_error, "an export failed");
                sqlx::query("UPDATE exports SET state = $2 WHERE id = $1 AND state = $3")
                    .bind(id.as_i64())
                    .bind(FAILED)
                    .bind(QUEUED)
                    .execute(conn)
                    .await?;
            }
            Ok(())
        })
    }
}

fn retry(context: &'static str) -> impl Fn(sqlx::Error) -> JobError {
    move |e| JobError::Retryable(format!("{context}: {e}"))
}

fn io_retry(context: &'static str) -> impl Fn(std::io::Error) -> JobError {
    move |e| JobError::Retryable(format!("{context}: {e}"))
}

/// What the crates hold about the user, as the archive's JSON files.
async fn collect(
    inner: &Inner,
    user: Id,
) -> Result<Option<Vec<(&'static str, Vec<u8>)>>, JobError> {
    let account = match inner.accounts.export_user(user).await {
        Ok(v) => v,
        // The user is purged: the cascade took the export row too.
        Err(sqlx::Error::RowNotFound) => return Ok(None),
        Err(e) => return Err(retry("exporting the account")(e)),
    };
    let social = inner
        .social
        .export_user(user)
        .await
        .map_err(retry("exporting posts"))?;
    let graph = inner
        .graph
        .export_user(user)
        .await
        .map_err(retry("exporting the graph"))?;
    let devices = inner
        .devices
        .export_user(user)
        .await
        .map_err(retry("exporting devices"))?;
    let chat = inner
        .chat
        .export_user(user)
        .await
        .map_err(retry("exporting chat"))?;
    let safety = inner
        .safety
        .export_user(user)
        .await
        .map_err(retry("exporting reports"))?;
    let mut out = Vec::new();
    for (name, value) in [
        ("account.json", account),
        ("social.json", social),
        ("graph.json", graph),
        ("devices.json", devices),
        ("chat.json", chat),
        ("safety.json", safety),
    ] {
        let bytes = serde_json::to_vec_pretty(&value)
            .map_err(|e| JobError::Permanent(format!("writing {name}: {e}")))?;
        out.push((name, bytes));
    }
    Ok(Some(out))
}

/// Writes the archive at `path`: the JSON files, a manifest, then the media files that can go in.
/// A file the store no longer has (a blob that `blob.gc` removed under a media row) and a file
/// whose archive name the writer refuses (a name no worker of ours makes, so only a corrupt row)
/// are named in the manifest and left out, so one bad file does not make the whole export fail
/// for ever.
fn write_archive(
    path: &std::path::Path,
    json_files: &[(&'static str, Vec<u8>)],
    media: &[(String, PathBuf)],
    export_id: Id,
    now: Timestamp,
) -> std::io::Result<()> {
    let mtime = u64::try_from(now.unix_timestamp()).unwrap_or(0);
    let (named, refused): (Vec<_>, Vec<_>) = media
        .iter()
        .partition(|(name, _)| crate::tar::check_name(name).is_ok());
    let (present, missing): (Vec<_>, Vec<_>) = named
        .into_iter()
        .partition(|(_, file)| std::fs::metadata(file).is_ok_and(|m| m.is_file()));
    let names = |files: &[&(String, PathBuf)]| -> Vec<String> {
        files.iter().map(|(n, _)| n.clone()).collect()
    };
    let manifest = json!({
        "export_id": export_id,
        "format": "ustar",
        "generated_at": rfc3339(now),
        "media_files": names(&present),
        "media_files_missing": names(&missing),
        "media_files_refused": names(&refused),
    });
    let file = std::fs::File::create(path)?;
    let mut tar = TarWriter::new(std::io::BufWriter::new(file));
    for (name, bytes) in json_files {
        tar.append(name, bytes, mtime)?;
    }
    tar.append(
        "manifest.json",
        &serde_json::to_vec_pretty(&manifest)?,
        mtime,
    )?;
    for (name, file) in present {
        tar.append_file(name, file, mtime)?;
    }
    tar.finish()?
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()
}

async fn build(inner: &Arc<Inner>, id: Id) -> Result<(), JobError> {
    let row: Option<(i64, i16)> =
        sqlx::query_as("SELECT user_id, state FROM exports WHERE id = $1")
            .bind(id.as_i64())
            .fetch_optional(&inner.pool)
            .await
            .map_err(retry("reading the export"))?;
    let Some((user, state)) = row else {
        return Ok(());
    };
    if state != QUEUED {
        return Ok(());
    }
    let user = Id::from_i64(user);
    // An export asked for before `DELETE /me` is not built during the grace: the account is
    // hidden, and a restore asks again. The job ends dead. The row goes, so the day rule of
    // `request_export` does not count an export nobody was given: after a restore the person
    // may ask at once.
    let pending: Option<bool> =
        sqlx::query_scalar("SELECT deletion_due_at IS NOT NULL FROM users WHERE id = $1")
            .bind(user.as_i64())
            .fetch_optional(&inner.pool)
            .await
            .map_err(retry("reading the user"))?;
    if pending == Some(true) {
        sqlx::query("DELETE FROM exports WHERE id = $1 AND state = $2")
            .bind(id.as_i64())
            .bind(QUEUED)
            .execute(&inner.pool)
            .await
            .map_err(retry("dropping the refused export"))?;
        return Err(JobError::Permanent(
            "the user is pending deletion: the export is not built".to_owned(),
        ));
    }
    let Some(json_files) = collect(inner, user).await? else {
        return Ok(());
    };
    let blobs = inner.store.blobs_root();
    let media: Vec<(String, PathBuf)> = inner
        .media
        .export_files(user)
        .await
        .map_err(retry("listing media files"))?
        .into_iter()
        .map(|(archive, name)| (archive, blobs.join(name.rel_path())))
        .collect();

    let tmp = inner.store.staging_path(&format!("export-{id}.tmp"));
    let built = {
        let tmp = tmp.clone();
        let keys = inner.keys.clone();
        let now = Timestamp::now_utc();
        tokio::task::spawn_blocking(move || {
            write_archive(&tmp, &json_files, &media, id, now)?;
            let key = keys.key_of_file(&tmp)?;
            let size = std::fs::metadata(&tmp)?.len();
            Ok::<_, std::io::Error>((key, size))
        })
        .await
    };
    let (key, size) = match built {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_retry("writing the archive")(e));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(JobError::Retryable(format!("writing the archive: {e}")));
        }
    };
    let name = BlobName { key, ext: Ext::Tar };
    let stored = publish(inner, id, user, name, size, &tmp).await;
    // put_file moves the file; what is left is a failed or a refused attempt.
    let _ = std::fs::remove_file(&tmp);
    stored
}

/// The commit that makes the export ready: the row locked and rechecked as queued, the blob row
/// raised by one, the file put in place, the row updated. A file put in place under a count
/// that did not commit is an orphan that `blob.gc`'s sweep removes after 24 hours.
async fn publish(
    inner: &Arc<Inner>,
    id: Id,
    user: Id,
    name: BlobName,
    size: u64,
    tmp: &std::path::Path,
) -> Result<(), JobError> {
    let mut tx = inner
        .pool
        .begin()
        .await
        .map_err(retry("publishing the export"))?;
    // The user's row first, shared, so a purge waits for this commit and finds the export row.
    let alive: Option<i32> = sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
        .bind(user.as_i64())
        .fetch_optional(&mut *tx)
        .await
        .map_err(retry("locking the user"))?;
    let state: Option<i16> =
        sqlx::query_scalar("SELECT state FROM exports WHERE id = $1 FOR UPDATE")
            .bind(id.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(retry("locking the export"))?;
    if alive.is_none() || state != Some(QUEUED) {
        // Purged meanwhile, or another delivery of this job finished it.
        return Ok(());
    }
    // The check of `build` again, under the user's row: a deletion request that committed since
    // is a refusal the same way, and the row goes with it.
    let pending: bool =
        sqlx::query_scalar("SELECT deletion_due_at IS NOT NULL FROM users WHERE id = $1")
            .bind(user.as_i64())
            .fetch_one(&mut *tx)
            .await
            .map_err(retry("reading the user"))?;
    if pending {
        sqlx::query("DELETE FROM exports WHERE id = $1 AND state = $2")
            .bind(id.as_i64())
            .bind(QUEUED)
            .execute(&mut *tx)
            .await
            .map_err(retry("dropping the refused export"))?;
        tx.commit()
            .await
            .map_err(retry("dropping the refused export"))?;
        return Err(JobError::Permanent(
            "the user is pending deletion: the export is not built".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, $2, $3, 1) \
         ON CONFLICT (key, ext) DO UPDATE SET refcount = blobs.refcount + 1, zero_since = NULL",
    )
    .bind(name.key.0.to_vec())
    .bind(TAR_EXT)
    .bind(i64::try_from(size).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await
    .map_err(retry("raising the blob"))?;
    inner
        .store
        .put_file(name, tmp)
        .await
        .map_err(|e| JobError::Retryable(format!("storing the archive: {e}")))?;
    sqlx::query(
        "UPDATE exports SET state = $2, blob_key = $3, byte_size = $4, \
         expires_at = now() + make_interval(days => $5) WHERE id = $1",
    )
    .bind(id.as_i64())
    .bind(READY)
    .bind(name.key.0.to_vec())
    .bind(i64::try_from(size).unwrap_or(i64::MAX))
    .bind(i32::try_from(inner.export_ttl_days).unwrap_or(i32::MAX))
    .execute(&mut *tx)
    .await
    .map_err(retry("marking the export ready"))?;
    tx.commit().await.map_err(retry("publishing the export"))
}

/// Gives back the references of every export of `user` and ends them, in the caller's
/// transaction: ready ones lose their blob reference, queued ones are marked expired so a build
/// in flight finds them so. Rows are locked in id order. Idempotent. Returns the keys whose
/// reference it gave back, whose files the caller removes once its transaction has committed.
pub(crate) async fn release_all(
    conn: &mut sqlx::PgConnection,
    user: Id,
) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    release_states(conn, user, &[QUEUED, READY]).await
}

/// `release_all` for the ready exports only: the deletion request ends the links of the archives
/// already made, and leaves a queued export to `build`, which refuses it and drops its row.
pub(crate) async fn release_ready(
    conn: &mut sqlx::PgConnection,
    user: Id,
) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    release_states(conn, user, &[READY]).await
}

/// After a restore: the rows of the last 24 hours that a deletion request ended no longer count
/// for the day rule, so the person asks again at once (DECISIONS Revision 66, L5; Revision 79).
/// Only a deletion request ends a row inside its first day (retention takes 7 days), and the
/// archives of these rows are already gone, so nothing but the row is removed.
pub(crate) async fn forget_released(
    conn: &mut sqlx::PgConnection,
    user: Id,
) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "DELETE FROM exports WHERE user_id = $1 AND state = $2 \
         AND created_at > now() - interval '24 hours'",
    )
    .bind(user.as_i64())
    .bind(EXPIRED)
    .execute(conn)
    .await
    .map(|done| done.rows_affected())
}

async fn release_states(
    conn: &mut sqlx::PgConnection,
    user: Id,
    states: &[i16],
) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    let rows: Vec<(i64, i16, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT id, state, blob_key FROM exports WHERE user_id = $1 AND state = ANY($2) \
         ORDER BY id FOR UPDATE",
    )
    .bind(user.as_i64())
    .bind(states)
    .fetch_all(&mut *conn)
    .await?;
    let mut lowered = Vec::new();
    for (id, state, key) in rows {
        if let (READY, Some(key)) = (state, key)
            && lower_blob(&mut *conn, &key).await?
        {
            lowered.push(key);
        }
        sqlx::query("UPDATE exports SET state = $2, blob_key = NULL WHERE id = $1")
            .bind(id)
            .bind(EXPIRED)
            .execute(&mut *conn)
            .await?;
    }
    Ok(lowered)
}
