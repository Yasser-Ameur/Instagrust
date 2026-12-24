//! The lock every transaction that purges a user's data takes first.

use sqlx::PgConnection;

/// The first key of the two key advisory lock the purges share; the second is 0. The single key
/// locks of the repo and the other two key locks (7002 to 7009) never take this class.
const PURGE_LOCK_CLASS: i32 = 7010;

/// Takes the purge lock for the rest of the transaction: one purge transaction at a time, across
/// every crate (`Accounts`, `Social`, `Graph`, `Safety`, `Devices`, `Chat` and `Media`).
///
/// Each crate deletes the rows of the user in an order of its own, and the delete of the `users`
/// row cascades to the rest in the order of the foreign keys, so two purges of users who follow,
/// block, like or note each other can hold the rows of each other's in opposite orders. Keeping
/// the order of every table in step across seven crates keeps missing a table; one lock makes
/// the cycle between two purges impossible. Purges are rare background work, run one user at a
/// time, so waiting for each other costs nothing a reader would see. The lock sits before the
/// user's `users` row, and no transaction takes it while holding a row another purge needs. The
/// ordered row locks of a purge stay for the writers that take no purge lock and no `users` row
/// first (a comment delete, `note.expire`).
pub async fn lock_purges(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, 0)")
        .bind(PURGE_LOCK_CLASS)
        .execute(conn)
        .await?;
    Ok(())
}
