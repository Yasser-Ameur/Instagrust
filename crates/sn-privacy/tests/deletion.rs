#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Deletion with a grace period (DESIGN 4.2.16, 4.4.3, 6.2): the step up it needs, what it
//! changes at once, and the restore that undoes it until the grace ends.

mod support;

use serde_json::json;
use support::*;

fn delete_body(user: &User) -> serde_json::Value {
    json!({"confirm_username": user.name, "password": null})
}

async fn state_of(w: &World, user: &User) -> (i64, bool) {
    let row: (i16, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT state, deletion_due_at IS NOT NULL FROM users WHERE id = {}",
        user.id
    )))
    .fetch_one(&w.db.owner)
    .await
    .unwrap();
    (i64::from(row.0), row.1)
}

#[tokio::test]
async fn step_up_required() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    // A fresh session alone never counts as a step up.
    let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "step_up_required");
    assert_eq!(state_of(&w, &ana).await, (0, false), "nothing changed");
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM sessions WHERE user_id = {} AND ended_at IS NULL",
                ana.id
            )
        )
        .await,
        1,
        "the session lives"
    );
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action LIKE 'deletion.%'"
        )
        .await,
        0
    );
    // A wrong password is a 401 and changes nothing either.
    let wrong = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ana", "password": "not the password"})),
        &ana,
    )
    .await;
    assert!(
        matches!(wrong.status, 401 | 403),
        "{} {}",
        wrong.status,
        wrong.body
    );
    assert_eq!(state_of(&w, &ana).await, (0, false));
    // No session at all.
    let none = call_as(&w.router, "DELETE", "/me", Some(delete_body(&ana)), None).await;
    assert_eq!(none.status, 401);
    // A session stepped up by a passkey is let through.
    step_up(&w, &ana).await;
    let ok = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana).await;
    assert_eq!(ok.status, 202, "{}", ok.body);
}

#[tokio::test]
async fn the_username_must_be_confirmed_and_the_body_is_checked() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    step_up(&w, &ana).await;
    for body in [
        json!({"confirm_username": "bob", "password": null}),
        json!({"confirm_username": "", "password": null}),
        json!({"confirm_username": "ana ", "password": null}),
    ] {
        let r = call(&w, "DELETE", "/me", Some(body), &ana).await;
        assert_eq!(r.status, 422, "{}", r.body);
        assert_eq!(r.code(), "validation_failed");
    }
    for body in [
        json!({"password": null}),
        json!({"confirm_username": "ana", "password": null, "extra": 1}),
        json!({"confirm_username": 7, "password": null}),
    ] {
        let r = call(&w, "DELETE", "/me", Some(body), &ana).await;
        assert_eq!(r.status, 400, "{}", r.body);
    }
    let no_body = call_as(&w.router, "DELETE", "/me", None, Some(&ana.sid)).await;
    assert!(matches!(no_body.status, 400 | 415), "{}", no_body.status);
    assert_eq!(
        state_of(&w, &ana).await,
        (0, false),
        "no refusal changed the user"
    );
    // The name is matched as sign in matches it, whatever the case.
    let ok = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ANA", "password": null})),
        &ana,
    )
    .await;
    assert_eq!(ok.status, 202, "{}", ok.body);
}

