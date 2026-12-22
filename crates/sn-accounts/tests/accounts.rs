#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use serde_json::{Value, json};
use sn_accounts::{
    CurrentUser, MaybeUser, PENDING_DELETION_ALLOWED, SessionContext, SessionToken, UserState,
    clear_session_cookie, session_cookie,
};
use sn_core::{Config, Id, RateAction, RateKeyKind, Role, SignupMode};
use sn_db::db_or_skip;

use common::*;

const SIGNUP: &str = "/api/v1/auth/signup/password";
const LOGIN: &str = "/api/v1/auth/login/password";
const LOGOUT: &str = "/api/v1/auth/logout";
const ME: &str = "/api/v1/me";

fn login_body(username: &str, password: &str) -> Value {
    json!({ "username": username, "password": password })
}

async fn me(app: &App, sid: &str) -> Resp {
    send(&app.router, request("GET", ME, None, Some(sid))).await
}

fn is_crockford_group(s: &str) -> bool {
    s.len() == 4
        && s.bytes()
            .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
}

#[tokio::test]
async fn signup_password_ok() {
    let app = app(db_or_skip!());
    let resp = send(
        &app.router,
        request(
            "POST",
            SIGNUP,
            Some(&signup_body("Ana.b_1", ADULT_MONTH)),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let me_body = &resp.body["me"];
    assert_eq!(me_body["user"]["username"], "Ana.b_1");
    assert_eq!(me_body["user"]["display_name"], "");
    assert_eq!(me_body["user"]["avatar"], Value::Null);
    assert_eq!(me_body["role"], "user");
    assert_eq!(me_body["has_password"], true);
    assert_eq!(me_body["bio"], "");
    assert_eq!(me_body["pending_deletion_at"], Value::Null);
    assert_eq!(me_body["security_events_since_last_seen"], 0);
    assert!(me_body["user"]["id"].is_string());

    // Ten recovery codes, three groups of four Crockford characters, stored only as SHA-256 over
    // a domain tag, the user id and the uppercased characters without separators.
    let codes: Vec<String> = resp.body["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    let uid = user_id(&app, "ana.b_1").await;
    let stored: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT code_hash FROM recovery_codes WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(uid)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(stored.len(), 10);
    for code in &codes {
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 3, "{code}");
        assert!(groups.iter().all(|g| is_crockford_group(g)), "{code}");
        assert!(stored.contains(&recovery_hash(uid, code)), "{code}");
    }

    // The session row holds the token's hash, never the token.
    let sid = resp.sid().unwrap();
    assert_eq!(sid.len(), 43);
    let hashes: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT token_hash FROM sessions WHERE user_id = $1")
            .bind(uid)
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(hashes, vec![sha256(sid.as_bytes())]);

    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_log WHERE object_id = $1 ORDER BY id")
            .bind(uid)
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert!(actions.contains(&"auth.signup".to_owned()), "{actions:?}");

    // The cookie signs the user in.
    let resp = me(&app, &sid).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body["user"]["username"], "Ana.b_1");
    assert_eq!(resp.body["user"]["id"], Value::String(uid.to_string()));
}

#[tokio::test]
async fn identity_created_at_signup() {
    let app = app(db_or_skip!());
    let mut body = signup_body("no_identity", ADULT_MONTH);
    body.as_object_mut().unwrap().remove("identity");
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 400, "{}", resp.body);
    assert_eq!(resp.code(), "bad_request");
    assert_eq!(written(&app).await, 0);

    signup(&app, "with_identity").await;
    let uid = user_id(&app, "with_identity").await;
    type IdentityRow = (
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
        i64,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
    );
    let row: IdentityRow = sqlx::query_as(
        "SELECT identity_key, escrow, escrow_salt, seq, prev_identity_key, rotation_signature \
         FROM identities WHERE user_id = $1",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(row.0, vec![7u8; 32]);
    assert_eq!(row.1, vec![9u8; 48]);
    assert_eq!(row.2, vec![5u8; 16]);
    assert_eq!(row.3, 1);
    assert_eq!(row.4, None);
    assert_eq!(row.5, None);

    // Every signed-up user has an identities row.
    let without: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM users u WHERE NOT EXISTS (SELECT 1 FROM identities i WHERE i.user_id = u.id)",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(without, 0);

    // An identity of the wrong shape is refused before anything is written.
    for (field, value) in [
        ("identity_key", b64(&[1u8; 31])),
        ("identity_key", "not base64!".to_owned()),
        ("escrow_salt", b64(&[1u8; 15])),
        ("escrow", String::new()),
    ] {
        let mut body = signup_body("bad_identity", ADULT_MONTH);
        body["identity"][field] = Value::String(value);
        let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
        assert_eq!(resp.status, 422, "{field}: {}", resp.body);
    }
    assert_eq!(count(&app, "users").await, 1);
}

#[tokio::test]
async fn username_taken_case_insensitive() {
    let app = app(db_or_skip!());
    signup(&app, "Alice_1").await;
    // Another identity, so no attempt is a resume of the first sign up (tests/resume.rs).
    for name in ["alice_1", "ALICE_1", "Alice_1"] {
        let mut body = signup_body(name, ADULT_MONTH);
        body["identity"]["identity_key"] = Value::String(b64(&[8u8; 32]));
        let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
        assert_eq!(resp.status, 409, "{name}: {}", resp.body);
        assert_eq!(resp.code(), "username_taken");
    }
    assert_eq!(count(&app, "users").await, 1);
    assert_eq!(count(&app, "sessions").await, 1);
}

#[tokio::test]
async fn under_minimum_age_refused() {
    let app = app(db_or_skip!());
    // The visitor counts as born on the last day of the month. Born in the month 16 years before
    // this one, the 16th birthday is the last day of this month: refused unless that is today.
    // The server reads the UTC date itself, so the boundary request is repeated when the date
    // changed while it ran (the fixed date cases are the unit test age_rule_at_month_granularity).
    let mut created = 0;
    for attempt in 0..2 {
        let before = today();
        let boundary = month_ago(16, 0);
        let resp = send(
            &app.router,
            request(
                "POST",
                SIGNUP,
                Some(&signup_body(&format!("young_{attempt}"), &boundary)),
                None,
            ),
        )
        .await;
        if today() != before {
            created += i64::from(resp.status == 201);
            continue;
        }
        if before.next_day().unwrap().month() != before.month() {
            assert_eq!(resp.status, 201, "{}", resp.body);
            created += 1;
        } else {
            assert_eq!(resp.status, 403, "{}", resp.body);
            assert_eq!(resp.code(), "under_minimum_age");
        }
        break;
    }
    assert_eq!(count(&app, "users").await, created);
    for younger in [month_ago(15, 11), month_ago(10, 0), month_ago(0, 0)] {
        let resp = send(
            &app.router,
            request(
                "POST",
                SIGNUP,
                Some(&signup_body("young_2", &younger)),
                None,
            ),
        )
        .await;
        assert_eq!(resp.status, 403, "{younger}: {}", resp.body);
        assert_eq!(resp.code(), "under_minimum_age");
    }
    assert_eq!(count(&app, "users").await, created);

    // One month earlier, the 16th birthday has passed.
    let resp = send(
        &app.router,
        request(
            "POST",
            SIGNUP,
            Some(&signup_body("old_enough", &month_ago(16, 1))),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    assert_eq!(resp.body["me"]["is_minor"], true);

    // The birth month itself is never stored.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_name = 'users'",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert!(!columns.iter().any(|c| c.contains("birth")), "{columns:?}");
}

/// What `users.adult_from` holds for a person already 18 at sign up: one date for everyone, long
/// past, so it says nothing about when they were born.
const ADULT_DATE: &str = "1970-01-01";

async fn adult_from_of(app: &App, name: &str) -> String {
    let got: time::Date = sqlx::query_scalar("SELECT adult_from FROM users WHERE username = $1")
        .bind(name)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    got.to_string()
}

#[tokio::test]
async fn an_adult_at_sign_up_keeps_no_date() {
    let app = app(db_or_skip!());
    for (name, month) in [
        ("leap_born", "2000-02"),
        ("dec_born", "1999-12"),
        ("jan_born", "2001-01"),
        ("apr_born", "1990-04"),
    ] {
        signup_born(&app, name, month).await;
        assert_eq!(adult_from_of(&app, name).await, ADULT_DATE, "{month}");
    }
    // Born 18 years and 1 month ago: just an adult, and the same single date.
    signup_born(&app, "just_18", &month_ago(18, 1)).await;
    assert_eq!(adult_from_of(&app, "just_18").await, ADULT_DATE);
}

#[tokio::test]
async fn a_minor_keeps_the_day_they_turn_18_until_it_passes() {
    let app = app(db_or_skip!());
    let born = month_ago(16, 6);
    signup_born(&app, "teen_date", &born).await;
    // The first day of the month after the birth month, 18 years on.
    let (year, month) = born.split_once('-').unwrap();
    let (year, month): (i32, u32) = (year.parse().unwrap(), month.parse().unwrap());
    let (y, m) = if month == 12 {
        (year + 19, 1)
    } else {
        (year + 18, month + 1)
    };
    assert_eq!(
        adult_from_of(&app, "teen_date").await,
        format!("{y:04}-{m:02}-01")
    );
}

#[tokio::test]
async fn adult_from_computed() {
    let app = app(db_or_skip!());

    // A user turns adult on adult_from: born 17 years and 11 months ago is still a minor, born
    // 18 years and 1 month ago is an adult.
    let minor = signup_born(&app, "nearly_18", &month_ago(17, 11)).await;
    assert_eq!(me(&app, &minor).await.body["is_minor"], true);
    let adult = signup_born(&app, "just_18", &month_ago(18, 1)).await;
    assert_eq!(me(&app, &adult).await.body["is_minor"], false);
}

#[tokio::test]
async fn minor_defaults_private() {
    let app = app(db_or_skip!());
    let sid = signup_born(&app, "teen_1", &month_ago(16, 6)).await;
    let body = me(&app, &sid).await.body;
    assert_eq!(body["is_minor"], true);
    assert_eq!(body["user"]["is_private"], true);
    assert_eq!(body["settings"]["is_private"], true);
    assert_eq!(body["settings"]["show_activity"], false);
    assert_eq!(body["settings"]["feed_mode_default"], "chronological");
    assert_eq!(body["settings"]["reels_mode_default"], "popular");
    let row: (bool, bool, i16, i16) = sqlx::query_as(
        "SELECT is_private, show_activity, feed_mode_default, reels_mode_default FROM users WHERE username = 'teen_1'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(row, (true, false, 1, 2));
}

#[tokio::test]
async fn adult_defaults_ranked() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "adult_1").await;
    let body = me(&app, &sid).await.body;
    assert_eq!(body["is_minor"], false);
    assert_eq!(body["settings"]["feed_mode_default"], "ranked");
    assert_eq!(body["settings"]["reels_mode_default"], "ranked");
    assert_eq!(body["settings"]["is_private"], false);
    let row: (i16, i16) = sqlx::query_as(
        "SELECT feed_mode_default, reels_mode_default FROM users WHERE username = 'adult_1'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(row, (3, 3));
}

#[tokio::test]
async fn invite_required_in_invite_mode() {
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

    let attempt = |name: &str, invite: Value| {
        let mut body = signup_body(name, ADULT_MONTH);
        body["invite_code"] = invite;
        request("POST", SIGNUP, Some(&body), None)
    };
    for invite in [
        Value::Null,
        json!("ZZZZ-ZZZZ-ZZZZ-ZZZZ"),
        json!("ABCD0123EFGH456"),
        json!("ABCD-0123-EFGH-4567-0"),
        json!("ABCD0123EFGH456U"),
    ] {
        let resp = send(&app.router, attempt("invited", invite.clone())).await;
        assert_eq!(resp.status, 403, "{invite}: {}", resp.body);
        assert_eq!(resp.code(), "forbidden");
    }
    assert_eq!(written(&app).await, 0);

    // The code is accepted in lower case and with separators, and used once.
    let resp = send(
        &app.router,
        attempt("invited", json!("abcd-0123-efgh-4567")),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let uid = user_id(&app, "invited").await;
    let used: (Option<i64>, bool) = sqlx::query_as(
        "SELECT used_by, used_at IS NOT NULL FROM invite_codes WHERE code_hash = $1",
    )
    .bind(sha256(code.as_bytes()))
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(used, (Some(uid), true));
    let resp = send(&app.router, attempt("invited_2", json!(code))).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(count(&app, "users").await, 1);

    // Closed mode refuses everyone, invite or not.
    let mut closed = auth_cfg();
    closed.signup_mode = SignupMode::Closed;
    let limiter = sn_core::RateLimiter::new(&open_rules());
    let accounts = sn_accounts::Accounts::new(
        app.db.app.clone(),
        ids(),
        &closed,
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    let router = mount(&accounts, limiter, Router::new());
    let resp = send(&router, attempt("closed_1", Value::Null)).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "forbidden");
}

#[tokio::test]
async fn password_params() {
    let auth = Config::for_tests().auth;
    assert_eq!(
        (auth.argon2_m_kib, auth.argon2_t, auth.argon2_p),
        (19_456, 2, 1)
    );
    let app = app(db_or_skip!());
    signup(&app, "hashed_1").await;
    let phc: String = sqlx::query_scalar(
        "SELECT phc FROM password_credentials p JOIN users u ON u.id = p.user_id WHERE u.username = 'hashed_1'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert!(phc.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{phc}");
    assert!(!phc.contains(PASSWORD));
    use argon2::{Argon2, PasswordVerifier};
    assert!(
        Argon2::default()
            .verify_password(PASSWORD.as_bytes(), phc.as_str())
            .is_ok()
    );
    assert!(
        Argon2::default()
            .verify_password(b"another password", phc.as_str())
            .is_err()
    );
}

#[tokio::test]
async fn login_wrong_password_401() {
    let app = app(db_or_skip!());
    signup(&app, "Bob_2").await;
    let sessions = count(&app, "sessions").await;

    let wrong = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("bob_2", "wrong password!")),
            None,
        ),
    )
    .await;
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.code(), "invalid_credentials");
    assert_eq!(wrong.sid(), None);
    let unknown = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("nobody_here", PASSWORD)),
            None,
        ),
    )
    .await;
    let malformed = send(
        &app.router,
        request("POST", LOGIN, Some(&login_body("x", PASSWORD)), None),
    )
    .await;
    // An unknown or impossible username answers exactly like a wrong password.
    assert_eq!((unknown.status, &unknown.body), (wrong.status, &wrong.body));
    assert_eq!(
        (malformed.status, &malformed.body),
        (wrong.status, &wrong.body)
    );
    assert_eq!(count(&app, "sessions").await, sessions);

    // The right password signs in, the username in any case.
    let ok = send(
        &app.router,
        request("POST", LOGIN, Some(&login_body("BOB_2", PASSWORD)), None),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(ok.body["me"]["user"]["username"], "Bob_2");
    let sid = ok.sid().unwrap();
    assert_eq!(me(&app, &sid).await.status, 200);
    assert_eq!(count(&app, "sessions").await, sessions + 1);

    // A suspended user with the right password is refused with 403.
    sqlx::query("UPDATE users SET state = 1 WHERE username = 'Bob_2'")
        .execute(&app.db.owner)
        .await
        .unwrap();
    let suspended = send(
        &app.router,
        request("POST", LOGIN, Some(&login_body("bob_2", PASSWORD)), None),
    )
    .await;
    assert_eq!(suspended.status, 403);
    assert_eq!(suspended.code(), "forbidden");
    let suspended_wrong = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("bob_2", "wrong password!")),
            None,
        ),
    )
    .await;
    assert_eq!(suspended_wrong.status, 401);
    // And a suspended user's session no longer authenticates.
    assert_eq!(me(&app, &sid).await.status, 401);
}

