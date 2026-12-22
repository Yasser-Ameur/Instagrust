#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The account lifecycle hooks: suspension, the pending deletion mark and its clearing, the
//! purge and the export (DESIGN 4.2.5, 6.2), the end reasons of sessions (DESIGN 4.2.11), and
//! the sign in paths racing a suspension or a purge.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sn_accounts::{SessionEnd, UserState};
use sn_core::Id;
use sn_db::db_or_skip;

use common::*;

const LOGIN: &str = "/api/v1/auth/login/password";
const RECOVER: &str = "/api/v1/auth/recover";
const PASSWORD_ROUTE: &str = "/api/v1/me/password";
const CODES: &str = "/api/v1/me/recovery-codes";
const ME: &str = "/api/v1/me";
const NEW_PASSWORD: &str = "a brand new long password";

/// Signs `username` up from its own address; the session token and the recovery codes.
async fn signup_codes(app: &App, username: &str, n: u32) -> (String, Vec<String>) {
    let resp = send(
        &app.router,
        from(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&signup_body(username, ADULT_MONTH)),
            None,
            peer(70_000 + n),
        ),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let codes = resp.body["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    (resp.sid().unwrap(), codes)
}

fn login_req(username: &str, password: &str) -> axum::http::Request<axum::body::Body> {
    request(
        "POST",
        LOGIN,
        Some(&json!({ "username": username, "password": password })),
        None,
    )
}

async fn login(app: &App, username: &str, password: &str) -> Resp {
    send(&app.router, login_req(username, password)).await
}

fn recover_req(username: &str, code: &str) -> axum::http::Request<axum::body::Body> {
    request(
        "POST",
        RECOVER,
        Some(&json!({ "username": username, "recovery_code": code, "new_password": NEW_PASSWORD })),
        None,
    )
}

async fn me_status(app: &App, sid: &str) -> u16 {
    send(&app.router, request("GET", ME, None, Some(sid)))
        .await
        .status
}

/// Sessions of the user that are still live, or still carry a step up mark.
async fn live_or_stepped(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM sessions WHERE user_id = $1 \
         AND (ended_at IS NULL OR stepped_up_at IS NOT NULL)",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

async fn state_and_due(app: &App, uid: i64) -> (i16, Option<sn_core::Timestamp>) {
    sqlx::query_as("SELECT state, deletion_due_at FROM users WHERE id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

async fn session_id_of(app: &App, sid: &str) -> Id {
    let id: i64 = sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = $1")
        .bind(sha256(sid.as_bytes()))
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    Id::from_i64(id)
}

async fn suspend(app: &App, uid: i64) {
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .suspend(&mut tx, Id::from_i64(uid))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn mark_pending(app: &App, uid: i64, due: sn_core::Timestamp) {
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .mark_pending_deletion(&mut tx, Id::from_i64(uid), due)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn clear_pending(app: &App, uid: i64) -> Result<(), sqlx::Error> {
    let mut tx = app.db.app.begin().await.unwrap();
    let out = app
        .accounts
        .clear_pending_deletion(&mut tx, Id::from_i64(uid))
        .await;
    tx.commit().await.unwrap();
    out
}

/// A time with microsecond precision, as PostgreSQL keeps it.
fn days_ahead(days: i64) -> sn_core::Timestamp {
    let now = time::OffsetDateTime::now_utc();
    let micros = now.unix_timestamp_nanos() / 1000 * 1000;
    time::OffsetDateTime::from_unix_timestamp_nanos(micros).unwrap() + time::Duration::days(days)
}

/// Waits until at least `n` backends of this test's database wait on a lock.
async fn wait_for_waiters(app: &App, n: i64) {
    for _ in 0..4000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT pid) FROM pg_locks WHERE NOT granted \
             AND pid IN (SELECT pid FROM pg_stat_activity WHERE datname = current_database())",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("fewer than {n} statements waited on a lock");
}

fn is_row_not_found(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::RowNotFound)
}

#[tokio::test]
async fn suspend_ends_sessions() {
    let app = app(db_or_skip!());
    let (first, codes) = signup_codes(&app, "suspended_1", 1).await;
    let second = login(&app, "suspended_1", PASSWORD).await.sid().unwrap();
    let bystander = signup(&app, "bystander_1").await;
    let uid = user_id(&app, "suspended_1").await;
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE user_id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();

    suspend(&app, uid).await;

    assert_eq!(state_and_due(&app, uid).await.0, 1);
    for sid in [&first, &second] {
        assert_eq!(me_status(&app, sid).await, 401);
        assert!(app.accounts.authenticate(sid).await.unwrap().is_none());
    }
    assert_eq!(
        live_or_stepped(&app, uid).await,
        0,
        "no live session, no step up"
    );
    assert_eq!(me_status(&app, &bystander).await, 200, "others untouched");

    // Each sign in path: the refusal only after the secret verified, the same 401 otherwise.
    let resp = login(&app, "suspended_1", PASSWORD).await;
    assert_eq!(
        (resp.status, resp.code()),
        (403, "forbidden"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
    let resp = login(&app, "suspended_1", "not the password at all").await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    let resp = send(&app.router, recover_req("suspended_1", &codes[0])).await;
    assert_eq!(
        (resp.status, resp.code()),
        (403, "forbidden"),
        "{}",
        resp.body
    );
    let resp = send(&app.router, recover_req("suspended_1", "AAAA-BBBB-CCCC")).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    let unused: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM recovery_codes WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(unused, 10, "a refused recovery keeps its code");
    assert_eq!(
        live_or_stepped(&app, uid).await,
        0,
        "no sign in made a session"
    );

    // Idempotent, and an unknown user is RowNotFound.
    suspend(&app, uid).await;
    let mut tx = app.db.app.begin().await.unwrap();
    let err = app
        .accounts
        .suspend(&mut tx, Id::from_i64(4242))
        .await
        .unwrap_err();
    assert!(is_row_not_found(&err), "{err:?}");
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn pending_deletion_signs_out_keeps_the_due_time_and_is_cleared() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "leaving_1").await;
    let uid = user_id(&app, "leaving_1").await;
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE user_id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let due = days_ahead(30);

    mark_pending(&app, uid, due).await;

    assert_eq!(state_and_due(&app, uid).await, (2, Some(due)));
    assert_eq!(me_status(&app, &sid).await, 401, "signed out at once");
    assert_eq!(live_or_stepped(&app, uid).await, 0);

    // A second mark keeps the first due time: a retried request never moves the purge.
    mark_pending(&app, uid, days_ahead(60)).await;
    assert_eq!(state_and_due(&app, uid).await, (2, Some(due)));

    // Signing in still works, to restore; the session layer allows only its list.
    let resp = login(&app, "leaving_1", PASSWORD).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert!(resp.body["me"]["pending_deletion_at"].is_string());
    let restoring = resp.sid().unwrap();
    let (user, _) = app
        .accounts
        .authenticate(&restoring)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user.state, UserState::PendingDeletion);
    let patch = json!({ "bio": "still here" });
    let resp = send(
        &app.router,
        request("PATCH", ME, Some(&patch), Some(&restoring)),
    )
    .await;
    assert_eq!((resp.status, resp.code()), (403, "forbidden"));
    assert_eq!(
        state_and_due(&app, uid).await.0,
        2,
        "a sign in cancels nothing"
    );

    clear_pending(&app, uid).await.unwrap();
    assert_eq!(state_and_due(&app, uid).await, (0, None));
    let resp = send(
        &app.router,
        request("PATCH", ME, Some(&patch), Some(&restoring)),
    )
    .await;
    assert_eq!(
        resp.status, 200,
        "the restoring session goes on: {}",
        resp.body
    );
    assert!(is_row_not_found(
        &clear_pending(&app, uid).await.unwrap_err()
    ));
    assert!(is_row_not_found(
        &clear_pending(&app, 4242).await.unwrap_err()
    ));
    let mut tx = app.db.app.begin().await.unwrap();
    let err = app
        .accounts
        .mark_pending_deletion(&mut tx, Id::from_i64(4242), due)
        .await
        .unwrap_err();
    assert!(is_row_not_found(&err), "{err:?}");
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn a_deletion_mark_never_lifts_a_suspension() {
    let app = app(db_or_skip!());
    signup(&app, "both_1").await;
    let uid = user_id(&app, "both_1").await;
    suspend(&app, uid).await;
    let due = days_ahead(30);
    mark_pending(&app, uid, due).await;
    assert_eq!(state_and_due(&app, uid).await, (1, Some(due)));
    let resp = login(&app, "both_1", PASSWORD).await;
    assert_eq!((resp.status, resp.code()), (403, "forbidden"));
    clear_pending(&app, uid).await.unwrap();
    assert_eq!(state_and_due(&app, uid).await, (1, None));
}

/// Rows of `uid` in every table this crate owns.
async fn rows_of(app: &App, uid: i64) -> BTreeMap<&'static str, i64> {
    let mut out = BTreeMap::new();
    for (table, column) in [
        ("users", "id"),
        ("sessions", "user_id"),
        ("passkeys", "user_id"),
        ("recovery_codes", "user_id"),
        ("password_credentials", "user_id"),
        ("identities", "user_id"),
        ("invite_codes", "used_by"),
    ] {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE {column} = $1"
        )))
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        out.insert(table, n);
    }
    out
}

async fn audit_rows_about(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE object_id = $1 OR actor_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// A passkey row and a used invite for `uid`, written directly: the purge must find them.
async fn give_passkey_and_invite(app: &App, uid: i64, marker: u8) {
    sqlx::query(
        "INSERT INTO passkeys (credential_id, user_id, passkey, name) \
         VALUES ($1, $2, '{\"secret\":\"PASSKEY-PRIVATE-MATERIAL\"}', 'Laptop')",
    )
    .bind(vec![marker; 16])
    .bind(uid)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("INSERT INTO invite_codes (code_hash, used_by, used_at) VALUES ($1, $2, now())")
        .bind(vec![marker; 32])
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

#[tokio::test]
async fn purge_user_idempotent() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "purged_1", 2).await;
    login(&app, "purged_1", PASSWORD).await.sid().unwrap();
    let keeper = signup(&app, "keeper_1").await;
    let uid = user_id(&app, "purged_1").await;
    let kid = user_id(&app, "keeper_1").await;
    give_passkey_and_invite(&app, uid, 1).await;
    give_passkey_and_invite(&app, kid, 2).await;
    let keeper_rows = rows_of(&app, kid).await;
    let audit_before = audit_rows_about(&app, uid).await;
    assert!(audit_before > 0);
    let invites = count(&app, "invite_codes").await;

    app.accounts.purge_user(Id::from_i64(uid)).await.unwrap();
    app.accounts.purge_user(Id::from_i64(uid)).await.unwrap();

    assert!(
        rows_of(&app, uid).await.values().all(|n| *n == 0),
        "{:?}",
        rows_of(&app, uid).await
    );
    assert_eq!(
        count(&app, "invite_codes").await,
        invites,
        "the invites stay, unlinked"
    );
    assert_eq!(
        audit_rows_about(&app, uid).await,
        audit_before,
        "the audit log keeps the numeric id (DESIGN 6.2)"
    );
    assert_eq!(
        rows_of(&app, kid).await,
        keeper_rows,
        "another user is untouched"
    );
    assert_eq!(me_status(&app, &sid).await, 401);
    assert_eq!(me_status(&app, &keeper).await, 200);
    assert!(app.accounts.authenticate(&sid).await.unwrap().is_none());
    // The name is free again.
    signup(&app, "purged_1").await;
    // An id that never existed purges as well.
    app.accounts.purge_user(Id::from_i64(4242)).await.unwrap();
}

fn keys(v: &Value) -> BTreeSet<String> {
    v.as_object()
        .unwrap_or_else(|| panic!("not an object: {v}"))
        .keys()
        .cloned()
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn export_user_shape() {
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "exported_1", 3).await;
    let second = login(&app, "exported_1", PASSWORD).await.sid().unwrap();
    signup(&app, "stranger_1").await;
    let uid = user_id(&app, "exported_1").await;
    give_passkey_and_invite(&app, uid, 3).await;
    let resp = send(
        &app.router,
        request(
            "POST",
            CODES,
            Some(&json!({ "password": PASSWORD })),
            Some(&sid),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let new_codes = resp.body["recovery_codes"].clone();

    let v = app.accounts.export_user(Id::from_i64(uid)).await.unwrap();

    assert_eq!(
        keys(&v),
        set(&[
            "identity",
            "passkeys",
            "password",
            "profile",
            "recovery_codes",
            "security_events",
            "sessions"
        ])
    );
    let profile = &v["profile"];
    assert_eq!(
        keys(profile),
        set(&[
            "id",
            "username",
            "display_name",
            "bio",
            "avatar",
            "created_at",
            "adult",
            "adult_from",
            "terms_version",
            "role",
            "state",
            "restricted",
            "deletion_due_at",
            "settings"
        ])
    );
    assert_eq!(profile["id"], json!(uid.to_string()));
    assert_eq!(profile["username"], "exported_1");
    assert_eq!(profile["state"], "active");
    assert_eq!(profile["role"], "user");
    // An adult is shown as one, with no date: the service keeps none.
    assert_eq!(profile["adult"], true);
    assert!(profile["adult_from"].is_null(), "{profile}");
    assert_eq!(
        keys(&profile["settings"]),
        set(&[
            "feed_mode_default",
            "reels_mode_default",
            "is_private",
            "show_activity",
            "hide_notes"
        ])
    );
    assert_eq!(keys(&v["password"]), set(&["set", "updated_at"]));
    assert_eq!(v["password"]["set"], true);
    let sessions = v["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    for s in sessions {
        assert_eq!(
            keys(s),
            set(&[
                "id",
                "created_at",
                "last_seen_at",
                "expires_at",
                "ended_at",
                "user_agent"
            ])
        );
    }
    let passkeys = v["passkeys"].as_array().unwrap();
    assert_eq!(passkeys.len(), 1);
    assert_eq!(
        keys(&passkeys[0]),
        set(&["credential_id", "name", "created_at", "last_used_at"])
    );
    assert_eq!(passkeys[0]["name"], "Laptop");
    assert_eq!(v["recovery_codes"], json!({ "total": 10, "unused": 10 }));
    assert_eq!(
        keys(&v["identity"]),
        set(&[
            "identity_key",
            "seq",
            "created_at",
            "reset_at",
            "rotation_due"
        ])
    );
    assert_eq!(v["identity"]["identity_key"], json!(b64(&[7u8; 32])));
    let events = v["security_events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["action"] == "auth.recovery_codes_regenerated" && e["at"].is_string()),
        "{events:?}"
    );
    for e in events {
        assert_eq!(keys(e), set(&["action", "at"]));
    }

    // No secret, and nothing of another user.
    let text = v.to_string();
    let phc: String = sqlx::query_scalar("SELECT phc FROM password_credentials WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    let mut secrets = vec![
        phc,
        sid.clone(),
        second.clone(),
        b64(&[9u8; 48]),
        b64(&[5u8; 16]),
        "PASSKEY-PRIVATE-MATERIAL".to_owned(),
        "stranger_1".to_owned(),
    ];
    secrets.extend(codes);
    secrets.extend(
        new_codes
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_owned()),
    );
    for token in [&sid, &second] {
        let hash = sha256(token.as_bytes());
        secrets.push(b64(&hash));
        secrets.push(hash.iter().map(|b| format!("{b:02x}")).collect());
    }
    for secret in &secrets {
        assert!(!text.contains(secret.as_str()), "the export holds {secret}");
    }

    let err = app
        .accounts
        .export_user(Id::from_i64(4242))
        .await
        .unwrap_err();
    assert!(is_row_not_found(&err), "{err:?}");
}

#[tokio::test]
async fn ended_sessions_name_the_reason_as_the_session_layer_decides() {
    let app = app(db_or_skip!());
    signup(&app, "reasons_1").await;
    let live = login(&app, "reasons_1", PASSWORD).await.sid().unwrap();
    let ended = login(&app, "reasons_1", PASSWORD).await.sid().unwrap();
    let expired = login(&app, "reasons_1", PASSWORD).await.sid().unwrap();
    let idle = login(&app, "reasons_1", PASSWORD).await.sid().unwrap();
    let pending = signup(&app, "reasons_2").await;
    let suspended = signup(&app, "reasons_3").await;
    let gone = signup(&app, "reasons_4").await;
    let ids: Vec<Id> = {
        let mut v = Vec::new();
        for sid in [&live, &ended, &expired, &idle, &pending, &suspended, &gone] {
            v.push(session_id_of(&app, sid).await);
        }
        v
    };
    let [
        _,
        s_ended,
        s_expired,
        s_idle,
        s_pending,
        s_suspended,
        s_gone,
    ] = ids.clone().try_into().unwrap();
    let never = Id::from_i64(4242);
    let owner = &app.db.owner;
    for (sql, id) in [
        (
            "UPDATE sessions SET ended_at = now() WHERE id = $1",
            s_ended,
        ),
        (
            "UPDATE sessions SET expires_at = now() - interval '1 second' WHERE id = $1",
            s_expired,
        ),
        (
            "UPDATE sessions SET last_seen_at = now() - interval '31 days' WHERE id = $1",
            s_idle,
        ),
        (
            "UPDATE users SET state = 2 WHERE id = (SELECT user_id FROM sessions WHERE id = $1)",
            s_pending,
        ),
        (
            "UPDATE users SET state = 1 WHERE id = (SELECT user_id FROM sessions WHERE id = $1)",
            s_suspended,
        ),
        ("DELETE FROM sessions WHERE id = $1", s_gone),
    ] {
        sqlx::query(sql)
            .bind(id.as_i64())
            .execute(owner)
            .await
            .unwrap();
    }

    let mut asked = ids.clone();
    asked.push(never);
    let answer: BTreeMap<Id, SessionEnd> = app
        .accounts
        .ended_sessions(&asked)
        .await
        .unwrap()
        .into_iter()
        .collect();
    let expected: BTreeMap<Id, SessionEnd> = [
        (s_ended, SessionEnd::Ended),
        (s_expired, SessionEnd::Ended),
        (s_idle, SessionEnd::Ended),
        (s_pending, SessionEnd::AccountPending),
        (s_suspended, SessionEnd::Ended),
        (s_gone, SessionEnd::Ended),
        (never, SessionEnd::Ended),
    ]
    .into_iter()
    .collect();
    assert_eq!(answer, expected);

    // The session layer decides the same: only the live session and the pending user's are let
    // in, the pending one marked so.
    for (sid, want) in [
        (&live, Some(UserState::Active)),
        (&ended, None),
        (&expired, None),
        (&idle, None),
        (&pending, Some(UserState::PendingDeletion)),
        (&suspended, None),
        (&gone, None),
    ] {
        let got = app
            .accounts
            .authenticate(sid)
            .await
            .unwrap()
            .map(|(u, _)| u.state);
        assert_eq!(got, want);
    }
    assert!(app.accounts.ended_sessions(&[]).await.unwrap().is_empty());

    // A pending user's ended session is AccountPending too, so the client goes to restore.
    sqlx::query("UPDATE sessions SET ended_at = now() WHERE id = $1")
        .bind(s_pending.as_i64())
        .execute(owner)
        .await
        .unwrap();
    assert_eq!(
        app.accounts.ended_sessions(&[s_pending]).await.unwrap(),
        vec![(s_pending, SessionEnd::AccountPending)]
    );
}

// Races. Each holds a lock so that the order is forced, then checks the outcome.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_login_waiting_on_a_suspension_answers_403_and_leaves_no_session() {
    let app = app(db_or_skip!());
    signup(&app, "racer_1").await;
    let uid = user_id(&app, "racer_1").await;
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .suspend(&mut tx, Id::from_i64(uid))
        .await
        .unwrap();
    let router = app.router.clone();
    let task = tokio::spawn(async move { send(&router, login_req("racer_1", PASSWORD)).await });
    wait_for_waiters(&app, 1).await;
    tx.commit().await.unwrap();
    let resp = task.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (403, "forbidden"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
    assert_eq!(live_or_stepped(&app, uid).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_login_waiting_behind_a_purge_answers_401() {
    let app = app(db_or_skip!());
    signup(&app, "racer_2").await;
    let uid = user_id(&app, "racer_2").await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let purge = tokio::spawn(async move { accounts.purge_user(Id::from_i64(uid)).await });
    wait_for_waiters(&app, 1).await;
    let router = app.router.clone();
    let login = tokio::spawn(async move { send(&router, login_req("racer_2", PASSWORD)).await });
    wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    purge.await.unwrap().unwrap();
    let resp = login.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert!(rows_of(&app, uid).await.values().all(|n| *n == 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recovery_waiting_behind_a_purge_answers_401() {
    let app = app(db_or_skip!());
    let (_, codes) = signup_codes(&app, "racer_3", 4).await;
    let uid = user_id(&app, "racer_3").await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let purge = tokio::spawn(async move { accounts.purge_user(Id::from_i64(uid)).await });
    wait_for_waiters(&app, 1).await;
    let router = app.router.clone();
    let code = codes[0].clone();
    let recover = tokio::spawn(async move { send(&router, recover_req("racer_3", &code)).await });
    wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    purge.await.unwrap().unwrap();
    let resp = recover.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert!(rows_of(&app, uid).await.values().all(|n| *n == 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_change_waiting_on_a_suspension_answers_401_and_changes_nothing() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "racer_4").await;
    let uid = user_id(&app, "racer_4").await;
    let phc = |app: &App| {
        let owner = app.db.owner.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT phc FROM password_credentials WHERE user_id = $1",
            )
            .bind(uid)
            .fetch_one(&owner)
            .await
            .unwrap()
        }
    };
    let before = phc(&app).await;
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .suspend(&mut tx, Id::from_i64(uid))
        .await
        .unwrap();
    let router = app.router.clone();
    let body = json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD });
    let task = tokio::spawn(async move {
        send(
            &router,
            request("POST", PASSWORD_ROUTE, Some(&body), Some(&sid)),
        )
        .await
    });
    wait_for_waiters(&app, 1).await;
    tx.commit().await.unwrap();
    let resp = task.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (401, "unauthenticated"),
        "{}",
        resp.body
    );
    assert_eq!(phc(&app).await, before);
    assert_eq!(live_or_stepped(&app, uid).await, 0);
}

/// Every sign in path and credential write at once with suspensions and purges, for several
/// users: no answer is a 5xx (a deadlock would be one), nothing waits a minute, and when the
/// dust settles no suspended user holds a live session and no purged user holds a row. User i is
/// suspended or purged i times 10 ms after the others start, so across the users the hook lands
/// before, during and after the password hashes.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn sign_ins_racing_suspensions_and_purges_never_deadlock_or_leave_a_live_session() {
    let mut cfg = auth_cfg();
    cfg.argon2_queue = 1_000;
    let app = app_with(db_or_skip!(), &cfg, &open_rules());
    const USERS: u32 = 24;
    let mut users = Vec::new();
    for n in 0..USERS {
        let name = format!("storm_{n}");
        let (sid, codes) = signup_codes(&app, &name, 100 + n).await;
        let uid = user_id(&app, &name).await;
        users.push((name, sid, codes, uid));
    }
    let began = Instant::now();
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(users.len() * 6));
    let mut tasks = Vec::new();
    for (i, (name, sid, codes, uid)) in users.iter().cloned().enumerate() {
        for k in 0..6 {
            let (router, accounts, start) =
                (app.router.clone(), app.accounts.clone(), start.clone());
            let (name, sid, code) = (name.clone(), sid.clone(), codes[k % codes.len()].clone());
            let purge = i % 2 == 0;
            let pool = app.db.app.clone();
            tasks.push(tokio::spawn(async move {
                start.wait().await;
                let t = Instant::now();
                let status = match k {
                    0 | 1 => send(&router, login_req(&name, PASSWORD)).await.status,
                    2 => send(&router, recover_req(&name, &code)).await.status,
                    3 => {
                        let body =
                            json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD });
                        send(
                            &router,
                            request("POST", PASSWORD_ROUTE, Some(&body), Some(&sid)),
                        )
                        .await
                        .status
                    }
                    4 => {
                        send(&router, request("GET", ME, None, Some(&sid)))
                            .await
                            .status
                    }
                    _ if purge => {
                        tokio::time::sleep(Duration::from_millis(10 * u64::try_from(i).unwrap()))
                            .await;
                        if let Err(e) = accounts.purge_user(Id::from_i64(uid)).await {
                            panic!("purge: {e}");
                        }
                        204
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_millis(10 * u64::try_from(i).unwrap()))
                            .await;
                        let mut tx = pool.begin().await.unwrap();
                        accounts
                            .suspend(&mut tx, Id::from_i64(uid))
                            .await
                            .unwrap_or_else(|e| panic!("suspend: {e}"));
                        tx.commit().await.unwrap();
                        204
                    }
                };
                (status, t.elapsed())
            }));
        }
    }
    let mut statuses = BTreeMap::<u16, u32>::new();
    let mut slowest = Duration::ZERO;
    for task in tasks {
        let (status, took) = tokio::time::timeout(Duration::from_secs(60), task)
            .await
            .expect("an operation waited a minute")
            .unwrap();
        *statuses.entry(status).or_default() += 1;
        slowest = slowest.max(took);
    }
    println!(
        "storm: {} operations over {USERS} users in {:.2} s, slowest {:.2} s, statuses {statuses:?}",
        USERS * 6,
        began.elapsed().as_secs_f64(),
        slowest.as_secs_f64()
    );
    assert!(statuses.keys().all(|s| *s < 500), "{statuses:?}");
    for (i, (_, _, _, uid)) in users.iter().enumerate() {
        if i % 2 == 0 {
            assert!(
                rows_of(&app, *uid).await.values().all(|n| *n == 0),
                "user {uid} purged"
            );
        } else {
            assert_eq!(state_and_due(&app, *uid).await.0, 1);
            assert_eq!(live_or_stepped(&app, *uid).await, 0, "user {uid} suspended");
        }
    }
}

/// A minor's export names the day they turn 18, which is what the service keeps for them.
#[tokio::test]
async fn export_of_a_minor_shows_the_day_they_turn_18() {
    let app = app(db_or_skip!());
    signup_born(&app, "exported_teen", &month_ago(16, 6)).await;
    let uid = user_id(&app, "exported_teen").await;
    let v = app.accounts.export_user(Id::from_i64(uid)).await.unwrap();
    let profile = &v["profile"];
    assert_eq!(profile["adult"], false);
    assert_eq!(
        profile["adult_from"].as_str().unwrap().len(),
        10,
        "{profile}"
    );
}
