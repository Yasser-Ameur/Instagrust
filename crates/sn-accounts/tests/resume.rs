#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The sign up resume window (DESIGN 4.4.3): a repeat of a sign up whose reply was lost resumes
//! the account it created, with a new session and fresh recovery codes, for 10 minutes; any
//! other sign up for an existing username answers 409 as before.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use sn_core::{RateAction, RateKeyKind, SignupMode};
use sn_db::db_or_skip;

use common::*;

const SIGNUP: &str = "/api/v1/auth/signup/password";

async fn signup_from(app: &App, body: &Value, n: u32) -> Resp {
    send(&app.router, from("POST", SIGNUP, Some(body), None, peer(n))).await
}

fn codes_of(resp: &Resp) -> Vec<String> {
    resp.body["recovery_codes"]
        .as_array()
        .unwrap_or_else(|| panic!("no codes: {}", resp.body))
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect()
}

async fn stored_codes(app: &App, uid: i64) -> BTreeSet<Vec<u8>> {
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT code_hash FROM recovery_codes WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    rows.into_iter().collect()
}

fn hashes(uid: i64, codes: &[String]) -> BTreeSet<Vec<u8>> {
    codes.iter().map(|c| recovery_hash(uid, c)).collect()
}

async fn live_sessions(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

async fn me_status(app: &App, sid: &str) -> u16 {
    send(&app.router, request("GET", "/api/v1/me", None, Some(sid)))
        .await
        .status
}

/// The answer a sign up for a taken username gets when it is no resume: a different identity.
async fn plain_taken(app: &App, username: &str, n: u32) -> Resp {
    let mut body = signup_body(username, ADULT_MONTH);
    body["identity"]["identity_key"] = json!(b64(&[8u8; 32]));
    let resp = signup_from(app, &body, n).await;
    assert_eq!(resp.status, 409, "{}", resp.body);
    resp
}

fn assert_same_answer(got: &Resp, plain: &Resp, label: &str) {
    assert_eq!(
        (got.status, &got.body, &got.headers),
        (plain.status, &plain.body, &plain.headers),
        "{label}"
    );
}

#[tokio::test]
async fn signup_resumed_within_the_window() {
    let app = app(db_or_skip!());
    let body = signup_body("Resumer_1", ADULT_MONTH);
    let first = signup_from(&app, &body, 1).await;
    assert_eq!(first.status, 201, "{}", first.body);
    let first_sid = first.sid().unwrap();
    let first_codes = codes_of(&first);
    let uid = user_id(&app, "resumer_1").await;

    // The reply was lost; the browser sends the same request again, any case of the name.
    let mut again = body.clone();
    again["username"] = json!("RESUMER_1");
    let second = signup_from(&app, &again, 2).await;
    assert_eq!(second.status, 201, "{}", second.body);
    let keys: BTreeSet<&str> = second
        .body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["me", "recovery_codes"]));
    assert_eq!(second.body["me"]["user"]["id"], json!(uid.to_string()));
    assert_eq!(second.body["me"]["user"]["username"], "Resumer_1");
    assert_eq!(
        second
            .headers
            .get("cache-control")
            .map(|v| v.to_str().unwrap()),
        Some("no-store")
    );
    let second_sid = second.sid().unwrap();
    assert_ne!(second_sid, first_sid);
    let second_codes = codes_of(&second);
    assert_eq!(second_codes.len(), 10);

    // A new session, the first one ended; fresh codes, the unshown ones void.
    assert_eq!(me_status(&app, &first_sid).await, 401);
    assert_eq!(me_status(&app, &second_sid).await, 200);
    assert_eq!(live_sessions(&app, uid).await, 1);
    assert_eq!(stored_codes(&app, uid).await, hashes(uid, &second_codes));
    assert!(first_codes.iter().all(|c| !second_codes.contains(c)));
    // One user, one identity, and the resume audited.
    assert_eq!(count(&app, "users").await, 1);
    assert_eq!(count(&app, "identities").await, 1);
    let actions: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT action, actor_id FROM audit_log WHERE object_id = $1 AND action = 'auth.signup_resumed'",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(actions, vec![("auth.signup_resumed".to_owned(), Some(uid))]);
}