#[tokio::test]
async fn login_limit_denial_spends_neither_key() {
    let db = db_or_skip!();
    let rules = vec![
        rate_rule(RateAction::Signup, RateKeyKind::Ip, 1000, 1000),
        rate_rule(RateAction::Login, RateKeyKind::Ip, 30, 10),
        rate_rule(RateAction::Login, RateKeyKind::Name, 10, 5),
    ];
    let app = app_with(db, &auth_cfg(), &rules);
    let attempt = |name: &str, n: u32| {
        from(
            "POST",
            LOGIN,
            Some(&login_body(name, "wrong password!")),
            None,
            peer(n),
        )
    };

    // The username budget is 5: the sixth try on one name is refused, from any address.
    for i in 0..5 {
        assert_eq!(
            send(&app.router, attempt("Target_1", 100 + i)).await.status,
            401
        );
    }
    let refused = send(&app.router, attempt("target_1", 200)).await;
    assert_eq!(refused.status, 429);
    assert_eq!(refused.headers["retry-after"], "360");

    // The address budget is 10. An address that spent it is refused on a fresh name, and that
    // refusal leaves the fresh name's budget whole.
    for i in 0..10 {
        assert_eq!(
            send(&app.router, attempt(&format!("name_{i}"), 300))
                .await
                .status,
            401
        );
    }
    assert_eq!(send(&app.router, attempt("fresh_1", 300)).await.status, 429);
    for i in 0..5 {
        assert_eq!(
            send(&app.router, attempt("fresh_1", 400 + i)).await.status,
            401,
            "try {i}"
        );
    }
    assert_eq!(send(&app.router, attempt("fresh_1", 500)).await.status, 429);
}

