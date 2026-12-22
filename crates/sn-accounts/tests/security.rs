#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The user security routes and methods: recovery, password change, recovery codes, sessions,
//! security events, step up, the identity reset rule, identity replacement, roles, invites and
//! the session prune job (DESIGN 4.2.5, 4.4.3, 4.10.2, 4.11).

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sn_accounts::{Accounts, CurrentUser};
use sn_core::{Id, RateAction, RateKeyKind, RateRule, Role, SignupMode};
use sn_db::db_or_skip;

use common::*;

const LOGIN: &str = "/api/v1/auth/login/password";
const RECOVER: &str = "/api/v1/auth/recover";
const PASSWORD_ROUTE: &str = "/api/v1/me/password";
const CODES: &str = "/api/v1/me/recovery-codes";
const SESSIONS: &str = "/api/v1/me/sessions";
const EVENTS: &str = "/api/v1/me/security-events";
const ME: &str = "/api/v1/me";
const NEW_PASSWORD: &str = "a brand new long password";
const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Signs `username` up from its own address and returns the session token and the recovery
/// codes shown once at sign up.
async fn signup_codes(app: &App, username: &str, n: u32) -> (String, Vec<String>) {
    let resp = send(
        &app.router,
        from(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&signup_body(username, ADULT_MONTH)),
            None,
            peer(60_000 + n),
        ),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    (resp.sid().unwrap(), strings(&resp.body["recovery_codes"]))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("not an array: {v}"))
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect()
}

async fn login(app: &App, username: &str, password: &str, n: u32) -> Resp {
    send(
        &app.router,
        from(
            "POST",
            LOGIN,
            Some(&json!({ "username": username, "password": password })),
            None,
            peer(n),
        ),
    )
    .await
}

async fn login_sid(app: &App, username: &str, n: u32) -> String {
    let resp = login(app, username, PASSWORD, n).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    resp.sid().unwrap()
}

fn recover_body(username: &str, code: &str, new_password: &str) -> Value {
    json!({ "username": username, "recovery_code": code, "new_password": new_password })
}

async fn recover(app: &App, username: &str, code: &str, n: u32) -> Resp {
    send(
        &app.router,
        from(
            "POST",
            RECOVER,
            Some(&recover_body(username, code, NEW_PASSWORD)),
            None,
            peer(n),
        ),
    )
    .await
}

async fn me_status(app: &App, sid: &str) -> u16 {
    send(&app.router, request("GET", ME, None, Some(sid)))
        .await
        .status
}

async fn change_password(app: &App, sid: &str, current: Option<&str>, new: &str) -> Resp {
    send(
        &app.router,
        request(
            "POST",
            PASSWORD_ROUTE,
            Some(&json!({ "current_password": current, "new_password": new })),
            Some(sid),
        ),
    )
    .await
}

async fn regenerate(app: &App, sid: &str, password: Option<&str>) -> Resp {
    send(
        &app.router,
        request(
            "POST",
            CODES,
            Some(&json!({ "password": password })),
            Some(sid),
        ),
    )
    .await
}

async fn unused_hashes(app: &App, uid: i64) -> BTreeSet<Vec<u8>> {
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT code_hash FROM recovery_codes WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    rows.into_iter().collect()
}

/// An invite code as stored: SHA-256 of the code without separators, uppercased.
fn code_hash(code: &str) -> Vec<u8> {
    sha256(code.replace(['-', ' '], "").to_uppercase().as_bytes())
}