#[tokio::test]
async fn signup_resume_refused_answers_as_taken() {
    let app = app(db_or_skip!());
    let body = signup_body("refused_1", ADULT_MONTH);
    let first = signup_from(&app, &body, 1).await;
    assert_eq!(first.status, 201);
    let sid = first.sid().unwrap();
    let uid = user_id(&app, "refused_1").await;
    let plain = plain_taken(&app, "refused_1", 2).await;

    // A wrong password, or one changed identity field.
    let mut wrong = body.clone();
    wrong["password"] = json!("not the password at all");
    assert_same_answer(
        &signup_from(&app, &wrong, 3).await,
        &plain,
        "wrong password",
    );
    for field in ["escrow", "escrow_salt"] {
        let mut other = body.clone();
        let len = if field == "escrow" { 48 } else { 16 };
        other["identity"][field] = json!(b64(&vec![1u8; len]));
        assert_same_answer(&signup_from(&app, &other, 4).await, &plain, field);
    }

    // Each change to the account since its creation closes the window, then the reopening
    // undoes it, so each case is tested alone.
    let cases: [(&str, &str, &str); 6] = [
        (
            "a used recovery code",
            "UPDATE recovery_codes SET used_at = now() WHERE user_id = $1 AND code_hash = (SELECT min(code_hash) FROM recovery_codes WHERE user_id = $1)",
            "UPDATE recovery_codes SET used_at = NULL WHERE user_id = $1",
        ),
        (
            "a changed password",
            "UPDATE password_credentials SET updated_at = updated_at + interval '1 second' WHERE user_id = $1",
            "UPDATE password_credentials SET updated_at = updated_at - interval '1 second' WHERE user_id = $1",
        ),
        (
            "a rotated identity",
            "UPDATE identities SET seq = 2 WHERE user_id = $1",
            "UPDATE identities SET seq = 1 WHERE user_id = $1",
        ),
        (
            "a suspended account",
            "UPDATE users SET state = 1 WHERE id = $1",
            "UPDATE users SET state = 0 WHERE id = $1",
        ),
        (
            "an account pending deletion",
            "UPDATE users SET state = 2 WHERE id = $1",
            "UPDATE users SET state = 0 WHERE id = $1",
        ),
        (
            "a passkey",
            "INSERT INTO passkeys (credential_id, user_id, passkey) VALUES ('\\x01', $1, '{}')",
            "DELETE FROM passkeys WHERE user_id = $1",
        ),
    ];
    for (label, close, reopen) in cases {
        sqlx::query(sqlx::AssertSqlSafe(close))
            .bind(uid)
            .execute(&app.db.owner)
            .await
            .unwrap();
        assert_same_answer(&signup_from(&app, &body, 5).await, &plain, label);
        sqlx::query(sqlx::AssertSqlSafe(reopen))
            .bind(uid)
            .execute(&app.db.owner)
            .await
            .unwrap();
    }
    // Nothing above resumed: the first session lives.
    assert_eq!(me_status(&app, &sid).await, 200);

    // The window closes 10 minutes after the creation.
    sqlx::query("UPDATE users SET created_at = created_at - interval '11 minutes' WHERE id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE password_credentials SET updated_at = updated_at - interval '11 minutes' WHERE user_id = $1",
    )
    .bind(uid)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE identities SET created_at = created_at - interval '11 minutes' WHERE user_id = $1",
    )
    .bind(uid)
    .execute(&app.db.owner)
    .await
    .unwrap();
    assert_same_answer(&signup_from(&app, &body, 6).await, &plain, "window closed");
    assert_eq!(me_status(&app, &sid).await, 200);
    assert_eq!(count(&app, "users").await, 1);
    assert_eq!(count(&app, "identities").await, 1);
}