#[tokio::test]
async fn signup_rate_limited_per_address() {
    let db = db_or_skip!();
    let app = app_with(db, &auth_cfg(), &real_rules());
    let attempt = |name: &str, n: u32| {
        from(
            "POST",
            SIGNUP,
            Some(&signup_body(name, ADULT_MONTH)),
            None,
            peer(n),
        )
    };
    assert_eq!(send(&app.router, attempt("rate_1", 7)).await.status, 201);
    assert_eq!(send(&app.router, attempt("rate_2", 7)).await.status, 201);
    let third = send(&app.router, attempt("rate_3", 7)).await;
    assert_eq!(third.status, 429);
    assert_eq!(third.headers["retry-after"], "720");
    assert_eq!(send(&app.router, attempt("rate_3", 8)).await.status, 201);
}

/// Moves a session's clock back: rotated, last seen and created times by `hours`.
async fn age_session(app: &App, sid: &str, hours: i32) {
    sqlx::query(
        "UPDATE sessions SET rotated_at = rotated_at - make_interval(hours => $2), \
         last_seen_at = last_seen_at - make_interval(hours => $2), \
         created_at = created_at - make_interval(hours => $2) WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .bind(hours)
    .execute(&app.db.owner)
    .await
    .unwrap();
}

/// Ends the 60 s grace of every previous token.
async fn end_grace(app: &App) {
    sqlx::query("UPDATE sessions SET prev_valid_until = now() - interval '1 second' WHERE prev_valid_until IS NOT NULL")
        .execute(&app.db.owner)
        .await
        .unwrap();
}

#[tokio::test]
async fn session_rotation() {
    let app = app(db_or_skip!());
    let old = signup(&app, "rotor_1").await;

    // Younger than 24 hours: no rotation.
    let resp = me(&app, &old).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.sid(), None);

    age_session(&app, &old, 25).await;
    let resp = me(&app, &old).await;
    assert_eq!(resp.status, 200);
    let new = resp.sid().expect("a rotated cookie");
    assert_ne!(new, old);
    let cookie = resp
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("sid="))
        .unwrap();
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("Secure") && cookie.contains("SameSite=Lax"),
        "{cookie}"
    );
    let max_age: i64 = cookie
        .split("Max-Age=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // The cookie lives until the session's absolute expiry, which rotation does not move.
    let left: f64 =
        sqlx::query_scalar("SELECT extract(epoch FROM expires_at - now())::float8 FROM sessions")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert!(
        (max_age as f64 - left).abs() < 5.0,
        "{max_age} against {left}"
    );

    let row: (Vec<u8>, Option<Vec<u8>>, bool) = sqlx::query_as(
        "SELECT token_hash, prev_token_hash, prev_valid_until BETWEEN now() + interval '55 seconds' AND now() + interval '61 seconds' FROM sessions",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(
        row,
        (sha256(new.as_bytes()), Some(sha256(old.as_bytes())), true)
    );

    // Within the grace both work and neither rotates again.
    let resp = me(&app, &old).await;
    assert_eq!((resp.status, resp.sid()), (200, None));
    let resp = me(&app, &new).await;
    assert_eq!((resp.status, resp.sid()), (200, None));

    // After the grace the old token is refused, and the new one keeps working.
    end_grace(&app).await;
    assert_eq!(me(&app, &old).await.status, 401);
    assert_eq!(me(&app, &new).await.status, 200);

    // Logging out ends the session: the token is refused afterwards and the cookie is cleared.
    let resp = send(
        &app.router,
        request("POST", LOGOUT, Some(&json!({})), Some(&new)),
    )
    .await;
    assert_eq!(resp.status, 204);
    let cleared = resp
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("sid="))
        .unwrap();
    assert!(
        cleared.starts_with("sid=;") && cleared.contains("Max-Age=0"),
        "{cleared}"
    );
    assert_eq!(me(&app, &new).await.status, 401);
    let ended: bool = sqlx::query_scalar("SELECT ended_at IS NOT NULL FROM sessions")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert!(ended);
    // A logout without a session answers 401.
    let resp = send(&app.router, request("POST", LOGOUT, Some(&json!({})), None)).await;
    assert_eq!(resp.status, 401);
}