async fn audit_actions(app: &App, uid: i64) -> Vec<(String, Option<i64>)> {
    sqlx::query_as(
        "SELECT action, actor_id FROM audit_log WHERE object_type = 'user' AND object_id = $1 ORDER BY id",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

async fn session_id(app: &App, sid: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = $1")
        .bind(sha256(sid.as_bytes()))
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

async fn current_user(accounts: &Accounts, sid: &str) -> CurrentUser {
    accounts.authenticate(sid).await.unwrap().unwrap().0
}

async fn chain_intact(app: &App) {
    let status = sn_db::audit::verify_chain(&app.db.owner).await.unwrap();
    assert!(
        matches!(status, sn_db::audit::ChainStatus::Intact { .. }),
        "{status:?}"
    );
}

/// Retry-After is the refusing key's wait in whole seconds, rounded up, so it may be a little
/// less than one emission interval.
fn assert_retry_after(resp: &Resp, low: u32, high: u32) {
    let secs: u32 = resp.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((low..=high).contains(&secs), "Retry-After {secs}");
}

/// The open rules with the recover rows of the production table (DESIGN 4.12).
fn recover_rules() -> Vec<RateRule> {
    let real = real_rules();
    open_rules()
        .into_iter()
        .map(|r| {
            if r.action == RateAction::Recover {
                real.iter()
                    .find(|x| x.action == r.action && x.key == r.key)
                    .cloned()
                    .unwrap()
            } else {
                r
            }
        })
        .collect()
}

#[tokio::test]
async fn recovery_code_format() {
    let app = app(db_or_skip!());
    let (sid, first) = signup_codes(&app, "format_1", 1).await;
    let uid = user_id(&app, "format_1").await;
    let resp = regenerate(&app, &sid, Some(PASSWORD)).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let codes = strings(&resp.body["recovery_codes"]);
    assert_eq!(codes.len(), 10);
    let mut chars = BTreeSet::new();
    for code in &codes {
        // Twelve Crockford characters (60 bits), shown as three groups of four.
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 3, "{code}");
        assert!(groups.iter().all(|g| g.len() == 4), "{code}");
        assert!(
            code.replace('-', "")
                .bytes()
                .all(|b| CROCKFORD.contains(&b)),
            "{code}"
        );
        chars.extend(code.replace('-', "").bytes());
    }
    // Stored only as SHA-256 of the uppercased characters without separators.
    let expected: BTreeSet<Vec<u8>> = codes.iter().map(|c| recovery_hash(uid, c)).collect();
    assert_eq!(unused_hashes(&app, uid).await, expected);
    let stored: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT code_hash FROM recovery_codes WHERE user_id = $1")
            .bind(uid)
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(stored.len(), 10, "the old set is gone");
    for hash in &stored {
        assert_eq!(hash.len(), 32);
        for code in &codes {
            assert!(!hash.windows(4).any(|w| w == &code.as_bytes()[..4]));
        }
    }
    assert!(first.iter().all(|c| !codes.contains(c)));
    assert!(chars.len() > 16, "codes draw from the whole alphabet");

    // A code is accepted typed in lower case with spaces for separators.
    let typed = codes[0].to_lowercase().replace('-', " ");
    let resp = recover(&app, "format_1", &typed, 2).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    // Malformed codes and passwords of the wrong length answer 422.
    for (code, password) in [
        ("ABCD-EFGH-JKM", NEW_PASSWORD),
        ("ABCD-EFGH-JKMNP", NEW_PASSWORD),
        ("ABCD-EFGH-JKMU", NEW_PASSWORD),
        (codes[1].as_str(), "short"),
        (codes[1].as_str(), &"x".repeat(129)),
    ] {
        let resp = send(
            &app.router,
            request(
                "POST",
                RECOVER,
                Some(&recover_body("format_1", code, password)),
                None,
            ),
        )
        .await;
        assert_eq!(resp.status, 422, "{code} {}: {}", password.len(), resp.body);
        assert_eq!(resp.code(), "validation_failed");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_code_single_use() {
    let app = app(db_or_skip!());
    let (_, codes) = signup_codes(&app, "single_1", 1).await;
    let uid = user_id(&app, "single_1").await;
    let router = app.router.clone();
    let start = Arc::new(tokio::sync::Barrier::new(8));
    let mut tasks = Vec::new();
    for n in 0..8u32 {
        let (router, start, code) = (router.clone(), start.clone(), codes[0].clone());
        tasks.push(tokio::spawn(async move {
            let req = from(
                "POST",
                RECOVER,
                Some(&recover_body("single_1", &code, NEW_PASSWORD)),
                None,
                peer(100 + n),
            );
            start.wait().await;
            send(&router, req).await
        }));
    }
    let mut ok = 0;
    for task in tasks {
        let resp = task.await.unwrap();
        match resp.status {
            200 => ok += 1,
            401 => assert_eq!(resp.code(), "invalid_credentials"),
            other => panic!("unexpected {other}: {}", resp.body),
        }
    }
    assert_eq!(ok, 1, "exactly one recovery with one code succeeds");
    assert_eq!(recover(&app, "single_1", &codes[0], 200).await.status, 401);
    let used: Option<bool> = sqlx::query_scalar(
        "SELECT used_at IS NOT NULL FROM recovery_codes WHERE user_id = $1 AND code_hash = $2",
    )
    .bind(uid)
    .bind(recovery_hash(uid, &codes[0]))
    .fetch_optional(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(used, Some(true));
    assert_eq!(unused_hashes(&app, uid).await.len(), 9);
    let recovered = audit_actions(&app, uid)
        .await
        .iter()
        .filter(|(a, _)| a == "auth.recovery_used")
        .count();
    assert_eq!(recovered, 1);
    // Another code still works once.
    assert_eq!(recover(&app, "single_1", &codes[1], 201).await.status, 200);
    chain_intact(&app).await;
}

#[tokio::test]
async fn recover_rate_limited() {
    let db = db_or_skip!();
    let app = app_with(db, &auth_cfg(), &recover_rules());
    signup_codes(&app, "limited_1", 1).await;
    let wrong = "ZZZZ-ZZZZ-ZZZZ";

    // The username budget is 2: the third try on one name is refused, from any address.
    assert_eq!(recover(&app, "limited_1", wrong, 10).await.status, 401);
    assert_eq!(recover(&app, "LIMITED_1", wrong, 11).await.status, 401);
    let known = recover(&app, "limited_1", wrong, 12).await;
    assert_eq!(known.status, 429, "{}", known.body);
    assert_retry_after(&known, 660, 720);
    // An unknown username is refused exactly like a known one.
    assert_eq!(recover(&app, "ghost_1", wrong, 13).await.status, 401);
    assert_eq!(recover(&app, "ghost_1", wrong, 14).await.status, 401);
    let unknown = recover(&app, "ghost_1", wrong, 15).await;
    assert_eq!(
        (unknown.status, &unknown.body, &unknown.headers),
        (known.status, &known.body, &known.headers)
    );

    // The address budget is 3. An address that spent it is refused on a fresh name, and that
    // refusal leaves the fresh name's budget whole.
    for i in 0..3 {
        let resp = recover(&app, &format!("spent_{i}"), wrong, 20).await;
        assert_eq!(resp.status, 401, "try {i}");
    }
    let refused = recover(&app, "fresh_1", wrong, 20).await;
    assert_eq!(refused.status, 429);
    assert_retry_after(&refused, 300, 360);
    assert_eq!(recover(&app, "fresh_1", wrong, 21).await.status, 401);
    assert_eq!(recover(&app, "fresh_1", wrong, 22).await.status, 401);
    assert_eq!(recover(&app, "fresh_1", wrong, 23).await.status, 429);
}

#[tokio::test]
async fn recover_known_and_unknown_answer_alike() {
    let app = app(db_or_skip!());
    let (_, codes) = signup_codes(&app, "alike_1", 1).await;
    assert_eq!(recover(&app, "alike_1", &codes[0], 2).await.status, 200);
    let wrong = "ZZZZ-ZZZZ-ZZZZ";
    let cases = [
        ("alike_1", wrong),
        ("alike_1", codes[0].as_str()),
        ("nobody_1", wrong),
        ("nobody_1", codes[1].as_str()),
        ("x", wrong),
        ("bad name!", codes[1].as_str()),
    ];
    let mut answers = Vec::new();
    for (i, (name, code)) in cases.iter().enumerate() {
        let resp = recover(&app, name, code, 10 + u32::try_from(i).unwrap()).await;
        assert_eq!(resp.status, 401, "{name}: {}", resp.body);
        answers.push((resp.status, resp.body, resp.headers));
    }
    for answer in &answers[1..] {
        assert_eq!(answer, &answers[0]);
    }
}

#[tokio::test]
async fn recover_ends_sessions() {
    let app = app(db_or_skip!());
    let (first, codes) = signup_codes(&app, "lost_1", 1).await;
    let second = login_sid(&app, "lost_1", 2).await;
    let (bystander, _) = signup_codes(&app, "bystander_1", 3).await;
    let uid = user_id(&app, "lost_1").await;

    let resp = send(
        &app.router,
        from(
            "POST",
            RECOVER,
            Some(&recover_body("LOST_1", &codes[3], NEW_PASSWORD)),
            None,
            peer(4),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["me"]["user"]["username"], "lost_1");
    assert_eq!(resp.body["me"]["has_password"], true);
    let cookie = resp
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("sid="))
        .unwrap();
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("Secure") && cookie.contains("SameSite=Lax"),
        "{cookie}"
    );
    let fresh = resp.sid().unwrap();

    // Every other session of the user is ended; the new one works; other users are untouched.
    assert_eq!(me_status(&app, &first).await, 401);
    assert_eq!(me_status(&app, &second).await, 401);
    assert_eq!(me_status(&app, &fresh).await, 200);
    assert_eq!(me_status(&app, &bystander).await, 200);
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(live, 1);

    // The new password signs in, the old one no longer does.
    assert_eq!(login(&app, "lost_1", NEW_PASSWORD, 5).await.status, 200);
    assert_eq!(login(&app, "lost_1", PASSWORD, 6).await.status, 401);

    // A security event about the user is recorded.
    let actions = audit_actions(&app, uid).await;
    assert!(
        actions.contains(&("auth.recovery_used".to_owned(), Some(uid))),
        "{actions:?}"
    );
    chain_intact(&app).await;
}

#[tokio::test]
async fn recover_consumes_code_in_the_credential_transaction() {
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "atomic_1", 1).await;
    let uid = user_id(&app, "atomic_1").await;
    // The audit row is the last write of the recovery; make it fail.
    sqlx::query(
        "CREATE FUNCTION refuse_recovery() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN IF NEW.action = 'auth.recovery_used' THEN RAISE EXCEPTION 'refused by the test'; END IF; RETURN NEW; END $$",
    )
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER refuse_recovery BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION refuse_recovery()")
        .execute(&app.db.owner)
        .await
        .unwrap();
    let resp = recover(&app, "atomic_1", &codes[0], 2).await;
    assert_eq!(resp.status, 500, "{}", resp.body);
    assert_eq!(resp.sid(), None);
    // Nothing changed: the code is unused, the old session lives, the old password works.
    assert_eq!(unused_hashes(&app, uid).await.len(), 10);
    assert_eq!(me_status(&app, &sid).await, 200);
    assert_eq!(login(&app, "atomic_1", PASSWORD, 3).await.status, 200);
    assert_eq!(count(&app, "sessions").await, 2);

    sqlx::query("DROP TRIGGER refuse_recovery ON audit_log")
        .execute(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(recover(&app, "atomic_1", &codes[0], 4).await.status, 200);
}

#[tokio::test]
async fn suspended_user_cannot_recover() {
    let app = app(db_or_skip!());
    let (_, codes) = signup_codes(&app, "banned_1", 1).await;
    let uid = user_id(&app, "banned_1").await;
    sqlx::query("UPDATE users SET state = 1 WHERE id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let sessions = count(&app, "sessions").await;
    // A wrong code answers as for anyone; a valid code learns of the suspension and is kept.
    assert_eq!(
        recover(&app, "banned_1", "ZZZZ-ZZZZ-ZZZZ", 2).await.status,
        401
    );
    let resp = recover(&app, "banned_1", &codes[0], 3).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "forbidden");
    assert_eq!(resp.sid(), None);
    assert_eq!(unused_hashes(&app, uid).await.len(), 10);
    assert_eq!(count(&app, "sessions").await, sessions);
}

#[tokio::test]
async fn password_change_ends_other_sessions() {
    let app = app(db_or_skip!());
    let (first, _) = signup_codes(&app, "changer_1", 1).await;
    let second = login_sid(&app, "changer_1", 2).await;
    let third = login_sid(&app, "changer_1", 3).await;
    let (bystander, _) = signup_codes(&app, "bystander_2", 4).await;
    let uid = user_id(&app, "changer_1").await;

    let resp = change_password(&app, &first, Some(PASSWORD), NEW_PASSWORD).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(me_status(&app, &first).await, 200);
    assert_eq!(me_status(&app, &second).await, 401);
    assert_eq!(me_status(&app, &third).await, 401);
    assert_eq!(me_status(&app, &bystander).await, 200);
    assert_eq!(login(&app, "changer_1", NEW_PASSWORD, 5).await.status, 200);
    assert_eq!(login(&app, "changer_1", PASSWORD, 6).await.status, 401);
    let actions = audit_actions(&app, uid).await;
    assert!(
        actions.contains(&("auth.password_changed".to_owned(), Some(uid))),
        "{actions:?}"
    );
    // The new password follows the sign up rule: 12 to 128 bytes.
    for bad in ["short", &"x".repeat(129)] {
        let resp = change_password(&app, &first, Some(NEW_PASSWORD), bad).await;
        assert_eq!(resp.status, 422, "{}", resp.body);
    }
    chain_intact(&app).await;
}

#[tokio::test]
async fn step_up_required() {
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "stepper_1", 1).await;
    let other = login_sid(&app, "stepper_1", 2).await;
    let uid = user_id(&app, "stepper_1").await;
    let before = unused_hashes(&app, uid).await;

    // A fresh session alone passes no step up: without the password both routes answer 403.
    let resp = change_password(&app, &sid, None, NEW_PASSWORD).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "step_up_required");
    let resp = regenerate(&app, &sid, None).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "step_up_required");
    // A wrong password answers 401.
    let resp = change_password(&app, &sid, Some("not my password"), NEW_PASSWORD).await;
    assert_eq!(resp.status, 401);
    assert_eq!(resp.code(), "invalid_credentials");
    let resp = regenerate(&app, &sid, Some("not my password")).await;
    assert_eq!(resp.status, 401);
    assert_eq!(resp.code(), "invalid_credentials");
    // Nothing changed.
    assert_eq!(unused_hashes(&app, uid).await, before);
    assert_eq!(me_status(&app, &other).await, 200);
    assert_eq!(login(&app, "stepper_1", PASSWORD, 3).await.status, 200);
    // A recovery sets NEW_PASSWORD and ends the sessions; sign in twice again.
    assert_eq!(recover(&app, "stepper_1", &codes[0], 4).await.status, 200);
    let sid = login(&app, "stepper_1", NEW_PASSWORD, 5)
        .await
        .sid()
        .unwrap();
    let other = login(&app, "stepper_1", NEW_PASSWORD, 6)
        .await
        .sid()
        .unwrap();

    // A passkey step up on another session of the user does not count for this one.
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE token_hash = $1")
        .bind(sha256(other.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(regenerate(&app, &sid, None).await.status, 403);
    // On this session, within the window of 10 minutes it counts, past it not.
    sqlx::query(
        "UPDATE sessions SET stepped_up_at = now() - interval '11 minutes' WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(regenerate(&app, &sid, None).await.status, 403);
    sqlx::query(
        "UPDATE sessions SET stepped_up_at = now() - interval '9 minutes' WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(regenerate(&app, &sid, None).await.status, 200);
    let resp = change_password(&app, &sid, None, NEW_PASSWORD).await;
    assert_eq!(resp.status, 204, "{}", resp.body);

    // The method itself: the password passes, nothing else does.
    let user = current_user(&app.accounts, &sid).await;
    sqlx::query("UPDATE sessions SET stepped_up_at = NULL")
        .execute(&app.db.owner)
        .await
        .unwrap();
    assert!(
        app.accounts
            .step_up(&user, Some(NEW_PASSWORD))
            .await
            .is_ok()
    );
    let err = app.accounts.step_up(&user, None).await.unwrap_err();
    assert_eq!(err.code.as_str(), "step_up_required");
    let err = app
        .accounts
        .step_up(&user, Some(PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_credentials");
}

#[tokio::test]
async fn password_change_without_a_password_needs_a_passkey_step_up() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "keyonly_1", 1).await;
    let uid = user_id(&app, "keyonly_1").await;
    // A user who signs in with passkeys only has no password row.
    sqlx::query("DELETE FROM password_credentials WHERE user_id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    // A stolen session cannot set a first password and so gain a step up.
    let resp = change_password(&app, &sid, None, NEW_PASSWORD).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "step_up_required");
    assert_eq!(count(&app, "password_credentials").await, 0);
    sqlx::query("UPDATE sessions SET stepped_up_at = now() WHERE token_hash = $1")
        .bind(sha256(sid.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    let resp = change_password(&app, &sid, None, NEW_PASSWORD).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(login(&app, "keyonly_1", NEW_PASSWORD, 2).await.status, 200);
}

#[tokio::test]
async fn step_up_rate_limited() {
    let db = db_or_skip!();
    let rules: Vec<RateRule> = open_rules()
        .into_iter()
        .map(|r| {
            if r.action == RateAction::StepUp {
                rate_rule(RateAction::StepUp, RateKeyKind::User, 10, 5)
            } else {
                r
            }
        })
        .collect();
    let app = app_with(db, &auth_cfg(), &rules);
    let (sid, _) = signup_codes(&app, "guesser_1", 1).await;
    // One session takes two tries at once, then waits (the account's wait, one try in 6 minutes).
    for i in 0..2 {
        let resp = regenerate(&app, &sid, Some(&format!("guess number {i}"))).await;
        assert_eq!(resp.status, 401, "try {i}");
    }
    let resp = regenerate(&app, &sid, Some("guess number 3")).await;
    assert_eq!(resp.status, 429);
    assert_retry_after(&resp, 300, 360);
    // The right password is refused too from that session until its budget refills.
    assert_eq!(regenerate(&app, &sid, Some(PASSWORD)).await.status, 429);
    // Another session of the same person is not slowed by it.
    let other_session = login_sid(&app, "guesser_1", 2).await;
    assert_eq!(
        regenerate(&app, &other_session, Some(PASSWORD))
            .await
            .status,
        200
    );
    // Another user's budget is whole.
    let (other, _) = signup_codes(&app, "guesser_2", 3).await;
    assert_eq!(regenerate(&app, &other, Some(PASSWORD)).await.status, 200);
}

/// Splitting the tries over sessions does not buy more: the account holds five at once and one in
/// 6 minutes whatever the number of sessions.
#[tokio::test]
async fn step_up_account_budget_holds_across_sessions() {
    let db = db_or_skip!();
    let rules: Vec<RateRule> = open_rules()
        .into_iter()
        .map(|r| {
            if r.action == RateAction::StepUp {
                rate_rule(RateAction::StepUp, RateKeyKind::User, 10, 5)
            } else {
                r
            }
        })
        .collect();
    let app = app_with(db, &auth_cfg(), &rules);
    let (first, _) = signup_codes(&app, "guesser_4", 1).await;
    let second = login_sid(&app, "guesser_4", 2).await;
    let third = login_sid(&app, "guesser_4", 3).await;
    let mut wrong = 0;
    for sid in [&first, &second, &third] {
        for _ in 0..2 {
            if wrong == 5 {
                break;
            }
            let resp = regenerate(&app, sid, Some("not the password")).await;
            assert_eq!(resp.status, 401, "wrong try {wrong}");
            wrong += 1;
        }
    }
    // Five wrong tries spent the account's budget: a fresh session is refused as well.
    let resp = regenerate(&app, &third, Some(PASSWORD)).await;
    assert_eq!(resp.status, 429, "{}", resp.body);
    assert_retry_after(&resp, 300, 360);
}

#[tokio::test]
async fn identity_reset_rule() {
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "resetter_1", 1).await;
    let uid = user_id(&app, "resetter_1").await;
    let young = current_user(&app.accounts, &sid).await;

    // Step up, but a session younger than 24 hours and no recovery code: refused.
    let err = app
        .accounts
        .step_up_for_reset(&young, Some(PASSWORD), None)
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "step_up_required");
    // A recovery code alone is not step up.
    let err = app
        .accounts
        .step_up_for_reset(&young, None, Some(&codes[0]))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "step_up_required");
    let err = app
        .accounts
        .step_up_for_reset(&young, Some("wrong password!"), Some(&codes[0]))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_credentials");
    // A code that is not one of the user's unused codes is refused.
    let err = app
        .accounts
        .step_up_for_reset(&young, Some(PASSWORD), Some("ZZZZ-ZZZZ-ZZZZ"))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_credentials");
    assert_eq!(unused_hashes(&app, uid).await.len(), 10);

    // Step up and a recovery code pass, and the code is consumed.
    app.accounts
        .step_up_for_reset(&young, Some(PASSWORD), Some(&codes[0]))
        .await
        .unwrap();
    let unused = unused_hashes(&app, uid).await;
    assert_eq!(unused.len(), 9);
    assert!(!unused.contains(&recovery_hash(uid, &codes[0])));
    // The use is a security event, marked as spent on an identity reset.
    let used: Vec<(Option<i64>, String)> = sqlx::query_as(
        "SELECT actor_id, detail FROM audit_log WHERE object_id = $1 AND action = 'auth.recovery_used'",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(
        used,
        vec![(Some(uid), r#"{"for":"identity_reset"}"#.to_owned())]
    );
    let err = app
        .accounts
        .step_up_for_reset(&young, Some(PASSWORD), Some(&codes[0]))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_credentials");

    // Another user's code does not count.
    let (_, foreign) = signup_codes(&app, "resetter_2", 2).await;
    let err = app
        .accounts
        .step_up_for_reset(&young, Some(PASSWORD), Some(&foreign[0]))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_credentials");

    // A session older than 24 hours with step up passes without a code, and consumes none.
    sqlx::query(
        "UPDATE sessions SET created_at = now() - interval '25 hours' WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let old = current_user(&app.accounts, &sid).await;
    app.accounts
        .step_up_for_reset(&old, Some(PASSWORD), None)
        .await
        .unwrap();
    app.accounts
        .step_up_for_reset(&old, Some(PASSWORD), Some(&codes[1]))
        .await
        .unwrap();
    assert_eq!(unused_hashes(&app, uid).await.len(), 9);
    // But not without step up.
    let err = app
        .accounts
        .step_up_for_reset(&old, None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "step_up_required");
}

/// An identity of distinct bytes per `n`.
fn key(n: u8) -> [u8; 32] {
    [n; 32]
}

async fn replace(
    accounts: &Accounts,
    pool: &sqlx::PgPool,
    user: i64,
    n: u8,
    rotation: Option<(&[u8; 64], i64)>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await.unwrap();
    let out = accounts
        .replace_identity(
            &mut tx,
            Id::from_i64(user),
            &key(n),
            &[n; 48],
            &[n; 16],
            rotation,
        )
        .await;
    match out {
        Ok(()) => tx.commit().await.map(|_| ()),
        Err(e) => {
            tx.rollback().await.unwrap();
            Err(e)
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replace_identity_rotation_and_reset() {
    let app = app(db_or_skip!());
    signup_codes(&app, "keyed_1", 1).await;
    let uid = user_id(&app, "keyed_1").await;
    let id = Id::from_i64(uid);
    let row = app.accounts.identity(id).await.unwrap().unwrap();
    assert_eq!(row.identity_key, [7u8; 32]);
    assert_eq!(row.escrow, vec![9u8; 48]);
    assert_eq!(row.escrow_salt, [5u8; 16]);
    assert_eq!(row.seq, 1);
    assert_eq!(row.rotation_signature, None);
    assert_eq!(row.prev_identity_key, None);
    assert_eq!(row.reset_at, None);
    assert!(
        app.accounts
            .identity(Id::from_i64(1))
            .await
            .unwrap()
            .is_none()
    );

    // A rotation must name the next seq; any other leaves the row as it was.
    sqlx::query("UPDATE identities SET rotation_due = true WHERE user_id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let signature = [3u8; 64];
    for seq in [1, 3, 0, -1, i64::MAX] {
        assert!(
            replace(&app.accounts, &app.db.app, uid, 20, Some((&signature, seq)))
                .await
                .is_err(),
            "seq {seq}"
        );
    }
    assert_eq!(app.accounts.identity(id).await.unwrap().unwrap().seq, 1);

    // Seq + 1: the new key, the old key kept as previous, the signature, rotation_due cleared.
    replace(&app.accounts, &app.db.app, uid, 20, Some((&signature, 2)))
        .await
        .unwrap();
    let row = app.accounts.identity(id).await.unwrap().unwrap();
    assert_eq!(row.identity_key, key(20));
    assert_eq!(row.escrow, vec![20u8; 48]);
    assert_eq!(row.escrow_salt, [20u8; 16]);
    assert_eq!(row.seq, 2);
    assert_eq!(row.prev_identity_key, Some([7u8; 32]));
    assert_eq!(row.rotation_signature, Some(signature));
    assert_eq!(row.reset_at, None);
    let due: bool = sqlx::query_scalar("SELECT rotation_due FROM identities WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert!(!due);

    // Two rotations racing for the same seq: exactly one wins.
    let (a, b) = tokio::join!(
        replace(&app.accounts, &app.db.app, uid, 30, Some((&signature, 3))),
        replace(&app.accounts, &app.db.app, uid, 31, Some((&signature, 3))),
    );
    assert_eq!(u8::from(a.is_ok()) + u8::from(b.is_ok()), 1, "{a:?} {b:?}");
    let row = app.accounts.identity(id).await.unwrap().unwrap();
    assert_eq!(row.seq, 3);
    assert_eq!(row.prev_identity_key, Some(key(20)));

    // A reset: seq + 1, no signature and no previous key, reset_at set, rotation_due cleared.
    sqlx::query("UPDATE identities SET rotation_due = true WHERE user_id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    replace(&app.accounts, &app.db.app, uid, 40, None)
        .await
        .unwrap();
    let row = app.accounts.identity(id).await.unwrap().unwrap();
    assert_eq!(row.identity_key, key(40));
    assert_eq!(row.seq, 4);
    assert_eq!(row.rotation_signature, None);
    assert_eq!(row.prev_identity_key, None);
    assert!(row.reset_at.is_some());
    let due: bool = sqlx::query_scalar("SELECT rotation_due FROM identities WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert!(!due);

    // Each change is a security event about the user, in the caller's transaction.
    let rows: Vec<(String, Option<i64>, String)> = sqlx::query_as(
        "SELECT action, actor_id, detail FROM audit_log WHERE object_id = $1 AND action LIKE 'identity.%' ORDER BY id",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (
                "identity.set".to_owned(),
                Some(uid),
                r#"{"seq":1}"#.to_owned()
            ),
            (
                "identity.rotated".to_owned(),
                Some(uid),
                r#"{"seq":2}"#.to_owned()
            ),
            (
                "identity.rotated".to_owned(),
                Some(uid),
                r#"{"seq":3}"#.to_owned()
            ),
            (
                "identity.reset".to_owned(),
                Some(uid),
                r#"{"seq":4}"#.to_owned()
            ),
        ]
    );

    // A caller's rollback undoes the change and its audit row together.
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .replace_identity(&mut tx, id, &key(50), &[50; 48], &[50; 16], None)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(app.accounts.identity(id).await.unwrap().unwrap().seq, 4);
    let resets: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE object_id = $1 AND action = 'identity.reset'",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(resets, 1);

    // An escrow of the wrong length, or a user without an identity, is refused.
    let mut tx = app.db.app.begin().await.unwrap();
    assert!(
        app.accounts
            .replace_identity(&mut tx, id, &key(60), &[60; 47], &[60; 16], None)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    assert!(
        replace(&app.accounts, &app.db.app, 1, 61, None)
            .await
            .is_err()
    );
    chain_intact(&app).await;
}

#[tokio::test]
async fn sessions_list_and_end() {
    let app = app(db_or_skip!());
    let (first, _) = signup_codes(&app, "lister_1", 1).await;
    let mut req = from(
        "POST",
        LOGIN,
        Some(&json!({ "username": "lister_1", "password": PASSWORD })),
        None,
        peer(2),
    );
    req.headers_mut()
        .insert("user-agent", "Agent/2.0 (test)".parse().unwrap());
    let second = send(&app.router, req).await.sid().unwrap();
    let ended = login_sid(&app, "lister_1", 3).await;
    let expired = login_sid(&app, "lister_1", 4).await;
    let (stranger, _) = signup_codes(&app, "stranger_1", 5).await;
    sqlx::query("UPDATE sessions SET ended_at = now() WHERE token_hash = $1")
        .bind(sha256(ended.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET expires_at = now() - interval '1 second' WHERE token_hash = $1",
    )
    .bind(sha256(expired.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let (first_id, second_id, stranger_id) = (
        session_id(&app, &first).await,
        session_id(&app, &second).await,
        session_id(&app, &stranger).await,
    );

    let resp = send(&app.router, request("GET", SESSIONS, None, Some(&first))).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let items = resp.body.as_array().unwrap();
    assert_eq!(items.len(), 2, "{}", resp.body);
    for item in items {
        let keys: BTreeSet<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["id", "created_at", "last_seen_at", "user_agent", "current"])
        );
        assert!(item["id"].is_string());
        assert!(item["created_at"].as_str().unwrap().ends_with('Z'));
    }
    let by_id = |id: i64| {
        items
            .iter()
            .find(|i| i["id"] == Value::String(id.to_string()))
            .unwrap_or_else(|| panic!("session {id} not listed"))
    };
    assert_eq!(by_id(first_id)["current"], true);
    assert_eq!(by_id(second_id)["current"], false);
    assert_eq!(by_id(second_id)["user_agent"], "Agent/2.0 (test)");
    // No token material in any form.
    let text = resp.body.to_string();
    for token in [&first, &second] {
        let hex: String = sha256(token.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(!text.contains(token.as_str()));
        assert!(!text.contains(&hex));
        assert!(!text.contains(&b64(&sha256(token.as_bytes()))));
    }

    // Ending another user's session answers exactly like an unknown or already ended id.
    let foreign = send(
        &app.router,
        request(
            "DELETE",
            &format!("{SESSIONS}/{stranger_id}"),
            None,
            Some(&first),
        ),
    )
    .await;
    assert_eq!(foreign.status, 404, "{}", foreign.body);
    for path in [
        format!("{SESSIONS}/999999"),
        format!("{SESSIONS}/{}", session_id(&app, &ended).await),
        format!("{SESSIONS}/not-an-id"),
        format!("{SESSIONS}/-5"),
    ] {
        let resp = send(&app.router, request("DELETE", &path, None, Some(&first))).await;
        assert_eq!(
            (resp.status, &resp.body),
            (foreign.status, &foreign.body),
            "{path}"
        );
    }
    assert_eq!(me_status(&app, &stranger).await, 200);
    // A session of the caller past the idle limit is not listed and answers as an unknown id.
    let idle = login_sid(&app, "lister_1", 7).await;
    sqlx::query(
        "UPDATE sessions SET last_seen_at = now() - interval '31 days' WHERE token_hash = $1",
    )
    .bind(sha256(idle.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let resp = send(
        &app.router,
        request(
            "DELETE",
            &format!("{SESSIONS}/{}", session_id(&app, &idle).await),
            None,
            Some(&first),
        ),
    )
    .await;
    assert_eq!((resp.status, &resp.body), (foreign.status, &foreign.body));

    // Ending one's own other session.
    let resp = send(
        &app.router,
        request(
            "DELETE",
            &format!("{SESSIONS}/{second_id}"),
            None,
            Some(&first),
        ),
    )
    .await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(me_status(&app, &second).await, 401);
    assert_eq!(me_status(&app, &first).await, 200);
    let resp = send(&app.router, request("GET", SESSIONS, None, Some(&first))).await;
    assert_eq!(resp.body.as_array().unwrap().len(), 1);
    let uid = user_id(&app, "lister_1").await;
    assert!(
        audit_actions(&app, uid)
            .await
            .contains(&("auth.session_ended".to_owned(), Some(uid)))
    );
    // Ending the current session signs this client out and clears its cookie.
    let resp = send(
        &app.router,
        request(
            "DELETE",
            &format!("{SESSIONS}/{first_id}"),
            None,
            Some(&first),
        ),
    )
    .await;
    assert_eq!(resp.status, 204);
    assert!(
        resp.set_cookies()
            .iter()
            .any(|c| c.starts_with("sid=;") && c.contains("Max-Age=0"))
    );
    assert_eq!(me_status(&app, &first).await, 401);
    // Both routes need a session.
    assert_eq!(
        send(&app.router, request("GET", SESSIONS, None, None))
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn security_events_listed() {
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "evented_1", 1).await;
    let (other, _) = signup_codes(&app, "evented_2", 2).await;
    assert_eq!(regenerate(&app, &sid, Some(PASSWORD)).await.status, 200);
    let resp = change_password(&app, &sid, Some(PASSWORD), NEW_PASSWORD).await;
    assert_eq!(resp.status, 204);
    // Old codes are void after the regeneration; read the fresh set from a new regeneration.
    assert_eq!(recover(&app, "evented_1", &codes[0], 3).await.status, 401);
    let fresh = strings(&regenerate(&app, &sid, Some(NEW_PASSWORD)).await.body["recovery_codes"]);
    let resp = recover(&app, "evented_1", &fresh[0], 4).await;
    assert_eq!(resp.status, 200);
    let sid = resp.sid().unwrap();

    let resp = send(&app.router, request("GET", EVENTS, None, Some(&sid))).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["next_cursor"], Value::Null);
    let items = resp.body["items"].as_array().unwrap();
    let actions: Vec<&str> = items
        .iter()
        .map(|i| i["action"].as_str().unwrap())
        .collect();
    // Newest first, security events only (no sign up, login or identity.set rows).
    assert_eq!(
        actions,
        vec![
            "auth.recovery_used",
            "auth.recovery_codes_regenerated",
            "auth.password_changed",
            "auth.recovery_codes_regenerated",
        ]
    );
    for item in items {
        let keys: BTreeSet<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, BTreeSet::from(["action", "at"]));
        assert!(item["at"].as_str().unwrap().ends_with('Z'));
    }
    // Another user sees none of them.
    let resp = send(&app.router, request("GET", EVENTS, None, Some(&other))).await;
    assert_eq!(resp.body["items"], json!([]));

    // Pages of one, walked with the cursor, give the same list.
    let mut walked = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let path = match &cursor {
            Some(c) => format!("{EVENTS}?limit=1&cursor={c}"),
            None => format!("{EVENTS}?limit=1"),
        };
        let resp = send(&app.router, request("GET", &path, None, Some(&sid))).await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        let page = resp.body["items"].as_array().unwrap();
        assert!(page.len() <= 1);
        walked.extend(
            page.iter()
                .map(|i| i["action"].as_str().unwrap().to_owned()),
        );
        match resp.body["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert_eq!(walked, actions);
    // A cursor that was not handed out is a bad request; limits are clamped.
    let resp = send(
        &app.router,
        request("GET", &format!("{EVENTS}?cursor=garbage"), None, Some(&sid)),
    )
    .await;
    assert_eq!(resp.status, 400, "{}", resp.body);
    let resp = send(
        &app.router,
        request("GET", &format!("{EVENTS}?limit=0"), None, Some(&sid)),
    )
    .await;
    assert_eq!(resp.body["items"].as_array().unwrap().len(), 1);
    let resp = send(
        &app.router,
        request("GET", &format!("{EVENTS}?limit=5000"), None, Some(&sid)),
    )
    .await;
    assert_eq!(resp.body["items"].as_array().unwrap().len(), 4);
    assert_eq!(
        send(&app.router, request("GET", EVENTS, None, None))
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_codes_replaced_atomically() {
    let app = app(db_or_skip!());
    let (sid, old) = signup_codes(&app, "regen_1", 1).await;
    let uid = user_id(&app, "regen_1").await;
    // A second connection holds the old codes' rows, so both regenerations reach their writes
    // and then wait: one on those rows, the other on the first's lock of the user row. Without
    // that lock both would delete only the old rows and each insert a set.
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM recovery_codes WHERE user_id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let regenerate_one = || {
        let (router, sid) = (app.router.clone(), sid.clone());
        tokio::spawn(async move {
            send(
                &router,
                request(
                    "POST",
                    CODES,
                    Some(&json!({ "password": PASSWORD })),
                    Some(&sid),
                ),
            )
            .await
        })
    };
    let tasks = [regenerate_one(), regenerate_one()];
    let both_waited = wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    assert!(both_waited, "both regenerations reached their writes");
    let mut sets = Vec::new();
    for task in tasks {
        let resp = task.await.unwrap();
        assert_eq!(resp.status, 200, "{}", resp.body);
        sets.push(
            strings(&resp.body["recovery_codes"])
                .iter()
                .map(|c| recovery_hash(uid, c))
                .collect::<BTreeSet<_>>(),
        );
    }
    // Exactly one full set survives, and it is one of the sets handed out.
    let stored = unused_hashes(&app, uid).await;
    assert_eq!(stored.len(), 10);
    assert!(sets.contains(&stored));
    let all: i64 = sqlx::query_scalar("SELECT count(*) FROM recovery_codes WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(all, 10);
    // The old codes recover nothing.
    assert_eq!(recover(&app, "regen_1", &old[0], 2).await.status, 401);
    let actions = audit_actions(&app, uid).await;
    assert_eq!(
        actions
            .iter()
            .filter(|(a, _)| a == "auth.recovery_codes_regenerated")
            .count(),
        2
    );
}

#[tokio::test]
async fn invites_created_hashed() {
    let db = db_or_skip!();
    let mut cfg = auth_cfg();
    cfg.signup_mode = SignupMode::Invite;
    let app = app_with(db, &cfg, &open_rules());
    let codes = app.accounts.create_invites(3).await.unwrap();
    assert_eq!(codes.len(), 3);
    for code in &codes {
        // 16 Crockford characters (80 bits) in four groups of four.
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 4, "{code}");
        assert!(
            groups
                .iter()
                .all(|g| g.len() == 4 && g.bytes().all(|b| CROCKFORD.contains(&b)))
        );
    }
    let stored: BTreeSet<Vec<u8>> =
        sqlx::query_scalar::<_, Vec<u8>>("SELECT code_hash FROM invite_codes")
            .fetch_all(&app.db.owner)
            .await
            .unwrap()
            .into_iter()
            .collect();
    let expected: BTreeSet<Vec<u8>> = codes.iter().map(|c| code_hash(c)).collect();
    assert_eq!(stored, expected);
    // One audit row for the batch, with the count and no code.
    let rows: Vec<(Option<i64>, String)> = sqlx::query_as(
        "SELECT actor_id, detail FROM audit_log WHERE action = 'admin.invites_created'",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(rows, vec![(None, r#"{"count":3}"#.to_owned())]);
    for code in &codes {
        assert!(!rows[0].1.contains(&code.replace('-', "")));
    }
    // An invite signs one user up.
    let mut body = signup_body("invitee_1", ADULT_MONTH);
    body["invite_code"] = json!(codes[1]);
    let resp = send(
        &app.router,
        request("POST", "/api/v1/auth/signup/password", Some(&body), None),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    // No batch of zero, and no batch beyond the bound.
    assert!(app.accounts.create_invites(0).await.is_err());
    assert!(app.accounts.create_invites(10_001).await.is_err());
    chain_intact(&app).await;
}

#[tokio::test]
async fn role_granted_and_audited() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "promoted_1", 1).await;
    let uid = user_id(&app, "promoted_1").await;
    app.accounts
        .grant_role(Id::from_i64(uid), Role::Moderator)
        .await
        .unwrap();
    let body = send(&app.router, request("GET", ME, None, Some(&sid)))
        .await
        .body;
    assert_eq!(body["role"], "moderator");
    app.accounts
        .grant_role(Id::from_i64(uid), Role::User)
        .await
        .unwrap();
    let rows: Vec<(Option<i64>, String)> = sqlx::query_as(
        "SELECT actor_id, detail FROM audit_log WHERE action = 'role.granted' AND object_id = $1 ORDER BY id",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (None, r#"{"role":"moderator"}"#.to_owned()),
            (None, r#"{"role":"user"}"#.to_owned()),
        ]
    );
    // An unknown user is an error and writes nothing.
    assert!(
        app.accounts
            .grant_role(Id::from_i64(1), Role::Admin)
            .await
            .is_err()
    );
    let all: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'role.granted'")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(all, 2);
}

#[tokio::test]
async fn sessions_prune() {
    let app = app(db_or_skip!());
    signup_codes(&app, "pruned_1", 1).await;
    let uid = user_id(&app, "pruned_1").await;
    // (label, ended_at offset in days or none, expires_at offset in days)
    // (label, ended_at offset in days or none, expires_at offset in days, last seen days ago,
    // pruned). The idle limit is 30 days, so an idle session goes 60 days after it was last seen.
    let cases: [(&str, Option<i32>, i32, i32, bool); 9] = [
        ("expired 31 days ago", None, -31, 0, true),
        ("ended 31 days ago", Some(-31), 60, 0, true),
        ("expired 29 days ago", None, -29, 0, false),
        ("ended 29 days ago", Some(-29), -40, 0, false),
        ("live", None, 60, 0, false),
        ("ended 31 days ago, expired 10", Some(-31), -10, 0, true),
        ("idle 61 days, not expired", None, 30, 61, true),
        ("idle 59 days, not expired", None, 30, 59, false),
        ("idle 61 days, ended 10 days ago", Some(-10), 30, 61, true),
    ];
    for (i, (_, ended, expires, seen, _)) in cases.iter().enumerate() {
        sqlx::query(
            "INSERT INTO sessions (id, user_id, token_hash, expires_at, ended_at, last_seen_at) \
             VALUES ($1, $2, $3, now() + make_interval(days => $4), \
                     now() + make_interval(days => $5), now() - make_interval(days => $6))",
        )
        .bind(9_000_000 + i64::try_from(i).unwrap())
        .bind(uid)
        .bind(sha256(format!("case {i}").as_bytes()))
        .bind(*expires)
        .bind(*ended)
        .bind(*seen)
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    let handlers = app.accounts.handlers();
    assert_eq!(handlers.len(), 2);
    let handler = handlers
        .iter()
        .find(|h| h.kind() == "sessions.prune")
        .expect("a sessions.prune handler");
    assert_eq!(handler.lease(), Duration::from_secs(300));
    assert_eq!(handler.concurrency(), 1);
    assert_eq!(handler.per_owner(), i64::MAX);
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: "sessions.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 3,
        lease_token: 1,
        owner_id: None,
    };
    handler.run(&job).await.unwrap();
    for (i, (label, _, _, _, gone)) in cases.iter().enumerate() {
        let left: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1)")
            .bind(9_000_000 + i64::try_from(i).unwrap())
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
        assert_eq!(left, !gone, "{label}");
    }
    // The signed-up session is live and stays; a second run is a no op.
    handler.run(&job).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(left, 5);
}

const LOG_CHILD: &str = "security_log_capture_child";

#[test]
fn security_routes_absent_from_trace_logs() {
    if std::env::var("SN_TEST_DATABASE_URL").map_or(true, |v| v.is_empty()) {
        assert_ne!(
            std::env::var("SN_REQUIRE_DB").as_deref(),
            Ok("1"),
            "SN_REQUIRE_DB=1 but SN_TEST_DATABASE_URL is not set"
        );
        eprintln!("SKIPPED security_routes_absent_from_trace_logs: SN_TEST_DATABASE_URL not set");
        return;
    }
    let out = child(LOG_CHILD).output().unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{}",
        describe(&out)
    );
}

/// Runs only as the child of `security_routes_absent_from_trace_logs`, where every log event of
/// the process at TRACE, sqlx's included, is captured.
#[tokio::test]
#[ignore = "runs as the child of security_routes_absent_from_trace_logs"]
async fn security_log_capture_child() {
    if !is_child(LOG_CHILD) {
        return;
    }
    let logs = capture_logs();
    let app = app(db_or_skip!());
    let (sid, codes) = signup_codes(&app, "secret_1", 1).await;
    let marker = "NEWPW-MARKER-51c9e2-secret";
    let regenerated = regenerate(&app, &sid, Some(PASSWORD)).await;
    assert_eq!(regenerated.status, 200);
    let fresh = strings(&regenerated.body["recovery_codes"]);
    let resp = change_password(&app, &sid, Some("WRONG-MARKER-0a7f"), marker).await;
    assert_eq!(resp.status, 401);
    let resp = change_password(&app, &sid, Some(PASSWORD), marker).await;
    assert_eq!(resp.status, 204);
    let resp = send(
        &app.router,
        request(
            "POST",
            RECOVER,
            Some(&recover_body(
                "secret_1",
                &fresh[0],
                "RECOVER-MARKER-9d2b11",
            )),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 200);
    let recovered = resp.sid().unwrap();
    assert_eq!(recover(&app, "secret_1", &fresh[0], 7).await.status, 401);
    let invites = app.accounts.create_invites(2).await.unwrap();
    let listed = send(
        &app.router,
        request("GET", SESSIONS, None, Some(&recovered)),
    )
    .await;
    assert_eq!(listed.status, 200);

    let text = logs.text();
    assert!(!text.is_empty(), "no log line was captured");
    let mut secrets = vec![
        marker.to_owned(),
        "WRONG-MARKER-0a7f".to_owned(),
        "RECOVER-MARKER-9d2b11".to_owned(),
        PASSWORD.to_owned(),
        sid.clone(),
        recovered.clone(),
    ];
    for code in codes.iter().chain(&fresh).chain(&invites) {
        secrets.push(code.clone());
        secrets.push(code.replace('-', ""));
    }
    for secret in &secrets {
        assert!(!text.contains(secret.as_str()), "a secret reached the logs");
    }
}

// Credential writes under the user lock, caching, the reset budget and rotation.

/// Waits until `n` statements of this database wait on a lock.
async fn wait_for_waiters(app: &App, n: i64) -> bool {
    for _ in 0..2000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted \
             AND pid IN (SELECT pid FROM pg_stat_activity WHERE datname = current_database())",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn password_changes_racing_from_sixteen_sessions() {
    let app = app(db_or_skip!());
    let (first, _) = signup_codes(&app, "racer_9", 1).await;
    let mut sids = vec![first];
    for n in 0..15 {
        sids.push(login_sid(&app, "racer_9", 100 + n).await);
    }
    let start = Arc::new(tokio::sync::Barrier::new(16));
    let mut tasks = Vec::new();
    for (i, sid) in sids.iter().enumerate() {
        let (router, start, sid) = (app.router.clone(), start.clone(), sid.clone());
        tasks.push(tokio::spawn(async move {
            let body = json!({ "current_password": PASSWORD, "new_password": format!("new password number {i:02}") });
            let req = request("POST", PASSWORD_ROUTE, Some(&body), Some(&sid));
            start.wait().await;
            send(&router, req).await.status
        }));
    }
    let mut statuses = Vec::new();
    for task in tasks {
        statuses.push(task.await.unwrap());
    }
    let winners: Vec<usize> = (0..16).filter(|i| statuses[*i] == 204).collect();
    assert_eq!(winners.len(), 1, "{statuses:?}");
    assert!(
        statuses.iter().all(|s| matches!(s, 204 | 401 | 409)),
        "{statuses:?}"
    );
    let winner = winners[0];
    for (i, sid) in sids.iter().enumerate() {
        let expected = if i == winner { 200 } else { 401 };
        assert_eq!(me_status(&app, sid).await, expected, "session {i}");
    }
    for i in 0..16 {
        let expected = if i == winner { 200 } else { 401 };
        let password = format!("new password number {i:02}");
        assert_eq!(
            login(&app, "racer_9", &password, 300 + u32::try_from(i).unwrap())
                .await
                .status,
            expected,
            "password {i}"
        );
    }
    assert_eq!(login(&app, "racer_9", PASSWORD, 400).await.status, 401);
    let changed = audit_actions(&app, user_id(&app, "racer_9").await)
        .await
        .iter()
        .filter(|(a, _)| a == "auth.password_changed")
        .count();
    assert_eq!(changed, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn credential_change_in_flight_loses_to_recovery() {
    let app = app(db_or_skip!());
    for (round, kind) in ["password", "regenerate"].into_iter().enumerate() {
        let name = format!("inflight_{round}");
        let n = u32::try_from(round).unwrap() * 10;
        let (sid, codes) = signup_codes(&app, &name, 500 + n).await;
        let uid = user_id(&app, &name).await;
        // A second connection holds the user row, so both requests queue on it: the recovery
        // first, then the change, which then finds its session ended.
        let mut locker = app.db.owner.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(uid)
            .execute(&mut *locker)
            .await
            .unwrap();
        let recovery = {
            let (router, name, code) = (app.router.clone(), name.clone(), codes[0].clone());
            tokio::spawn(async move {
                send(
                    &router,
                    from(
                        "POST",
                        RECOVER,
                        Some(&recover_body(&name, &code, NEW_PASSWORD)),
                        None,
                        peer(600 + n),
                    ),
                )
                .await
            })
        };
        assert!(wait_for_waiters(&app, 1).await, "the recovery never waited");
        let change = {
            let (router, sid) = (app.router.clone(), sid.clone());
            let (path, body) = if kind == "password" {
                (
                    PASSWORD_ROUTE,
                    json!({ "current_password": PASSWORD, "new_password": "the change in flight" }),
                )
            } else {
                (CODES, json!({ "password": PASSWORD }))
            };
            tokio::spawn(async move {
                send(&router, request("POST", path, Some(&body), Some(&sid))).await
            })
        };
        assert!(wait_for_waiters(&app, 2).await, "the {kind} never waited");
        locker.commit().await.unwrap();
        let recovered = recovery.await.unwrap();
        let changed = change.await.unwrap();
        assert_eq!(recovered.status, 200, "{}", recovered.body);
        assert_eq!(changed.status, 401, "{kind}: {}", changed.body);
        // Nothing of the change was written.
        assert_eq!(login(&app, &name, NEW_PASSWORD, 700 + n).await.status, 200);
        assert_eq!(
            login(&app, &name, "the change in flight", 701 + n)
                .await
                .status,
            401
        );
        assert_eq!(unused_hashes(&app, uid).await.len(), 9, "{kind}");
        let actions = audit_actions(&app, uid).await;
        assert!(
            !actions.iter().any(
                |(a, _)| a == "auth.password_changed" || a == "auth.recovery_codes_regenerated"
            ),
            "{kind}: {actions:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recover_racing_regenerate_fifty_rounds() {
    let app = app(db_or_skip!());
    let (mut sid, mut codes) = signup_codes(&app, "duel_1", 1).await;
    for round in 0..50u32 {
        if codes.len() < 2 {
            let resp = regenerate(&app, &sid, Some(PASSWORD)).await;
            assert_eq!(resp.status, 200, "{}", resp.body);
            codes = strings(&resp.body["recovery_codes"]);
        }
        let code = codes[0].clone();
        let recovery = {
            let (router, code) = (app.router.clone(), code.clone());
            tokio::spawn(async move {
                send(
                    &router,
                    from(
                        "POST",
                        RECOVER,
                        Some(&recover_body("duel_1", &code, PASSWORD)),
                        None,
                        peer(1000 + round),
                    ),
                )
                .await
            })
        };
        let regeneration = {
            let (router, sid) = (app.router.clone(), sid.clone());
            tokio::spawn(async move {
                send(
                    &router,
                    request(
                        "POST",
                        CODES,
                        Some(&json!({ "password": PASSWORD })),
                        Some(&sid),
                    ),
                )
                .await
            })
        };
        let (recovered, regenerated) = (recovery.await.unwrap(), regeneration.await.unwrap());
        assert!(
            matches!(recovered.status, 200 | 401) && matches!(regenerated.status, 200 | 401),
            "round {round}: {} {} / {} {}",
            recovered.status,
            recovered.body,
            regenerated.status,
            regenerated.body
        );
        assert_eq!(
            u8::from(recovered.status == 200) + u8::from(regenerated.status == 200),
            1,
            "round {round}: exactly one wins"
        );
        if recovered.status == 200 {
            sid = recovered.sid().unwrap();
            codes.remove(0);
        } else {
            codes = strings(&regenerated.body["recovery_codes"]);
        }
        // The outcome is consistent: the live session works and the stored codes are the ones
        // the user holds.
        assert_eq!(me_status(&app, &sid).await, 200, "round {round}");
        let uid = user_id(&app, "duel_1").await;
        let expected: BTreeSet<Vec<u8>> = codes.iter().map(|c| recovery_hash(uid, c)).collect();
        assert_eq!(unused_hashes(&app, uid).await, expected, "round {round}");
    }
    chain_intact(&app).await;
}

#[tokio::test]
async fn secrets_and_session_cookies_are_not_cached() {
    let app = app(db_or_skip!());
    let signup = send(
        &app.router,
        from(
            "POST",
            "/api/v1/auth/signup/password",
            Some(&signup_body("cached_1", ADULT_MONTH)),
            None,
            peer(1),
        ),
    )
    .await;
    assert_eq!(signup.status, 201);
    let sid = signup.sid().unwrap();
    let codes = strings(&signup.body["recovery_codes"]);
    let logged_in = login(&app, "cached_1", PASSWORD, 2).await;
    let regenerated = regenerate(&app, &sid, Some(PASSWORD)).await;
    let fresh = strings(&regenerated.body["recovery_codes"]);
    let recovered = recover(&app, "cached_1", &fresh[0], 3).await;
    assert_eq!(recovered.status, 200);
    let rotated_sid = recovered.sid().unwrap();
    sqlx::query(
        "UPDATE sessions SET rotated_at = now() - interval '25 hours' WHERE token_hash = $1",
    )
    .bind(sha256(rotated_sid.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let rotated = send(&app.router, request("GET", ME, None, Some(&rotated_sid))).await;
    assert!(rotated.sid().is_some(), "the session rotated");
    assert!(!codes.is_empty());
    for (label, resp) in [
        ("sign up", &signup),
        ("login", &logged_in),
        ("recovery codes", &regenerated),
        ("recover", &recovered),
        ("rotation", &rotated),
    ] {
        assert_eq!(
            resp.headers
                .get("cache-control")
                .map(|v| v.to_str().unwrap()),
            Some("no-store"),
            "{label}"
        );
    }
}

#[tokio::test]
async fn step_up_for_reset_spends_one_step_up() {
    let db = db_or_skip!();
    let rules: Vec<RateRule> = open_rules()
        .into_iter()
        .map(|r| {
            if r.action == RateAction::StepUp {
                rate_rule(RateAction::StepUp, RateKeyKind::User, 10, 2)
            } else {
                r
            }
        })
        .collect();
    let app = app_with(db, &auth_cfg(), &rules);
    let (sid, codes) = signup_codes(&app, "budget_9", 1).await;
    let user = current_user(&app.accounts, &sid).await;
    // A burst of two: each reset with a password and a code spends one unit.
    for code in &codes[..2] {
        app.accounts
            .step_up_for_reset(&user, Some(PASSWORD), Some(code))
            .await
            .unwrap();
    }
    let err = app
        .accounts
        .step_up_for_reset(&user, Some(PASSWORD), Some(&codes[2]))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "rate_limited");
}

#[tokio::test]
async fn identity_reset_age_survives_token_rotation() {
    let app = app(db_or_skip!());
    let (young, codes) = signup_codes(&app, "rotated_1", 1).await;
    let old = login_sid(&app, "rotated_1", 2).await;
    // Created 23 hours ago and rotated: still younger than 24 hours.
    sqlx::query(
        "UPDATE sessions SET created_at = now() - interval '23 hours', \
         rotated_at = now() - interval '25 hours' WHERE token_hash = $1",
    )
    .bind(sha256(young.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    // Created 25 hours ago and rotated: old enough.
    sqlx::query(
        "UPDATE sessions SET created_at = now() - interval '25 hours', \
         rotated_at = now() - interval '25 hours' WHERE token_hash = $1",
    )
    .bind(sha256(old.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let mut rotated = Vec::new();
    for sid in [&young, &old] {
        let resp = send(&app.router, request("GET", ME, None, Some(sid))).await;
        rotated.push(resp.sid().expect("the token rotated"));
    }
    let young_user = current_user(&app.accounts, &rotated[0]).await;
    let err = app
        .accounts
        .step_up_for_reset(&young_user, Some(PASSWORD), None)
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "step_up_required");
    let old_user = current_user(&app.accounts, &rotated[1]).await;
    app.accounts
        .step_up_for_reset(&old_user, Some(PASSWORD), None)
        .await
        .unwrap();
    assert_eq!(
        unused_hashes(&app, user_id(&app, "rotated_1").await)
            .await
            .len(),
        codes.len()
    );
}

#[tokio::test]
async fn cleared_session_cookies_are_not_cached() {
    let app = app(db_or_skip!());
    let (first, _) = signup_codes(&app, "clearing_1", 1).await;
    let second = login_sid(&app, "clearing_1", 2).await;
    let logout = send(
        &app.router,
        request(
            "POST",
            "/api/v1/auth/logout",
            Some(&json!({})),
            Some(&first),
        ),
    )
    .await;
    let id = session_id(&app, &second).await;
    let ended = send(
        &app.router,
        request("DELETE", &format!("{SESSIONS}/{id}"), None, Some(&second)),
    )
    .await;
    for (label, resp) in [("logout", &logout), ("ending the current session", &ended)] {
        assert_eq!(resp.status, 204, "{label}");
        assert!(
            resp.set_cookies().iter().any(|c| c.starts_with("sid=;")),
            "{label}"
        );
        assert_eq!(
            resp.headers
                .get("cache-control")
                .map(|v| v.to_str().unwrap()),
            Some("no-store"),
            "{label}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_up_window_read_after_the_lock() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "windowed_1", 1).await;
    let uid = user_id(&app, "windowed_1").await;
    let before = unused_hashes(&app, uid).await;
    // A passkey step up 9 min 58 s old passes the check before the transaction; the transaction
    // then waits 2 s behind a held user row, and by the clock the window has closed.
    sqlx::query(
        "UPDATE sessions SET stepped_up_at = now() - interval '9 minutes 58 seconds' \
         WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let call = {
        let (router, sid) = (app.router.clone(), sid.clone());
        tokio::spawn(async move {
            send(
                &router,
                request(
                    "POST",
                    CODES,
                    Some(&json!({ "password": null })),
                    Some(&sid),
                ),
            )
            .await
        })
    };
    assert!(
        wait_for_waiters(&app, 1).await,
        "the regeneration never waited"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    locker.commit().await.unwrap();
    let resp = call.await.unwrap();
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "step_up_required");
    assert_eq!(unused_hashes(&app, uid).await, before);
}

// A session starts only under the user row lock, once the credential it verified is confirmed to
// be still the current one.

/// The sessions of `uid` not ended.
async fn live_sessions(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// Holds the user row of `uid` from a second connection, sends `first` and waits until it waits
/// on the row, then sends a password sign in with the old password and waits until it too waits
/// on the row (by then it has read and verified the old hash), and lets go. The lock queue runs
/// `first` to its commit before the sign in reaches the row. Returns both answers.
async fn sign_in_queued_behind(
    app: &App,
    uid: i64,
    username: &str,
    first: axum::http::Request<axum::body::Body>,
    n: u32,
) -> (Resp, Resp) {
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let router = app.router.clone();
    let first = tokio::spawn(async move { send(&router, first).await });
    assert!(
        wait_for_waiters(app, 1).await,
        "the first request never waited"
    );
    let login = {
        let router = app.router.clone();
        let body = json!({ "username": username, "password": PASSWORD });
        tokio::spawn(
            async move { send(&router, from("POST", LOGIN, Some(&body), None, peer(n))).await },
        )
    };
    assert!(wait_for_waiters(app, 2).await, "the sign in never waited");
    locker.commit().await.unwrap();
    (first.await.unwrap(), login.await.unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_sign_in_verified_before_a_password_change_starts_no_session() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "stale_1", 800).await;
    let uid = user_id(&app, "stale_1").await;
    let change = request(
        "POST",
        PASSWORD_ROUTE,
        Some(&json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD })),
        Some(&sid),
    );
    let (changed, login) = sign_in_queued_behind(&app, uid, "stale_1", change, 801).await;
    assert_eq!(changed.status, 204, "{}", changed.body);
    assert_eq!(
        (login.status, login.code()),
        (401, "invalid_credentials"),
        "{}",
        login.body
    );
    assert!(login.sid().is_none());
    // Only the session that changed the password is live, and no sign in was audited.
    assert_eq!(live_sessions(&app, uid).await, 1);
    assert_eq!(me_status(&app, &sid).await, 200);
    let actions = audit_actions(&app, uid).await;
    assert!(
        !actions.iter().any(|(a, _)| a == "auth.login"),
        "{actions:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_sign_in_verified_before_a_recovery_starts_no_session() {
    let app = app(db_or_skip!());
    let (_, codes) = signup_codes(&app, "stale_2", 810).await;
    let uid = user_id(&app, "stale_2").await;
    let recovery = from(
        "POST",
        RECOVER,
        Some(&recover_body("stale_2", &codes[0], NEW_PASSWORD)),
        None,
        peer(811),
    );
    let (recovered, login) = sign_in_queued_behind(&app, uid, "stale_2", recovery, 812).await;
    assert_eq!(recovered.status, 200, "{}", recovered.body);
    assert_eq!(
        (login.status, login.code()),
        (401, "invalid_credentials"),
        "{}",
        login.body
    );
    assert!(login.sid().is_none());
    assert_eq!(live_sessions(&app, uid).await, 1);
    assert_eq!(me_status(&app, &recovered.sid().unwrap()).await, 200);
}

/// The hash is checked before the state: a sign in whose password was replaced and whose account
/// was then suspended, both while it waited for the user row, answers 401 as for a wrong
/// password, so only someone who knows the current password learns of the suspension.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_password_on_an_account_suspended_after_the_change_answers_401() {
    let app = app(db_or_skip!());
    signup_codes(&app, "stale_4", 830).await;
    let uid = user_id(&app, "stale_4").await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let login = {
        let router = app.router.clone();
        let body = json!({ "username": "stale_4", "password": PASSWORD });
        tokio::spawn(async move {
            send(&router, from("POST", LOGIN, Some(&body), None, peer(831))).await
        })
    };
    assert!(wait_for_waiters(&app, 1).await, "the sign in never waited");
    // What a password change and then a suspension leave: another hash, and state 1.
    for change in [
        "UPDATE password_credentials SET phc = phc || 'x' WHERE user_id = $1",
        "UPDATE users SET state = 1 WHERE id = $1",
    ] {
        sqlx::query(change)
            .bind(uid)
            .execute(&mut *locker)
            .await
            .unwrap();
    }
    locker.commit().await.unwrap();
    let resp = login.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
    // Only the sign up's session, which the raw updates above did not end.
    assert_eq!(live_sessions(&app, uid).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_step_up_verified_before_a_password_change_authorises_nothing() {
    let app = app(db_or_skip!());
    let (sid, _) = signup_codes(&app, "stale_3", 820).await;
    let uid = user_id(&app, "stale_3").await;
    let before = unused_hashes(&app, uid).await;
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let change = {
        let (router, sid) = (app.router.clone(), sid.clone());
        let body = json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD });
        tokio::spawn(async move {
            send(
                &router,
                request("POST", PASSWORD_ROUTE, Some(&body), Some(&sid)),
            )
            .await
        })
    };
    assert!(wait_for_waiters(&app, 1).await, "the change never waited");
    // The same session regenerates its codes with the old password, verified before the change.
    let regeneration = {
        let (router, sid) = (app.router.clone(), sid.clone());
        tokio::spawn(async move {
            send(
                &router,
                request(
                    "POST",
                    CODES,
                    Some(&json!({ "password": PASSWORD })),
                    Some(&sid),
                ),
            )
            .await
        })
    };
    assert!(
        wait_for_waiters(&app, 2).await,
        "the regeneration never waited"
    );
    locker.commit().await.unwrap();
    let (changed, regenerated) = (change.await.unwrap(), regeneration.await.unwrap());
    assert_eq!(changed.status, 204, "{}", changed.body);
    assert_eq!(
        (regenerated.status, regenerated.code()),
        (401, "invalid_credentials"),
        "{}",
        regenerated.body
    );
    assert_eq!(unused_hashes(&app, uid).await, before);
}

/// Many password sign ins with the old password, started across the window of a password change,
/// for several users at once. Once every change has committed, no session that a sign in with
/// the old password started is live, whether it committed before the change (which ended it) or
/// reached the user row after it (which must refuse it).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn old_password_sign_ins_racing_a_password_change_leave_no_live_session() {
    let mut cfg = auth_cfg();
    cfg.argon2_queue = 1_000;
    let app = app_with(db_or_skip!(), &cfg, &open_rules());
    const USERS: u32 = 8;
    const LOGINS: u32 = 16;
    let mut users = Vec::new();
    for u in 0..USERS {
        let name = format!("storm_pw_{u}");
        let (sid, _) = signup_codes(&app, &name, 900 + u).await;
        users.push((name.clone(), sid, user_id(&app, &name).await));
    }
    let start = Arc::new(tokio::sync::Barrier::new(
        usize::try_from(USERS * (LOGINS + 1)).unwrap(),
    ));
    let mut changes = Vec::new();
    let mut logins = Vec::new();
    for (u, (name, sid, _)) in users.iter().cloned().enumerate() {
        let (router, barrier) = (app.router.clone(), start.clone());
        changes.push(tokio::spawn(async move {
            let body = json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD });
            let req = request("POST", PASSWORD_ROUTE, Some(&body), Some(&sid));
            barrier.wait().await;
            send(&router, req).await
        }));
        for k in 0..LOGINS {
            let (router, start, name) = (app.router.clone(), start.clone(), name.clone());
            let n = 1_000 + u32::try_from(u).unwrap() * LOGINS + k;
            logins.push(tokio::spawn(async move {
                let body = json!({ "username": name, "password": PASSWORD });
                let req = from("POST", LOGIN, Some(&body), None, peer(n));
                start.wait().await;
                tokio::time::sleep(Duration::from_millis(u64::from(k) * 15)).await;
                send(&router, req).await
            }));
        }
    }
    for change in changes {
        let resp = tokio::time::timeout(Duration::from_secs(120), change)
            .await
            .expect("a change did not finish")
            .unwrap();
        assert_eq!(resp.status, 204, "{}", resp.body);
    }
    let mut won = Vec::new();
    let mut refused = 0;
    for login in logins {
        let resp = tokio::time::timeout(Duration::from_secs(120), login)
            .await
            .expect("a sign in did not finish")
            .unwrap();
        match resp.status {
            200 => won.push(resp.sid().unwrap()),
            401 => refused += 1,
            other => panic!("a sign in answered {other}: {}", resp.body),
        }
    }
    let mut survivors = 0;
    for sid in &won {
        let live: bool =
            sqlx::query_scalar("SELECT ended_at IS NULL FROM sessions WHERE token_hash = $1")
                .bind(sha256(sid.as_bytes()))
                .fetch_one(&app.db.owner)
                .await
                .unwrap();
        survivors += i32::from(live);
    }
    println!(
        "sign ins with the old password: {} answered 200, {refused} answered 401, {survivors} left live",
        won.len()
    );
    assert_eq!(
        survivors, 0,
        "sessions started with the old password are live"
    );
    for (name, sid, uid) in &users {
        assert_eq!(live_sessions(&app, *uid).await, 1, "{name}");
        assert_eq!(me_status(&app, sid).await, 200, "{name}");
    }
}
