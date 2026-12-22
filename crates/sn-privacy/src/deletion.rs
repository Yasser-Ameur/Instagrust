//! `DELETE /me` and `POST /me/restore` (DESIGN 4.4.3 "Privacy", DECISIONS Revision 36).
//!
//! A deletion is the Accounts hook `mark_pending_deletion` with the date the answer promises,
//! then the audit row `deletion.scheduled`, in one transaction that first checks the step up
//! again under the user's row lock (the credential write rule of DESIGN 4.4.3). A restore is
//! `clear_pending_deletion` then `deletion.cancelled`, allowed only while the date lies ahead.
//!
//! The race of the open duty of Revision 36 is closed by the date. Both sides take the user's
//! `users` row `FOR UPDATE` as a statement of its own and read the date in the next one, with
//! `clock_timestamp()`, so the time they compare is read after the lock was had: the purge job
//! acts only on a date at or before that time and a restore only on a date after it. Whichever
//! takes the row second sees the first's outcome, and the two never both pass.

use serde_json::{Value, json};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id, RateAction, RateKey, RateLimiter, Timestamp};

use crate::export::{forget_released, release_ready};
use crate::{Privacy, db, not_found, remove_archives, rfc3339};

/// The value at the JSON pointer, or null.
fn pick(v: &Value, pointer: &str) -> Value {
    v.pointer(pointer).cloned().unwrap_or(Value::Null)
}

/// How many deletion requests, and how many restores, one account may make in an hour. The
/// count is read from the audit rows the two write, so it holds across restarts and needs no
/// row of the limits table: a loop of delete and restore builds at most this many of each.
const PER_HOUR: i64 = 3;