#[tokio::test]
async fn signup_resume_ignores_the_used_invite() {
    let db = db_or_skip!();
    let mut cfg = auth_cfg();
    cfg.signup_mode = SignupMode::Invite;
    let app = app_with(db, &cfg, &open_rules());
    let code = "ABCD0123EFGH4567";
    sqlx::query("INSERT INTO invite_codes (code_hash) VALUES ($1)")
        .bind(sha256(code.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    let mut body = signup_body("invited_9", ADULT_MONTH);
    body["invite_code"] = json!(code);
    assert_eq!(signup_from(&app, &body, 1).await.status, 201);
    // The repeat carries the invite the first attempt used up.
    let again = signup_from(&app, &body, 2).await;
    assert_eq!(again.status, 201, "{}", again.body);
    // Without the password, the same request answers as today: the invite is used.
    let mut wrong = body.clone();
    wrong["password"] = json!("not the password at all");
    let refused = signup_from(&app, &wrong, 3).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(refused.code(), "forbidden");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn signup_resume_sixteen_at_once() {
    let app = app(db_or_skip!());
    let body = signup_body("crowd_1", ADULT_MONTH);
    let first = signup_from(&app, &body, 1).await;
    assert_eq!(first.status, 201);
    let uid = user_id(&app, "crowd_1").await;
    let start = Arc::new(tokio::sync::Barrier::new(16));
    let mut tasks = Vec::new();
    for n in 0..16u32 {
        let (router, start, body) = (app.router.clone(), start.clone(), body.clone());
        tasks.push(tokio::spawn(async move {
            let req = from("POST", SIGNUP, Some(&body), None, peer(100 + n));
            start.wait().await;
            send(&router, req).await
        }));
    }
    let mut answers = Vec::new();
    for task in tasks {
        answers.push(task.await.unwrap());
    }
    assert!(
        answers.iter().all(|r| r.status == 201),
        "{:?}",
        answers.iter().map(|r| r.status).collect::<Vec<_>>()
    );
    // The last writer's session and codes are the valid ones; every other answer's are dead.
    assert_eq!(live_sessions(&app, uid).await, 1);
    let stored = stored_codes(&app, uid).await;
    let winners: Vec<&Resp> = answers
        .iter()
        .filter(|r| hashes(uid, &codes_of(r)) == stored)
        .collect();
    assert_eq!(winners.len(), 1);
    for answer in &answers {
        let expected = if std::ptr::eq(answer, winners[0]) {
            200
        } else {
            401
        };
        assert_eq!(me_status(&app, &answer.sid().unwrap()).await, expected);
    }
    assert_eq!(count(&app, "users").await, 1);
    assert_eq!(count(&app, "identities").await, 1);
    let resumed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'auth.signup_resumed' AND object_id = $1",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(resumed, 16);
}

#[tokio::test]
async fn signup_resume_spends_the_signup_budget() {
    let db = db_or_skip!();
    let rules: Vec<sn_core::RateRule> = open_rules()
        .into_iter()
        .map(|r| {
            if r.action == RateAction::Signup {
                rate_rule(RateAction::Signup, RateKeyKind::Ip, 5, 2)
            } else {
                r
            }
        })
        .collect();
    let app = app_with(db, &auth_cfg(), &rules);
    let body = signup_body("budget_7", ADULT_MONTH);
    assert_eq!(signup_from(&app, &body, 9).await.status, 201);
    assert_eq!(signup_from(&app, &body, 9).await.status, 201);
    // The address spent its burst of two: a repeat is refused with 429, not 409.
    let refused = signup_from(&app, &body, 9).await;
    assert_eq!(refused.status, 429, "{}", refused.body);
    assert_eq!(count(&app, "users").await, 1);
}

/// A repeat whose password was verified against the hash a password change then replaced, and
/// which reaches the user row after the change committed, resumes nothing: it answers as a taken
/// username and leaves the session that changed the password live. The change is queued on the
/// row before the repeat, so the order is forced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signup_resume_queued_behind_a_password_change_resumes_nothing() {
    let app = app(db_or_skip!());
    let body = signup_body("resume_raced", ADULT_MONTH);
    let first = signup_from(&app, &body, 40).await;
    assert_eq!(first.status, 201, "{}", first.body);
    let sid = first.sid().unwrap();
    let uid = user_id(&app, "resume_raced").await;
    let codes = stored_codes(&app, uid).await;
    let plain = plain_taken(&app, "resume_raced", 41).await;

    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let change = {
        let router = app.router.clone();
        let req = request(
            "POST",
            "/api/v1/me/password",
            Some(
                &json!({ "current_password": PASSWORD, "new_password": "a brand new long password" }),
            ),
            Some(&sid),
        );
        tokio::spawn(async move { send(&router, req).await })
    };
    wait_for_waiters(&app, 1).await;
    let repeat = {
        let router = app.router.clone();
        let req = from("POST", SIGNUP, Some(&body), None, peer(42));
        tokio::spawn(async move { send(&router, req).await })
    };
    wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    let (changed, repeat) = (change.await.unwrap(), repeat.await.unwrap());
    assert_eq!(changed.status, 204, "{}", changed.body);
    assert_same_answer(&repeat, &plain, "a repeat behind a password change");
    assert_eq!(live_sessions(&app, uid).await, 1);
    assert_eq!(me_status(&app, &sid).await, 200);
    assert_eq!(stored_codes(&app, uid).await, codes);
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
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("fewer than {n} statements waited on a lock");
}