#[tokio::test]
async fn concurrent_rotation() {
    let app = app(db_or_skip!());
    let old = signup(&app, "racer_1").await;
    age_session(&app, &old, 25).await;

    // A second connection holds the session row, so both requests read the row as due for
    // rotation and then queue on their UPDATE. Once both wait, the row is released: one UPDATE
    // matches, the other finds the token already replaced and takes the zero rows branch.
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sessions FOR UPDATE")
        .execute(&mut *locker)
        .await
        .unwrap();
    let release = async {
        let mut both_waited = false;
        for _ in 0..1000 {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE NOT granted \
                 AND pid IN (SELECT pid FROM pg_stat_activity WHERE datname = current_database())",
            )
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
            if waiting >= 2 {
                both_waited = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        locker.commit().await.unwrap();
        both_waited
    };
    let (a, b, both_waited) = tokio::join!(me(&app, &old), me(&app, &old), release);
    assert!(
        both_waited,
        "both requests reached the UPDATE before the release"
    );
    assert_eq!((a.status, b.status), (200, 200), "{} {}", a.body, b.body);
    let rotated: Vec<String> = [a.sid(), b.sid()].into_iter().flatten().collect();
    assert_eq!(rotated.len(), 1, "exactly one request rotates");
    let new = &rotated[0];
    // The loser kept working on the old token, which is still usable through its grace.
    assert_eq!(me(&app, &old).await.status, 200);

    let hashes: (Vec<u8>, Option<Vec<u8>>) =
        sqlx::query_as("SELECT token_hash, prev_token_hash FROM sessions")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(
        hashes,
        (sha256(new.as_bytes()), Some(sha256(old.as_bytes())))
    );

    end_grace(&app).await;
    let third = me(&app, &old).await;
    assert_eq!(third.status, 401);
    assert_eq!(third.code(), "unauthenticated");
    assert_eq!(me(&app, new).await.status, 200);
}

#[tokio::test]
async fn session_idle_and_absolute_expiry() {
    let app = app(db_or_skip!());
    let idle = signup(&app, "idle_1").await;
    let old = signup(&app, "old_1").await;
    let fine = signup(&app, "fine_1").await;

    // 29 days idle still works; 30 days idle does not.
    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '29 days 23 hours' WHERE token_hash = $1")
        .bind(sha256(fine.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(me(&app, &fine).await.status, 200);
    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '30 days 1 minute' WHERE token_hash = $1")
        .bind(sha256(idle.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(me(&app, &idle).await.status, 401);

    // A session past its absolute expiry is refused even when it was just used.
    sqlx::query(
        "UPDATE sessions SET expires_at = now() - interval '1 second' WHERE token_hash = $1",
    )
    .bind(sha256(old.as_bytes()))
    .execute(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(me(&app, &old).await.status, 401);

    // The absolute expiry is 90 days after creation.
    let days: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::float8 / 86400 FROM sessions WHERE token_hash = $1",
    )
    .bind(sha256(fine.as_bytes()))
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert!((days - 90.0).abs() < 0.001, "{days}");

    // last_seen_at moves at most once a minute: seen 30 s ago it stays, 90 s ago it moves.
    let set_seen = |seconds: i32| {
        let pool = app.db.owner.clone();
        let hash = sha256(fine.as_bytes());
        async move {
            let t: time::OffsetDateTime = sqlx::query_scalar(
                "UPDATE sessions SET last_seen_at = now() - make_interval(secs => $2) \
                 WHERE token_hash = $1 RETURNING last_seen_at",
            )
            .bind(hash)
            .bind(f64::from(seconds))
            .fetch_one(&pool)
            .await
            .unwrap();
            t
        }
    };
    let seen = || async {
        let t: time::OffsetDateTime =
            sqlx::query_scalar("SELECT last_seen_at FROM sessions WHERE token_hash = $1")
                .bind(sha256(fine.as_bytes()))
                .fetch_one(&app.db.owner)
                .await
                .unwrap();
        t
    };
    let recent = set_seen(30).await;
    assert_eq!(me(&app, &fine).await.status, 200);
    assert_eq!(seen().await, recent);
    let stale = set_seen(90).await;
    assert_eq!(me(&app, &fine).await.status, 200);
    assert!(seen().await - stale >= time::Duration::seconds(80));
}

#[tokio::test]
async fn extractor_reads_only() {
    // No database exists in this test: the extractors read only the request's SessionContext.
    let user = CurrentUser {
        user_id: Id::from_i64(42),
        dense_id: 7,
        session_id: Id::from_i64(43),
        session_created_at: time::OffsetDateTime::now_utc(),
        role: Role::User,
        is_minor: false,
        state: UserState::Active,
    };
    let router: Router = Router::new()
        .route(
            "/who",
            get(|u: CurrentUser| async move { u.user_id.to_string() }),
        )
        .route(
            "/maybe",
            get(|MaybeUser(u): MaybeUser| async move {
                u.map_or("none".to_owned(), |u| u.dense_id.to_string())
            }),
        );
    let call = |path: &str, ctx: Option<SessionContext>| {
        let mut req = Request::builder().uri(path).body(Body::empty()).unwrap();
        if let Some(ctx) = ctx {
            req.extensions_mut().insert(ctx);
        }
        req
    };
    let signed_in = || {
        Some(SessionContext {
            user: Some(user.clone()),
        })
    };
    let signed_out = || Some(SessionContext { user: None });

    let r = send(&router, call("/who", signed_in())).await;
    assert_eq!((r.status, r.body.clone()), (200, json!(42)));
    let r = send(&router, call("/who", signed_out())).await;
    assert_eq!(r.status, 401);
    assert_eq!(r.code(), "unauthenticated");
    let r = send(&router, call("/who", None)).await;
    assert_eq!(r.status, 401);
    let r = send(&router, call("/maybe", signed_in())).await;
    assert_eq!(r.body, json!(7));
    let r = send(&router, call("/maybe", signed_out())).await;
    assert_eq!(r.body, json!("none"));
    let r = send(&router, call("/maybe", None)).await;
    assert_eq!(r.body, json!("none"));
}

#[tokio::test]
async fn pending_deletion_allowlist() {
    assert_eq!(
        PENDING_DELETION_ALLOWED,
        &[
            ("GET", "/api/v1/me"),
            ("POST", "/api/v1/me/restore"),
            ("POST", "/api/v1/auth/logout")
        ]
    );
    let db = db_or_skip!();
    let limiter = sn_core::RateLimiter::new(&open_rules());
    let accounts = sn_accounts::Accounts::new(
        db.app.clone(),
        ids(),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    let ran = Arc::new(AtomicBool::new(false));
    let probe = |flag: Arc<AtomicBool>| {
        move || {
            let flag = flag.clone();
            async move {
                flag.store(true, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }
        }
    };
    let extra = Router::new()
        .route("/probe", get(probe(ran.clone())))
        .route("/me/restore", post(probe(ran.clone())));
    let router = mount(&accounts, limiter, extra);
    let app = App {
        db,
        accounts,
        router,
        metrics: sn_core::Metrics::new(),
    };
    let sid = signup(&app, "leaving_1").await;
    let other = signup(&app, "staying_1").await;
    sqlx::query("UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' WHERE username = 'leaving_1'")
        .execute(&app.db.owner)
        .await
        .unwrap();

    let resp = me(&app, &sid).await;
    assert_eq!(resp.status, 200);
    assert!(
        resp.body["pending_deletion_at"].is_string(),
        "{}",
        resp.body
    );

    let resp = send(
        &app.router,
        request("GET", "/api/v1/probe", None, Some(&sid)),
    )
    .await;
    assert_eq!(resp.status, 403);
    assert_eq!(resp.code(), "forbidden");
    assert!(!ran.load(Ordering::SeqCst), "the handler must not run");
    let resp = send(
        &app.router,
        request("PATCH", ME, Some(&json!({"bio": "x"})), Some(&sid)),
    )
    .await;
    assert_eq!(resp.status, 403);
    let bio: String = sqlx::query_scalar("SELECT bio FROM users WHERE username = 'leaving_1'")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(bio, "");

    let resp = send(
        &app.router,
        request("POST", "/api/v1/me/restore", Some(&json!({})), Some(&sid)),
    )
    .await;
    assert_eq!(resp.status, 204);
    assert!(ran.swap(false, Ordering::SeqCst));

    // An active user reaches every route.
    let resp = send(
        &app.router,
        request("GET", "/api/v1/probe", None, Some(&other)),
    )
    .await;
    assert_eq!(resp.status, 204);
    assert!(ran.load(Ordering::SeqCst));

    let resp = send(
        &app.router,
        request("POST", LOGOUT, Some(&json!({})), Some(&sid)),
    )
    .await;
    assert_eq!(resp.status, 204);
}

#[tokio::test]
async fn minor_ranked_refused() {
    let app = app(db_or_skip!());
    let teen = signup_born(&app, "teen_2", &month_ago(17, 0)).await;
    for settings in [
        json!({"feed_mode_default": "ranked"}),
        json!({"reels_mode_default": "ranked"}),
        json!({"feed_mode_default": "chronological", "reels_mode_default": "ranked"}),
    ] {
        let resp = send(
            &app.router,
            request(
                "PATCH",
                ME,
                Some(&json!({ "settings": settings })),
                Some(&teen),
            ),
        )
        .await;
        assert_eq!(resp.status, 422, "{settings}: {}", resp.body);
        assert_eq!(resp.code(), "validation_failed");
    }
    let modes: (i16, i16) = sqlx::query_as(
        "SELECT feed_mode_default, reels_mode_default FROM users WHERE username = 'teen_2'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(modes, (1, 2));

    // A minor may change the other settings; an adult may choose ranked or not.
    let resp = send(
        &app.router,
        request(
            "PATCH",
            ME,
            Some(&json!({"display_name": "Teen", "settings": {"show_activity": true}})),
            Some(&teen),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["settings"]["show_activity"], true);
    assert_eq!(resp.body["user"]["display_name"], "Teen");

    let adult = signup(&app, "adult_2").await;
    let resp = send(
        &app.router,
        request(
            "PATCH",
            ME,
            Some(&json!({"bio": "hello", "settings": {"feed_mode_default": "chronological", "reels_mode_default": "popular", "is_private": true}})),
            Some(&adult),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["settings"]["feed_mode_default"], "chronological");
    assert_eq!(resp.body["settings"]["reels_mode_default"], "popular");
    assert_eq!(resp.body["user"]["is_private"], true);
    assert_eq!(resp.body["bio"], "hello");
    let resp = send(
        &app.router,
        request("PATCH", ME, Some(&json!({"settings": {"feed_mode_default": "ranked", "reels_mode_default": "ranked"}})), Some(&adult)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["settings"]["feed_mode_default"], "ranked");
    // Values outside each setting's modes are refused.
    for settings in [
        json!({"feed_mode_default": "popular"}),
        json!({"reels_mode_default": "chronological"}),
    ] {
        let resp = send(
            &app.router,
            request(
                "PATCH",
                ME,
                Some(&json!({ "settings": settings })),
                Some(&adult),
            ),
        )
        .await;
        assert_eq!(resp.status, 422, "{settings}: {}", resp.body);
    }
}

#[tokio::test]
async fn patch_me_limits_and_mass_assignment() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "plain_1").await;
    for body in [
        json!({"role": "admin"}),
        json!({"state": 0}),
        json!({"restricted": false}),
        json!({"username": "other"}),
        json!({"settings": {"role": 2}}),
        json!({"is_minor": false}),
    ] {
        let resp = send(&app.router, request("PATCH", ME, Some(&body), Some(&sid))).await;
        assert_eq!(resp.status, 400, "{body}: {}", resp.body);
    }
    for body in [
        json!({"display_name": "x".repeat(65)}),
        json!({"bio": "é".repeat(301)}),
    ] {
        let resp = send(&app.router, request("PATCH", ME, Some(&body), Some(&sid))).await;
        assert_eq!(resp.status, 422, "{}", resp.body);
    }
    let resp = send(
        &app.router,
        request(
            "PATCH",
            ME,
            Some(&json!({"display_name": "é".repeat(64), "bio": "é".repeat(300)})),
            Some(&sid),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let row: (i16, i16, bool) =
        sqlx::query_as("SELECT role, state, restricted FROM users WHERE username = 'plain_1'")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(row, (0, 0, false));
    let resp = send(&app.router, request("PATCH", ME, Some(&json!({})), None)).await;
    assert_eq!(resp.status, 401);
}

#[tokio::test]
async fn security_events_counted_in_me() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "watched_1").await;
    let other = signup(&app, "other_1").await;
    let uid = user_id(&app, "watched_1").await;
    let other_id = user_id(&app, "other_1").await;
    let ids = ids();
    let append = |action: &'static str, object: i64| {
        let ids = ids.clone();
        let pool = app.db.app.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            sn_db::audit::append(
                &mut conn,
                &ids,
                sn_db::audit::AuditEntry {
                    actor_id: Some(Id::from_i64(object)),
                    action,
                    object_type: "user",
                    object_id: Id::from_i64(object),
                    detail: json!({}),
                },
            )
            .await
            .unwrap();
        }
    };
    // Before the session was last seen: not counted.
    append("auth.password_changed", uid).await;
    sqlx::query("UPDATE sessions SET last_seen_at = now() WHERE token_hash = $1")
        .bind(sha256(sid.as_bytes()))
        .execute(&app.db.owner)
        .await
        .unwrap();
    // After it: security events about this user count; other actions and other users do not.
    for action in [
        "auth.recovery_used",
        "auth.password_changed",
        "auth.passkey_added",
        "auth.passkey_removed",
        "auth.recovery_codes_regenerated",
        "identity.rotated",
        "identity.reset",
        "device.certified",
        "device.revoked",
        "auth.login_failed_burst",
    ] {
        append(action, uid).await;
    }
    append("auth.login", uid).await;
    append("auth.session_ended", uid).await;
    append("auth.password_changed", other_id).await;

    let resp = me(&app, &sid).await;
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.body["security_events_since_last_seen"], 10,
        "{}",
        resp.body
    );
    assert_eq!(
        me(&app, &other).await.body["security_events_since_last_seen"],
        1
    );
}

// Threat model tests beyond the build plan's list.

#[tokio::test]
async fn session_cookie_flags() {
    let token = SessionToken("A".repeat(43));
    let cookie = session_cookie(&token, 7_776_000);
    assert_eq!(
        cookie.to_str().unwrap(),
        format!(
            "sid={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=7776000",
            "A".repeat(43)
        )
    );
    assert_eq!(
        clear_session_cookie().to_str().unwrap(),
        "sid=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0"
    );

    let app = app(db_or_skip!());
    let signup = send(
        &app.router,
        request(
            "POST",
            SIGNUP,
            Some(&signup_body("cookie_1", ADULT_MONTH)),
            None,
        ),
    )
    .await;
    let login = send(
        &app.router,
        request("POST", LOGIN, Some(&login_body("cookie_1", PASSWORD)), None),
    )
    .await;
    for resp in [signup, login] {
        let cookies = resp.set_cookies();
        assert_eq!(cookies.len(), 1, "{cookies:?}");
        let sid = resp.sid().unwrap();
        assert_eq!(
            cookies[0],
            format!("sid={sid}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=7776000")
        );
        assert!(
            sid.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
    }
}

#[tokio::test]
async fn malformed_tokens_are_signed_out() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "token_1").await;
    for bad in [
        "",
        "short",
        &sid[..42],
        &format!("{sid}A"),
        &format!("{}!", &sid[..42]),
        &"A".repeat(43),
    ] {
        let resp = me(&app, bad).await;
        assert_eq!(resp.status, 401, "{bad:?}");
    }
    // A token's hash presented as the token does not sign in.
    let hash_hex: String = sha256(sid.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(me(&app, &hash_hex).await.status, 401);
    assert_eq!(me(&app, &sid).await.status, 200);
}

#[tokio::test]
async fn signup_refuses_bad_bodies_before_any_write() {
    let app = app(db_or_skip!());
    let post = |body: &Value| request("POST", SIGNUP, Some(body), None);

    // Over the body limit: 413.
    let mut big = signup_body("big_body", ADULT_MONTH);
    big["identity"]["escrow"] = Value::String("A".repeat(BODY_LIMIT));
    let resp = send(&app.router, post(&big)).await;
    assert_eq!(resp.status, 413, "{}", resp.body);

    // Unknown fields, at the top and inside the identity: 400.
    let mut extra = signup_body("extra_1", ADULT_MONTH);
    extra["role"] = json!("admin");
    assert_eq!(send(&app.router, post(&extra)).await.status, 400);
    let mut extra = signup_body("extra_2", ADULT_MONTH);
    extra["identity"]["seed"] = json!("AAAA");
    assert_eq!(send(&app.router, post(&extra)).await.status, 400);

    // Not JSON: 415.
    let mut req = post(&signup_body("text_1", ADULT_MONTH));
    req.headers_mut()
        .insert("content-type", "text/plain".parse().unwrap());
    assert_eq!(send(&app.router, req).await.status, 415);

    // Every disallowed username shape: 422.
    for name in [
        "",
        "ab",
        &"a".repeat(31),
        "has space",
        "dash-name",
        "at@name",
        "émile",
        "tab\tname",
        "nul\0name",
        "semi;colon",
        "slash/name",
        "quote'name",
        "name\n",
        "ｆｕｌｌ",
        "a%b",
    ] {
        let resp = send(&app.router, post(&signup_body(name, ADULT_MONTH))).await;
        assert_eq!(resp.status, 422, "{name:?}: {}", resp.body);
        assert_eq!(resp.code(), "validation_failed");
    }
    // Passwords of 12 to 128 bytes only.
    for password in ["short pass!".to_owned(), "é".repeat(65), "x".repeat(129)] {
        let mut body = signup_body("pw_user", ADULT_MONTH);
        body["password"] = Value::String(password.clone());
        let resp = send(&app.router, post(&body)).await;
        assert_eq!(resp.status, 422, "{} bytes", password.len());
    }
    // Birth months that are not YYYY-MM.
    for month in [
        "1990-13",
        "1990-00",
        "1990-1",
        "90-01",
        "1990/01",
        "1990-01-01",
        "",
        "abcd-ef",
        "-990-01",
    ] {
        let resp = send(&app.router, post(&signup_body("month_user", month))).await;
        assert_eq!(resp.status, 422, "{month:?}: {}", resp.body);
    }
    // A terms version other than the current one.
    let mut body = signup_body("terms_user", ADULT_MONTH);
    body["terms_version"] = json!(0);
    assert_eq!(send(&app.router, post(&body)).await.status, 422);

    assert_eq!(written(&app).await, 0);

    // The edges of each rule are accepted.
    for (name, password) in [
        ("abc", "x".repeat(12)),
        (&"z".repeat(30) as &str, "é".repeat(64)),
        ("A.b_9", "x".repeat(128)),
    ] {
        let mut body = signup_body(name, ADULT_MONTH);
        body["password"] = Value::String(password);
        let resp = send(&app.router, post(&body)).await;
        assert_eq!(resp.status, 201, "{name}: {}", resp.body);
    }
}

#[tokio::test]
async fn concurrent_signups_differing_in_case_give_one_user() {
    let app = app(db_or_skip!());
    for round in 0..5 {
        let lower = format!("twin_{round}");
        let upper = lower.to_uppercase();
        let (a, b) = tokio::join!(
            send(
                &app.router,
                request(
                    "POST",
                    SIGNUP,
                    Some(&signup_body(&lower, ADULT_MONTH)),
                    None
                )
            ),
            send(
                &app.router,
                request(
                    "POST",
                    SIGNUP,
                    Some(&signup_body(&upper, ADULT_MONTH)),
                    None
                )
            ),
        );
        // The same identity and password, so the later of the two either finds the name taken
        // in its insert or resumes the account the first created (tests/resume.rs).
        let mut statuses = [a.status, b.status];
        statuses.sort_unstable();
        assert!(
            statuses == [201, 409] || statuses == [201, 201],
            "{} {}",
            a.body,
            b.body
        );
    }
    assert_eq!(count(&app, "users").await, 5);
    assert_eq!(count(&app, "identities").await, 5);
    let live: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE ended_at IS NULL")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(live, 5);
}

#[tokio::test]
async fn signup_failure_after_user_row_leaves_nothing() {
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
    // The session row is the last one sign up writes; make it fail.
    sqlx::query(
        "CREATE FUNCTION refuse_session() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'session refused by the test'; END $$",
    )
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER refuse_session BEFORE INSERT ON sessions FOR EACH ROW EXECUTE FUNCTION refuse_session()")
        .execute(&app.db.owner)
        .await
        .unwrap();

    let mut body = signup_body("doomed_1", ADULT_MONTH);
    body["invite_code"] = json!(code);
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 500, "{}", resp.body);
    assert_eq!(
        resp.body,
        json!({"error": {"code": "internal", "message": "internal error"}})
    );
    assert_eq!(resp.sid(), None);
    assert_eq!(written(&app).await, 0);
    let used: bool = sqlx::query_scalar("SELECT used_at IS NOT NULL FROM invite_codes")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert!(!used, "the invite stays unused");

    // Every connection went back to the pool clean: the same name signs up once the cause is gone.
    sqlx::query("DROP TRIGGER refuse_session ON sessions")
        .execute(&app.db.owner)
        .await
        .unwrap();
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
}

#[tokio::test]
async fn app_role_grants_on_account_tables() {
    let app = app(db_or_skip!());
    // The tests above run every statement of the crate as the application role; this one checks
    // that the role cannot do more on the tables of migration 0001 than DESIGN 4.3.1 grants.
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&app.db.app)
        .await
        .unwrap();
    assert_eq!(role, "snd_app_test");
    for table in [
        "users",
        "password_credentials",
        "passkeys",
        "recovery_codes",
        "identities",
        "sessions",
        "invite_codes",
    ] {
        for (privilege, granted) in [
            ("SELECT", true),
            ("INSERT", true),
            ("UPDATE", true),
            ("DELETE", true),
            ("TRUNCATE", false),
            ("REFERENCES", false),
            ("TRIGGER", false),
        ] {
            let has: bool = sqlx::query_scalar("SELECT has_table_privilege(current_user, $1, $2)")
                .bind(table)
                .bind(privilege)
                .fetch_one(&app.db.app)
                .await
                .unwrap();
            assert_eq!(has, granted, "{table} {privilege}");
        }
        let owner: String =
            sqlx::query_scalar("SELECT tableowner::text FROM pg_tables WHERE tablename = $1")
                .bind(table)
                .fetch_one(&app.db.app)
                .await
                .unwrap();
        assert_eq!(owner, "sn_owner", "{table}");
        for statement in [
            format!("TRUNCATE {table}"),
            format!("ALTER TABLE {table} ADD COLUMN x INT"),
            format!("DROP TABLE {table}"),
            format!("CREATE INDEX probe_{table} ON {table} (user_id)"),
        ] {
            let err = sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
                .execute(&app.db.app)
                .await
                .unwrap_err();
            let code = match &err {
                sqlx::Error::Database(db) => db.code().map(|c| c.into_owned()),
                _ => None,
            };
            assert!(
                matches!(code.as_deref(), Some("42501") | Some("42703")),
                "{statement}: {err}"
            );
        }
    }
    // The security event index is owned by sn_owner like every other object.
    let index_owner: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_userbyid(relowner)::text FROM pg_class WHERE relname = 'audit_log_user_events'",
    )
    .fetch_optional(&app.db.app)
    .await
    .unwrap();
    assert_eq!(index_owner.as_deref(), Some("sn_owner"));
    let create = sqlx::query("CREATE TABLE probe (x INT)")
        .execute(&app.db.app)
        .await;
    assert!(create.is_err());
}

const LOG_CHILD: &str = "log_capture_child";

#[test]
fn password_and_token_absent_from_trace_logs() {
    if common_db_absent() {
        return;
    }
    let out = child(LOG_CHILD).output().unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{}",
        describe(&out)
    );
}

fn common_db_absent() -> bool {
    if std::env::var("SN_TEST_DATABASE_URL").is_ok_and(|v| !v.is_empty()) {
        return false;
    }
    assert_ne!(
        std::env::var("SN_REQUIRE_DB").as_deref(),
        Ok("1"),
        "SN_REQUIRE_DB=1 but SN_TEST_DATABASE_URL is not set"
    );
    eprintln!("SKIPPED password_and_token_absent_from_trace_logs: SN_TEST_DATABASE_URL not set");
    true
}

/// Runs only as the child of `password_and_token_absent_from_trace_logs`, where every log event
/// of the process at TRACE, sqlx's included, is captured.
#[tokio::test]
#[ignore = "runs as the child of password_and_token_absent_from_trace_logs"]
async fn log_capture_child() {
    if !is_child(LOG_CHILD) {
        return;
    }
    let logs = capture_logs();
    let app = app(db_or_skip!());
    let marker_password = "PW-MARKER-8f3a2c-secret";
    let mut body = signup_body("logged_1", ADULT_MONTH);
    body["password"] = json!(marker_password);
    let signup = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(signup.status, 201);
    let codes: Vec<String> = signup.body["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    let wrong = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("logged_1", "WRONG-MARKER-77d1e0")),
            None,
        ),
    )
    .await;
    assert_eq!(wrong.status, 401);
    let login = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("logged_1", marker_password)),
            None,
        ),
    )
    .await;
    assert_eq!(login.status, 200);
    let sid = login.sid().unwrap();
    age_session(&app, &sid, 25).await;
    let rotated = me(&app, &sid).await;
    let new_sid = rotated.sid().unwrap();
    // A failing sign up logs its internal error; it must not carry the password either.
    sqlx::query("ALTER TABLE identities ADD CONSTRAINT refuse_all CHECK (false) NOT VALID")
        .execute(&app.db.owner)
        .await
        .unwrap();
    let mut body = signup_body("logged_2", ADULT_MONTH);
    body["password"] = json!(marker_password);
    assert_eq!(
        send(&app.router, request("POST", SIGNUP, Some(&body), None))
            .await
            .status,
        500
    );

    let text = logs.text();
    assert!(!text.is_empty(), "no log line was captured");
    let escrow = b64(&[9u8; 48]);
    let mut secrets = vec![
        marker_password.to_owned(),
        "WRONG-MARKER-77d1e0".to_owned(),
        sid.clone(),
        new_sid.clone(),
        escrow,
    ];
    secrets.extend(codes.iter().cloned());
    secrets.extend(codes.iter().map(|c| c.replace('-', "")));
    for secret in &secrets {
        assert!(!text.contains(secret.as_str()), "a secret reached the logs");
    }
}