#[tokio::test]
async fn delete_hides_immediately() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let seen = w
        .graph
        .visible_authors(Some(bob.id()), &[ana.id()])
        .await
        .unwrap();
    assert_eq!(
        seen.len(),
        1,
        "another user sees the account before the request"
    );
    let other_session = session(&w, ana.id).await;
    step_up(&w, &ana).await;
    let before = time::OffsetDateTime::now_utc();
    let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let purge_at = time::OffsetDateTime::parse(
        r.body["purge_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let grace = purge_at - before;
    assert!(
        grace > time::Duration::days(30) - time::Duration::minutes(1)
            && grace < time::Duration::days(30) + time::Duration::minutes(1),
        "{grace}"
    );
    // The cookie is cleared in the answer.
    let cookie = r.headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(
        cookie.starts_with("sid=;") || cookie.contains("Max-Age=0"),
        "{cookie}"
    );
    // The state, the due time and the audit row are there.
    assert_eq!(state_of(&w, &ana).await, (2, true));
    assert_eq!(
        scalar(&w, &format!("SELECT count(*) FROM audit_log WHERE action = 'deletion.scheduled' AND object_id = {}", ana.id)).await,
        1
    );
    // Every session is over, the one that asked included, and the other one too.
    for sid in [&ana.sid, &other_session.0] {
        assert!(
            w.accounts.authenticate(sid).await.unwrap().is_none(),
            "a session survived"
        );
        let me = call_as(&w.router, "GET", "/me", None, Some(sid)).await;
        assert_eq!(me.status, 401);
    }
    // Signing in again reaches only the three routes of the pending deletion allowlist.
    let (again, _) = session(&w, ana.id).await;
    step_up(
        &w,
        &User {
            sid: again.clone(),
            session_id: scalar(
                &w,
                &format!("SELECT max(id) FROM sessions WHERE user_id = {}", ana.id),
            )
            .await,
            ..ana.clone()
        },
    )
    .await;
    let me = call_as(&w.router, "GET", "/me", None, Some(&again)).await;
    assert_eq!(me.status, 200, "{}", me.body);
    assert!(me.body["pending_deletion_at"].is_string());
    let export = call_as(
        &w.router,
        "POST",
        "/me/export",
        Some(json!({})),
        Some(&again),
    )
    .await;
    assert_eq!(
        export.status, 403,
        "a pending user starts no export: {}",
        export.body
    );
    // A second request never moves the date the first one promised.
    let due: i64 = scalar(
        &w,
        &format!(
            "SELECT extract(epoch FROM deletion_due_at)::bigint FROM users WHERE id = {}",
            ana.id
        ),
    )
    .await;
    let second = call_as(
        &w.router,
        "DELETE",
        "/me",
        Some(delete_body(&ana)),
        Some(&again),
    )
    .await;
    assert_eq!(
        second.status, 403,
        "the session layer allows three routes only"
    );
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT extract(epoch FROM deletion_due_at)::bigint FROM users WHERE id = {}",
                ana.id
            )
        )
        .await,
        due
    );
    // Others do not see the user any more, in the rule every read of posts goes through.
    let seen = w
        .graph
        .visible_authors(Some(bob.id()), &[ana.id()])
        .await
        .unwrap();
    assert!(seen.is_empty(), "{seen:?}");
}

#[tokio::test]
async fn restore_within_grace() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    // Not pending: nothing to restore.
    let nothing = call(&w, "POST", "/me/restore", Some(json!({})), &ana).await;
    assert_eq!(nothing.status, 404, "{}", nothing.body);
    step_up(&w, &ana).await;
    assert_eq!(
        call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana)
            .await
            .status,
        202
    );
    let (sid, _) = session(&w, ana.id).await;
    let r = call_as(
        &w.router,
        "POST",
        "/me/restore",
        Some(json!({})),
        Some(&sid),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["user"]["username"], "ana");
    assert!(r.body["pending_deletion_at"].is_null());
    assert_eq!(r.body["role"], "user");
    assert_eq!(state_of(&w, &ana).await, (0, false));
    assert_eq!(
        scalar(&w, &format!("SELECT count(*) FROM audit_log WHERE action = 'deletion.cancelled' AND object_id = {}", ana.id)).await,
        1
    );
    // The session that restored goes on, and the purge job finds nothing to do.
    let me = call_as(&w.router, "GET", "/me", None, Some(&sid)).await;
    assert_eq!(me.status, 200);
    exec(&w, "UPDATE users SET deletion_due_at = NULL").await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM users WHERE id = {}", ana.id)
        )
        .await,
        1
    );
    // A second restore has nothing to restore.
    let twice = call_as(
        &w.router,
        "POST",
        "/me/restore",
        Some(json!({})),
        Some(&sid),
    )
    .await;
    assert_eq!(twice.status, 404);
}