impl Privacy {
    /// Refuses with 429 when the user already has `PER_HOUR` audit rows of `action` in the last
    /// hour. The ids lead with their time, so the hour is a range of the primary key.
    async fn within_hourly_limit(
        &self,
        conn: &mut sqlx::PgConnection,
        user: Id,
        action: &'static str,
    ) -> Result<(), ApiError> {
        let from = Id::min_at(Timestamp::now_utc().unix_timestamp() * 1000 - 3_600_000);
        let made: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE id >= $1 AND object_id = $2 AND action = $3",
        )
        .bind(from.as_i64())
        .bind(user.as_i64())
        .bind(action)
        .fetch_one(conn)
        .await
        .map_err(db("counting the requests of the hour"))?;
        if made >= PER_HOUR {
            let mut e = ApiError::new(
                ErrorCode::RateLimited,
                "too many requests for this account, try again in an hour",
            );
            e.retry_after_s = Some(3600);
            return Err(e);
        }
        Ok(())
    }

    /// The user's name, as sign in compares it (whatever the case).
    pub(crate) async fn username(&self, user: Id) -> Result<String, ApiError> {
        sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(user.as_i64())
            .fetch_optional(&self.inner.pool)
            .await
            .map_err(db("reading the username"))?
            .ok_or_else(|| ApiError::new(ErrorCode::Unauthenticated, "sign in first"))
    }

    /// Marks the user pending deletion and returns the date of the purge: the first one promised,
    /// when a request was made before (a retry never moves it). `password` is the step up when
    /// the session has none from a passkey.
    pub(crate) async fn schedule_deletion(
        &self,
        user: &CurrentUser,
        password: Option<&str>,
    ) -> Result<Timestamp, ApiError> {
        let inner = &self.inner;
        let accounts = &inner.accounts;
        // Before a password is checked: a refused request costs no hashing.
        let mut conn = inner
            .pool
            .acquire()
            .await
            .map_err(db("scheduling a deletion"))?;
        self.within_hourly_limit(&mut conn, user.user_id, "deletion.scheduled")
            .await?;
        drop(conn);
        let step_up = accounts.step_up_checked(user, password).await?;
        let due = Timestamp::now_utc() + time::Duration::days(i64::from(inner.grace_days));
        let mut tx = inner
            .pool
            .begin()
            .await
            .map_err(db("scheduling a deletion"))?;
        accounts
            .lock_for_step_up_write(&mut tx, user, &step_up)
            .await?;
        // Again under the user's row, so requests made at once cannot all pass the first read.
        self.within_hourly_limit(&mut tx, user.user_id, "deletion.scheduled")
            .await?;
        match accounts
            .mark_pending_deletion(&mut tx, user.user_id, due)
            .await
        {
            Ok(()) => {}
            Err(sqlx::Error::RowNotFound) => {
                return Err(ApiError::new(ErrorCode::Unauthenticated, "sign in first"));
            }
            Err(e) => return Err(db("scheduling a deletion")(e)),
        }
        // The user is hidden from the others at once (PRD R49): no device of another member
        // lists or is told about the user's open adds. The reconcile makes them again after a
        // restore.
        inner
            .chat
            .drop_unclaimed_adds(&mut tx, user.user_id)
            .await
            .map_err(db("dropping the open pending adds"))?;
        // The archives already made lose their links with the request, rows and files: a ready
        // export of a hidden account is served to no one.
        let archives = release_ready(&mut tx, user.user_id)
            .await
            .map_err(db("ending the ready exports"))?;
        let promised: Timestamp =
            sqlx::query_scalar("SELECT deletion_due_at FROM users WHERE id = $1")
                .bind(user.user_id.as_i64())
                .fetch_one(&mut *tx)
                .await
                .map_err(db("reading the date"))?;
        inner
            .audit(
                &mut tx,
                Some(user.user_id),
                "deletion.scheduled",
                user.user_id,
                json!({ "purge_at": rfc3339(promised) }),
            )
            .await
            .map_err(db("writing the audit row"))?;
        tx.commit().await.map_err(db("scheduling a deletion"))?;
        // Their files go now, not after the hour of `blob.gc`, which stays the net.
        remove_archives(inner, &archives).await;
        Ok(promised)
    }

    /// Cancels a deletion whose date lies ahead and answers the `Me` of the user. A user with
    /// no deletion pending, and one whose date has passed (the purge job may be running), are
    /// the same 404.
    pub(crate) async fn restore(
        &self,
        user: &CurrentUser,
        limiter: &RateLimiter,
    ) -> Result<Value, ApiError> {
        let inner = &self.inner;
        let mut tx = inner.pool.begin().await.map_err(db("restoring"))?;
        let locked: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
                .bind(user.user_id.as_i64())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db("locking the user"))?;
        if locked.is_none() {
            return Err(not_found());
        }
        self.within_hourly_limit(&mut tx, user.user_id, "deletion.cancelled")
            .await?;
        let ahead: Option<bool> = sqlx::query_scalar(
            "SELECT deletion_due_at > clock_timestamp() FROM users WHERE id = $1",
        )
        .bind(user.user_id.as_i64())
        .fetch_one(&mut *tx)
        .await
        .map_err(db("reading the date"))?;
        if ahead != Some(true) {
            return Err(not_found());
        }
        match inner
            .accounts
            .clear_pending_deletion(&mut tx, user.user_id)
            .await
        {
            Ok(()) => {}
            Err(sqlx::Error::RowNotFound) => return Err(not_found()),
            Err(e) => return Err(db("restoring")(e)),
        }
        // The exports the request ended no longer count for the day (Revision 79).
        forget_released(&mut tx, user.user_id)
            .await
            .map_err(db("forgetting the exports the request ended"))?;
        inner
            .audit(
                &mut tx,
                Some(user.user_id),
                "deletion.cancelled",
                user.user_id,
                json!({}),
            )
            .await
            .map_err(db("writing the audit row"))?;
        tx.commit().await.map_err(db("restoring"))?;
        // The hourly rule spent by an export the request refused or ended is given back, for this
        // person only. The day rule still stops a second export from a row that counts.
        limiter.forget(RateAction::Export, &RateKey::User(user.user_id));
        self.me(user.user_id).await
    }

    /// The `Me` of DESIGN 4.4.2, from what sn-accounts exports about the user (its own builder
    /// is private to it). `security_events_since_last_seen` is 0: the session that restores has
    /// just been opened and has seen nothing before, which is what the field says then.
    async fn me(&self, user: Id) -> Result<Value, ApiError> {
        let inner = &self.inner;
        let export = inner
            .accounts
            .export_user(user)
            .await
            .map_err(|e| match e {
                sqlx::Error::RowNotFound => not_found(),
                e => db("reading the user")(e),
            })?;
        let minor = inner
            .accounts
            .is_minor(user)
            .await
            .map_err(db("reading the age"))?;
        Ok(json!({
            "user": {
                "id": pick(&export, "/profile/id"),
                "username": pick(&export, "/profile/username"),
                "display_name": pick(&export, "/profile/display_name"),
                "avatar": pick(&export, "/profile/avatar"),
                "is_private": pick(&export, "/profile/settings/is_private"),
            },
            "role": pick(&export, "/profile/role"),
            "is_minor": minor,
            "settings": pick(&export, "/profile/settings"),
            "bio": pick(&export, "/profile/bio"),
            "pending_deletion_at": pick(&export, "/profile/deletion_due_at"),
            "has_password": pick(&export, "/password/set"),
            "security_events_since_last_seen": 0,
        }))
    }
}