#[tokio::test]
async fn control_characters_refused_before_any_statement() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "ctrl_1").await;
    let bad = [
        "a\u{0}b",
        "a\u{7}b",
        "a\u{1b}b",
        "line\nbreak",
        "tab\tx",
        "a\u{7f}b",
        "a\u{85}b",
        "a\u{9f}b",
    ];
    for field in ["display_name", "bio"] {
        for value in bad {
            let resp = send(
                &app.router,
                request("PATCH", ME, Some(&json!({ field: value })), Some(&sid)),
            )
            .await;
            assert_eq!(resp.status, 422, "{field} {value:?}: {}", resp.body);
            assert_eq!(resp.code(), "validation_failed");
        }
    }
    let row: (String, String) =
        sqlx::query_as("SELECT display_name, bio FROM users WHERE username = 'ctrl_1'")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(row, (String::new(), String::new()));

    // The other strings never reach the database as text, and none of them answers 500.
    let mut body = signup_body("ctrl_2", ADULT_MONTH);
    body["password"] = json!("pass\u{0}word with nul");
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let resp = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&login_body("ctrl_2", "pass\u{0}word with nul")),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    for (username, password) in [("ctrl\u{0}2", PASSWORD), ("ctrl_2", "\u{0}")] {
        let resp = send(
            &app.router,
            request("POST", LOGIN, Some(&login_body(username, password)), None),
        )
        .await;
        assert_eq!(resp.status, 401, "{username:?}: {}", resp.body);
    }
    let mut body = signup_body("ctrl_3", "1990-0\u{0}");
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 422, "{}", resp.body);
    body["birth_month"] = json!(ADULT_MONTH);
    body["identity"]["escrow"] = json!("\u{0}");
    let resp = send(&app.router, request("POST", SIGNUP, Some(&body), None)).await;
    assert_eq!(resp.status, 422, "{}", resp.body);
}