#[tokio::test]
async fn a_restore_after_the_grace_is_refused_and_the_purge_wins() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    step_up(&w, &ana).await;
    assert_eq!(
        call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana)
            .await
            .status,
        202
    );
    let (sid, _) = session(&w, ana.id).await;
    // The 30 days pass.
    exec(
        &w,
        &format!(
            "UPDATE users SET deletion_due_at = now() - interval '1 minute' WHERE id = {}",
            ana.id
        ),
    )
    .await;
    // The purge has not run yet, but the date has passed: the restore is refused with the same
    // 404 as for a user who is not pending, so no one learns how far the purge has got.
    let late = call_as(
        &w.router,
        "POST",
        "/me/restore",
        Some(json!({})),
        Some(&sid),
    )
    .await;
    assert_eq!(late.status, 404, "{}", late.body);
    assert_eq!(
        state_of(&w, &ana).await,
        (2, true),
        "the refused restore changed nothing"
    );
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'deletion.cancelled'"
        )
        .await,
        0
    );
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM users WHERE id = {}", ana.id)
        )
        .await,
        0
    );
}

#[tokio::test]
async fn a_restore_racing_the_purge_has_one_winner() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    for round in 0..6 {
        let ana = seed(&w, &format!("ana{round}")).await;
        step_up(&w, &ana).await;
        assert_eq!(
            call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana)
                .await
                .status,
            202
        );
        let (sid, _) = session(&w, ana.id).await;
        // Due in a few milliseconds: the restore and the purge meet around the date.
        exec(
            &w,
            &format!("UPDATE users SET deletion_due_at = now() + interval '{} milliseconds' WHERE id = {}", 5 + round * 7, ana.id),
        )
        .await;
        let router = w.router.clone();
        let restore = tokio::spawn(async move {
            call_as(&router, "POST", "/me/restore", Some(json!({})), Some(&sid)).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(5 + round * 7)).await;
        let purge = run_job(&w, "user.purge", json!({})).await;
        assert!(purge.is_ok());
        let restored = restore.await.unwrap();
        let alive = scalar(
            &w,
            &format!("SELECT count(*) FROM users WHERE id = {}", ana.id),
        )
        .await;
        match restored.status {
            200 => assert_eq!(alive, 1, "a restored user was purged"),
            404 => {
                // Refused: the purge job takes the user at once or at its next run.
                run_job(&w, "user.purge", json!({})).await.unwrap();
                assert_eq!(
                    scalar(
                        &w,
                        &format!("SELECT count(*) FROM users WHERE id = {}", ana.id)
                    )
                    .await,
                    0,
                    "a refused restore left a user alive"
                );
            }
            other => panic!("restore answered {other}: {}", restored.body),
        }
    }
}

/// A step up that lapses after the handler's first check and before its transaction ends the
/// request: the transaction asks again under the user row lock. The row is held by another
/// connection while the request runs, so the request waits at its lock; the step up is taken
/// away under that lock, then the lock is released.
#[tokio::test]
async fn a_step_up_that_lapses_before_the_deletion_transaction_stops_it() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    step_up(&w, &ana).await;
    let mut holder = w.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(ana.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let ask = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana);
    let lapse = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query("UPDATE sessions SET stepped_up_at = NULL WHERE id = $1")
            .bind(ana.session_id)
            .execute(&mut *holder)
            .await
            .unwrap();
        holder.commit().await.unwrap();
    };
    let (r, ()) = tokio::join!(ask, lapse);
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(
        state_of(&w, &ana).await,
        (0, false),
        "nothing was scheduled"
    );
}