#[tokio::test]
async fn birth_year_range() {
    let app = app(db_or_skip!());
    let post =
        |name: &str, month: &str| request("POST", SIGNUP, Some(&signup_body(name, month)), None);
    // Years from 1900 to the current year, and no month after the current one.
    for month in [
        "1899-12",
        "0000-01",
        "0001-06",
        &month_ago(0, -1),
        &month_ago(-1, 0),
        "9999-12",
    ] {
        let resp = send(&app.router, post("ranged_1", month)).await;
        assert_eq!(resp.status, 422, "{month}: {}", resp.body);
        assert_eq!(resp.code(), "validation_failed");
    }
    assert_eq!(written(&app).await, 0);
    let resp = send(&app.router, post("ranged_2", "1900-01")).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let resp = send(&app.router, post("ranged_3", &month_ago(0, 0))).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.code(), "under_minimum_age");
}

#[tokio::test]
async fn signup_malformed_bodies_spend_no_rate_budget() {
    let db = db_or_skip!();
    let app = app_with(db, &auth_cfg(), &real_rules());
    let attempt = |body: &Value| from("POST", SIGNUP, Some(body), None, peer(9));
    // Typos answer 422 without spending the address's budget of 2.
    for body in [
        signup_body("bad name", ADULT_MONTH),
        signup_body("ok_name", "1990-13"),
        signup_body("x", ADULT_MONTH),
    ] {
        assert_eq!(send(&app.router, attempt(&body)).await.status, 422);
    }
    assert_eq!(
        send(&app.router, attempt(&signup_body("budget_1", ADULT_MONTH)))
            .await
            .status,
        201
    );
    assert_eq!(
        send(&app.router, attempt(&signup_body("budget_2", ADULT_MONTH)))
            .await
            .status,
        201
    );
    assert_eq!(
        send(&app.router, attempt(&signup_body("budget_3", ADULT_MONTH)))
            .await
            .status,
        429
    );
}

fn burst_rules() -> Vec<sn_core::RateRule> {
    vec![
        rate_rule(RateAction::Signup, RateKeyKind::Ip, 1000, 1000),
        rate_rule(RateAction::Login, RateKeyKind::Ip, 30, 10),
        rate_rule(RateAction::Login, RateKeyKind::Name, 10, 5),
    ]
}

async fn burst_rows(app: &App, user: Option<i64>) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed_burst' \
         AND ($1::bigint IS NULL OR object_id = $1)",
    )
    .bind(user)
    .fetch_one(&app.db.owner)
    .await
    .unwrap()
}

/// Waits up to 5 s for `want` burst rows, then lets background writes settle for 500 ms more, so
/// a second row written late is seen too.
async fn settled_burst_rows(app: &App, user: Option<i64>, want: i64) -> i64 {
    for _ in 0..100 {
        if burst_rows(app, user).await >= want {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    burst_rows(app, user).await
}

fn wrong_login(name: &str, n: u32) -> Request<Body> {
    from(
        "POST",
        LOGIN,
        Some(&login_body(name, "wrong password!")),
        None,
        peer(n),
    )
}

#[tokio::test]
async fn login_failed_burst_audited_once_per_hour() {
    let db = db_or_skip!();
    let app = app_with(db, &auth_cfg(), &burst_rules());
    signup(&app, "burst_1").await;
    let uid = user_id(&app, "burst_1").await;
    for i in 0..5 {
        assert_eq!(
            send(&app.router, wrong_login("burst_1", 100 + i))
                .await
                .status,
            401
        );
    }
    // Many refusals by the username key within the hour give one audit row about the user.
    for i in 0..8 {
        assert_eq!(
            send(&app.router, wrong_login("BURST_1", 200 + i))
                .await
                .status,
            429
        );
    }
    assert_eq!(settled_burst_rows(&app, Some(uid), 1).await, 1);
    let row: (Option<i64>, String) = sqlx::query_as(
        "SELECT actor_id, object_type FROM audit_log WHERE action = 'auth.login_failed_burst'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(row, (None, "user".to_owned()));

    // The next refusal within the hour writes nothing more; the step after the hour is the
    // in-crate test burst_again_after_the_hour, which can forget the in-memory cache.
    assert_eq!(
        send(&app.router, wrong_login("burst_1", 300)).await.status,
        429
    );
    assert_eq!(settled_burst_rows(&app, Some(uid), 1).await, 1);
}

#[tokio::test]
async fn login_failed_burst_not_for_unknown_or_address_refusals() {
    let db = db_or_skip!();
    let app = app_with(db, &auth_cfg(), &burst_rules());
    signup(&app, "burst_2").await;
    signup(&app, "burst_3").await;
    let known = user_id(&app, "burst_3").await;

    // A username nobody has, refused by its username key: nothing is written.
    for i in 0..5 {
        assert_eq!(
            send(&app.router, wrong_login("ghost_user", 100 + i))
                .await
                .status,
            401
        );
    }
    let ghost = send(&app.router, wrong_login("ghost_user", 110)).await;
    assert_eq!(ghost.status, 429);

    // A known user refused by the username key answers exactly like the unknown one.
    for i in 0..5 {
        assert_eq!(
            send(&app.router, wrong_login("burst_3", 200 + i))
                .await
                .status,
            401
        );
    }
    let real = send(&app.router, wrong_login("burst_3", 210)).await;
    assert_eq!((real.status, &real.body), (ghost.status, &ghost.body));
    assert_eq!(real.headers, ghost.headers);

    // A known user refused by the address key alone: nothing is written.
    for i in 0..10 {
        let resp = send(&app.router, wrong_login(&format!("filler_{i}"), 300)).await;
        assert_eq!(resp.status, 401);
    }
    assert_eq!(
        send(&app.router, wrong_login("burst_2", 300)).await.status,
        429
    );

    assert_eq!(settled_burst_rows(&app, Some(known), 1).await, 1);
    assert_eq!(burst_rows(&app, None).await, 1, "only burst_3 is audited");
}

#[tokio::test]
async fn text_fields_refuse_bidi_and_separators() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "bidi_1").await;
    // One accepted and one refused example per class.
    let accepted = [
        "family \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        "\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}",
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}",
        "zw\u{200C}nj",
        "ltr\u{200E}mark",
        "rtl\u{200F}mark",
    ];
    let refused = [
        "embed\u{202A}x",
        "embed\u{202B}x",
        "pop\u{202C}x",
        "override\u{202D}x",
        "override\u{202E}x",
        "isolate\u{2066}x",
        "isolate\u{2067}x",
        "isolate\u{2068}x",
        "pop\u{2069}x",
        "line\u{2028}sep",
        "para\u{2029}sep",
        "bom\u{FEFF}x",
    ];
    for field in ["display_name", "bio"] {
        for value in accepted {
            let resp = send(
                &app.router,
                request("PATCH", ME, Some(&json!({ field: value })), Some(&sid)),
            )
            .await;
            assert_eq!(resp.status, 200, "{field} {value:?}: {}", resp.body);
        }
        for value in refused {
            let resp = send(
                &app.router,
                request("PATCH", ME, Some(&json!({ field: value })), Some(&sid)),
            )
            .await;
            assert_eq!(resp.status, 422, "{field} {value:?}: {}", resp.body);
            assert_eq!(resp.code(), "validation_failed");
        }
    }
}

/// A body that is a JSON array of the fields in order is refused: bodies are objects.
#[tokio::test]
async fn array_body_400() {
    let app = app(db_or_skip!());
    signup(&app, "array_1").await;
    let resp = send(
        &app.router,
        request(
            "POST",
            LOGIN,
            Some(&json!(["array_1", "wrong password"])),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status, 400, "{}", resp.body);
}