/// The deletion request drops the pending adds of the user's devices that nobody holds, so no
/// device of another member is told about them or lists them: they come back through the chat
/// reconcile after a restore. An add a member device holds is mid commit and stays.
#[tokio::test]
async fn a_deletion_request_drops_the_unclaimed_pending_adds_of_the_user() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let key = |n: i64| format!("\\x{n:064x}");
    let (da, db_) = (
        w.seeds.next_id().unwrap().as_i64(),
        w.seeds.next_id().unwrap().as_i64(),
    );
    let (open, held) = (
        w.seeds.next_id().unwrap().as_i64(),
        w.seeds.next_id().unwrap().as_i64(),
    );
    exec(
        &w,
        &format!(
            "INSERT INTO devices (id, user_id, name, signature_key) VALUES \
               ({da}, {a}, 'a', '{ka}'), ({db_}, {b}, 'b', '{kb}'); \
             INSERT INTO conversations (id, group_id, is_direct, admin_user_id, created_by) VALUES \
               ({open}, '{go}', false, {b}, {b}), ({held}, '{gh}', false, {b}, {b}); \
             INSERT INTO conversation_members (conversation_id, user_id, state, added_by) VALUES \
               ({open}, {a}, 1, {b}), ({open}, {b}, 1, {b}), ({held}, {a}, 1, {b}), ({held}, {b}, 1, {b}); \
             INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) VALUES \
               ({open}, {db_}, 1), ({held}, {db_}, 1); \
             INSERT INTO pending_device_adds (conversation_id, device_id) VALUES ({open}, {da}); \
             INSERT INTO pending_device_adds (conversation_id, device_id, claimed_by, claimed_until) \
               VALUES ({held}, {da}, {db_}, now() + interval '10 minutes')",
            a = ana.id,
            b = bob.id,
            ka = key(da),
            kb = key(db_),
            go = key(open),
            gh = key(held),
        ),
    )
    .await;
    step_up(&w, &ana).await;
    let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &ana).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let adds: Vec<(i64,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT conversation_id FROM pending_device_adds WHERE device_id = {da} \
         ORDER BY conversation_id"
    )))
    .fetch_all(&w.db.owner)
    .await
    .unwrap();
    assert_eq!(adds, [(held,)], "only the add a member device holds stays");
}

/// A deletion request and a restore are each allowed 3 an hour per account: the loop of
/// delete, restore, delete builds nothing more than a few rows, and the fourth of either is
/// answered 429 before a password is checked.
#[tokio::test]
async fn a_deletion_request_and_a_restore_are_limited_to_three_an_hour() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let mut session_now = ana.clone();
    for round in 0..3 {
        step_up(&w, &session_now).await;
        let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &session_now).await;
        assert_eq!(r.status, 202, "request {round}: {}", r.body);
        let (sid, session_id) = session(&w, ana.id).await;
        session_now = User {
            sid: sid.clone(),
            session_id,
            ..ana.clone()
        };
        let r = call_as(
            &w.router,
            "POST",
            "/me/restore",
            Some(json!({})),
            Some(&sid),
        )
        .await;
        assert_eq!(r.status, 200, "restore {round}: {}", r.body);
    }
    step_up(&w, &session_now).await;
    let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &session_now).await;
    assert_eq!(r.status, 429, "the fourth request: {}", r.body);
    assert_eq!(
        state_of(&w, &ana).await,
        (0, false),
        "nothing was scheduled"
    );
    // The restore has its own count: three restores were made, so a fourth is refused whatever
    // the state, here after a deletion the rule allows because its own count is lower.
    exec(
        &w,
        &format!(
            "DELETE FROM audit_log WHERE action = 'deletion.scheduled' AND object_id = {}",
            ana.id
        ),
    )
    .await;
    let r = call(&w, "DELETE", "/me", Some(delete_body(&ana)), &session_now).await;
    assert_eq!(r.status, 202, "{}", r.body);
    let (sid, _) = session(&w, ana.id).await;
    let r = call_as(
        &w.router,
        "POST",
        "/me/restore",
        Some(json!({})),
        Some(&sid),
    )
    .await;
    assert_eq!(r.status, 429, "the fourth restore: {}", r.body);
}

/// The privacy notice says erasure usually comes within an hour of the grace ending. One run of the purge
/// job must therefore finish a backlog of any size, not stop at a count and leave the rest for
/// the next hourly scan: 205 users are due, more than the 200 a run once took.
#[tokio::test]
async fn one_purge_run_erases_a_backlog_larger_than_any_batch() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    for i in 0..205 {
        seed(&w, &format!("bulk{i}")).await;
    }
    exec(
        &w,
        "UPDATE users SET state = 2, deletion_due_at = now() - interval '1 minute' \
         WHERE username LIKE 'bulk%'",
    )
    .await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM users WHERE username LIKE 'bulk%'").await,
        0,
        "users left after one run"
    );
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'deletion.purged'"
        )
        .await,
        205
    );
}

/// Seeds a user whose date of deletion has passed.
async fn seed_due(w: &World, name: &str) -> User {
    let user = seed(w, name).await;
    exec(
        w,
        &format!(
            "UPDATE users SET state = 2, deletion_due_at = now() - interval '1 minute' \
             WHERE id = {}",
            user.id
        ),
    )
    .await;
    user
}

async fn count_users(w: &World, id: i64) -> i64 {
    scalar(w, &format!("SELECT count(*) FROM users WHERE id = {id}")).await
}

async fn count_purged_rows(w: &World, id: i64) -> i64 {
    scalar(
        w,
        &format!(
            "SELECT count(*) FROM audit_log \
             WHERE action = 'deletion.purged' AND object_id = {id}"
        ),
    )
    .await
}

#[tokio::test]
async fn a_user_whose_purge_fails_does_not_stop_the_ones_after_them() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let stuck = seed_due(&w, "stuck").await;
    let later = seed_due(&w, "later").await;
    exec(
        &w,
        &format!(
            "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'refused'; END $$; \
             CREATE TRIGGER refuse BEFORE DELETE ON users FOR EACH ROW \
             WHEN (OLD.id = {}) EXECUTE FUNCTION refuse()",
            stuck.id
        ),
    )
    .await;
    assert!(run_job(&w, "user.purge", json!({})).await.is_err());
    assert_eq!(count_users(&w, stuck.id).await, 1);
    assert_eq!(count_users(&w, later.id).await, 0);
    assert_eq!(count_purged_rows(&w, later.id).await, 1);
}

/// A user below the id the scan has reached becomes due while it runs: the run purges them too.
/// The trigger makes them due as the audit row of the other user is appended.
#[tokio::test]
async fn a_user_who_becomes_due_during_a_run_is_purged_by_it() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let early = seed(&w, "early").await;
    let due = seed_due(&w, "due").await;
    exec(
        &w,
        &format!(
            "CREATE FUNCTION ripen() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER AS \
             $$ BEGIN UPDATE users SET state = 2, deletion_due_at = clock_timestamp() \
             WHERE id = {}; RETURN NEW; END $$; \
             CREATE TRIGGER ripen AFTER INSERT ON audit_log FOR EACH ROW \
             WHEN (NEW.action = 'deletion.purged' AND NEW.object_id = {}) \
             EXECUTE FUNCTION ripen()",
            early.id, due.id
        ),
    )
    .await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(count_users(&w, due.id).await, 0);
    assert_eq!(count_users(&w, early.id).await, 0, "the user due mid run");
}

/// A run that lost its lease can finish a user another run has finished: `deletion.purged` is
/// written once. The trigger writes the row first, as the other run would have.
#[tokio::test]
async fn deletion_purged_is_not_written_twice() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed_due(&w, "ana").await;
    exec(
        &w,
        &format!(
            "CREATE FUNCTION first_writer() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER AS \
             $$ BEGIN INSERT INTO audit_log (id, action, object_type, object_id, detail, \
             prev_hash, hash) VALUES (1, 'deletion.purged', 'user', OLD.id, '{{}}', \
             '\\x00', '\\x00'); RETURN OLD; END $$; \
             CREATE TRIGGER first_writer AFTER DELETE ON users FOR EACH ROW \
             WHEN (OLD.id = {}) EXECUTE FUNCTION first_writer()",
            ana.id
        ),
    )
    .await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(count_users(&w, ana.id).await, 0);
    assert_eq!(count_purged_rows(&w, ana.id).await, 1);
}
