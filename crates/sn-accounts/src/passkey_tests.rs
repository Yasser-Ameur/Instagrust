//! Tests of the passkey routes that need the crate's private parts: the challenge cache's clock.

use std::time::Duration;

use axum::Router;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_core::{Config, SignupMode};
use tower::ServiceExt;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

use sha2::{Digest, Sha256};

use crate::challenges::CHALLENGE_TTL;
use crate::tests::{open_rules, post, setup_full, signup_body};

const ORIGIN: &str = "https://app.example.org";

async fn call(router: &Router, path: &str, body: &Value) -> (u16, Value) {
    let resp = router.clone().oneshot(post(path, body, 7)).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn signup_start(router: &Router, username: &str, invite: Option<&str>) -> (Value, Value) {
    let mut body = signup_body(username, invite);
    body.as_object_mut().unwrap().remove("password");
    let (status, started) = call(router, "/api/v1/auth/signup/passkey/start", &body).await;
    assert_eq!(status, 200, "{started}");
    (started["challenge_id"].clone(), started["options"].clone())
}

/// Answers creation options with the software authenticator, which refuses to be asked for a
/// discoverable credential, so that request is taken off its copy of the options.
fn register(auth: &mut SoftPasskey, options: &Value) -> Value {
    let mut asked = options.clone();
    asked["authenticatorSelection"]["requireResidentKey"] = json!(false);
    let ccr: CreationChallengeResponse =
        serde_json::from_value(json!({ "publicKey": asked })).unwrap();
    let reg = auth
        .do_registration(Url::parse(ORIGIN).unwrap(), ccr)
        .unwrap();
    serde_json::to_value(&reg).unwrap()
}

async fn signup_finish(router: &Router, challenge: &Value, credential: &Value) -> u16 {
    let body = json!({ "challenge_id": challenge, "credential": credential });
    call(router, "/api/v1/auth/signup/passkey/finish", &body)
        .await
        .0
}

#[tokio::test]
async fn challenge_expires() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (accounts, router) =
        setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let challenges = &accounts.inner.sealer;
    let mut auth = SoftPasskey::new(true);

    // Answered just inside 5 minutes, a sign up finishes.
    let (challenge, options) = signup_start(&router, "in_time", None).await;
    challenges.age(CHALLENGE_TTL - Duration::from_secs(5));
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 201);
    let registered = credential["id"].clone();

    // Answered after 5 minutes, it answers 404 and writes nothing.
    let (challenge, options) = signup_start(&router, "too_late", None).await;
    challenges.age(CHALLENGE_TTL);
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 404);
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(users, 1);
    // An expired challenge is gone: answering again within no time still finds nothing.
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 404);

    // A sign in challenge expires alike, with the passkey that signed up in time.
    let (status, started) = call(&router, "/api/v1/auth/login/passkey/start", &json!({})).await;
    assert_eq!(status, 200, "{started}");
    challenges.age(CHALLENGE_TTL);
    let mut options = started["options"].clone();
    options["allowCredentials"] = json!([{ "type": "public-key", "id": registered }]);
    let rcr: RequestChallengeResponse =
        serde_json::from_value(json!({ "publicKey": options })).unwrap();
    let assertion = auth
        .do_authentication(Url::parse(ORIGIN).unwrap(), rcr)
        .unwrap();
    let body = json!({ "challenge_id": started["challenge_id"], "credential": assertion });
    let (status, answer) = call(&router, "/api/v1/auth/login/passkey/finish", &body).await;
    assert_eq!(status, 404, "{answer}");
}

/// The sign up finish checks the terms and the sign up mode again, against a ceremony kept from
/// a start that saw other ones.
#[tokio::test]
async fn signup_finish_rechecks_terms_and_mode() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Invite;
    let (accounts, router) =
        setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let code = "ABCD0123EFGH4567";
    sqlx::query("INSERT INTO invite_codes (code_hash) VALUES ($1)")
        .bind(Sha256::digest(code.as_bytes()).to_vec())
        .execute(&db.owner)
        .await
        .unwrap();
    let mut auth = SoftPasskey::new(true);
    let kept = |challenge: &Value| challenge.as_str().unwrap().to_owned();

    // Terms that are no longer the current ones: 422, nothing written.
    let (challenge, options) = signup_start(&router, "old_terms", Some(code)).await;
    let challenge = json!(accounts.alter_signup(&kept(&challenge), cfg.terms_version - 1, true));
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 422);

    // No invite while sign up needs one: 403, nothing written.
    let (challenge, options) = signup_start(&router, "no_invite", Some(code)).await;
    let challenge = json!(accounts.alter_signup(&kept(&challenge), cfg.terms_version, false));
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 403);
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(users, 0);

    // Unchanged, it signs up.
    let (challenge, options) = signup_start(&router, "current", Some(code)).await;
    let challenge = json!(accounts.alter_signup(&kept(&challenge), cfg.terms_version, true));
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 201);
}

/// A visitor token is sealed under a key of its process: another process (a restart) refuses it.
#[tokio::test]
async fn a_visitor_token_does_not_outlive_its_process() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (_, first) = setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let (_, restarted) = setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let mut auth = SoftPasskey::new(true);
    let (challenge, options) = signup_start(&first, "restarted", None).await;
    let credential = register(&mut auth, &options);
    assert_eq!(
        signup_finish(&restarted, &challenge, &credential).await,
        404
    );
    assert_eq!(signup_finish(&first, &challenge, &credential).await, 201);
}

/// A verified registration sent again with a token resealed for another username and user id
/// creates nothing: the credential id is taken, so the write conflicts.
#[tokio::test]
async fn a_replayed_registration_makes_no_second_user() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (accounts, router) =
        setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let mut auth = SoftPasskey::new(true);
    let (challenge, options) = signup_start(&router, "original", None).await;
    let credential = register(&mut auth, &options);
    assert_eq!(signup_finish(&router, &challenge, &credential).await, 201);
    let renamed = accounts.rename_signup(challenge.as_str().unwrap(), "impostor");
    let body = json!({ "challenge_id": renamed, "credential": credential });
    let (status, answer) = call(&router, "/api/v1/auth/signup/passkey/finish", &body).await;
    assert_eq!(status, 409, "{answer}");
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(users, 1);
}

const LOGIN_START: &str = "/api/v1/auth/login/passkey/start";
const LOGIN_FINISH: &str = "/api/v1/auth/login/passkey/finish";

/// Signs `username` up with `auth`; returns the credential id and the user handle.
async fn signed_up(router: &Router, auth: &mut SoftPasskey, username: &str) -> (Value, Value) {
    let (challenge, options) = signup_start(router, username, None).await;
    let credential = register(auth, &options);
    assert_eq!(signup_finish(router, &challenge, &credential).await, 201);
    (credential["id"].clone(), options["user"]["id"].clone())
}

/// Starts a sign in and answers it with `auth`, as a discoverable credential does; returns the
/// token and the answer.
async fn sign_in_answer(
    router: &Router,
    auth: &mut SoftPasskey,
    (id, handle): &(Value, Value),
) -> (String, Value) {
    let (status, started) = call(router, LOGIN_START, &json!({})).await;
    assert_eq!(status, 200, "{started}");
    let mut options = started["options"].clone();
    options["allowCredentials"] = json!([{ "type": "public-key", "id": id }]);
    let rcr: RequestChallengeResponse =
        serde_json::from_value(json!({ "publicKey": options })).unwrap();
    let assertion = auth
        .do_authentication(Url::parse(ORIGIN).unwrap(), rcr)
        .unwrap();
    let mut assertion = serde_json::to_value(&assertion).unwrap();
    assertion["response"]["userHandle"] = handle.clone();
    let token = started["challenge_id"].as_str().unwrap().to_owned();
    (token, assertion)
}

async fn sign_in_finish(router: &Router, token: &str, assertion: &Value) -> u16 {
    let body = json!({ "challenge_id": token, "credential": assertion });
    call(router, LOGIN_FINISH, &body).await.0
}

async fn live_sessions(db: &sn_db::testing::TestDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE ended_at IS NULL")
        .fetch_one(&db.owner)
        .await
        .unwrap()
}

/// A passkey last used by another process at the very microsecond a token of this process was
/// issued counts as used since that token: the finish is refused.
#[tokio::test]
async fn a_use_elsewhere_at_the_issue_microsecond_refuses_the_token() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (accounts, router) =
        setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let mut auth = SoftPasskey::new(true);
    let key = signed_up(&router, &mut auth, "same_microsecond").await;
    let (token, assertion) = sign_in_answer(&router, &mut auth, &key).await;
    let issued = accounts
        .inner
        .sealer
        .open::<webauthn_rs::prelude::DiscoverableAuthentication>(
            crate::sealed::Kind::Login,
            &token,
        )
        .unwrap()
        .issued_unix_us;
    // Another process signed in with it at that microsecond; its counter and the one before are
    // 0, so only the time can refuse this finish.
    sqlx::query(
        "UPDATE passkeys SET last_sealer = $1, \
                last_used_at = timestamptz 'epoch' + $2 * interval '1 microsecond', \
                passkey = jsonb_set(passkey, '{cred,counter}', '0'), prior_counter = 0",
    )
    .bind(accounts.inner.sealer.id().wrapping_add(1))
    .bind(issued)
    .execute(&db.owner)
    .await
    .unwrap();
    let sessions = live_sessions(&db).await;
    assert_eq!(sign_in_finish(&router, &token, &assertion).await, 409);
    assert_eq!(live_sessions(&db).await, sessions);
}

/// The clock goes back this far in the tests below: 3 s.
const STEP_BACK_US: i64 = 3_000_000;

/// Moves the recorded uses of every passkey `by_us` later, as uses recorded before the clock went
/// back by that much are, compared with the clock after it.
async fn uses_recorded_before_the_step(db: &sn_db::testing::TestDb, by_us: i64) {
    sqlx::query(
        "UPDATE passkeys SET last_used_at = last_used_at + $1 * interval '1 microsecond', \
                prior_used_at = prior_used_at + $1 * interval '1 microsecond'",
    )
    .bind(by_us)
    .execute(&db.owner)
    .await
    .unwrap();
}

async fn clone_rows(db: &sn_db::testing::TestDb) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'auth.passkey_clone_suspected'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap()
}

async fn counters_to_zero(db: &sn_db::testing::TestDb) {
    sqlx::query(
        "UPDATE passkeys SET passkey = jsonb_set(passkey, '{cred,counter}', '0'), prior_counter = 0",
    )
    .execute(&db.owner)
    .await
    .unwrap();
}

/// Two sign in tabs are started, the clock goes back 3 s, and both finish, the later signed one
/// first: each answers 409 to try again, no clone is recorded and nobody is signed in.
#[tokio::test]
async fn sign_in_tabs_across_a_clock_step_back_are_retried_not_clones() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (accounts, router) =
        setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let mut auth = SoftPasskey::new(true);
    let key = signed_up(&router, &mut auth, "two_tabs_stepped").await;
    let (first, first_answer) = sign_in_answer(&router, &mut auth, &key).await;
    let (second, second_answer) = sign_in_answer(&router, &mut auth, &key).await;
    // Both tokens were issued before the clock went back.
    let first = accounts.reseal_login_ahead(&first, STEP_BACK_US);
    let second = accounts.reseal_login_ahead(&second, STEP_BACK_US);
    let (sessions, clones) = (live_sessions(&db).await, clone_rows(&db).await);

    assert_eq!(sign_in_finish(&router, &second, &second_answer).await, 409);
    assert_eq!(sign_in_finish(&router, &first, &first_answer).await, 409);
    assert_eq!(clone_rows(&db).await, clones);
    assert_eq!(live_sessions(&db).await, sessions);
}

/// A finish at process A signs in and the clock goes back 3 s. A sign in at process B and a
/// replay of A's recorded finish at A both answer 409: no clone recorded and nobody signed in,
/// with the counter kept and with a passkey that keeps it at 0. Without the rule, B signs in and
/// the replay is taken for a clone, or, at counter 0, signs in.
#[tokio::test]
async fn a_replay_across_a_clock_step_back_is_refused_without_a_clone() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    for zero in [false, true] {
        let (a_accounts, a) =
            setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
        let (_, b) = setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
        let mut auth = SoftPasskey::new(true);
        let key = signed_up(&a, &mut auth, &format!("stepped_replay_{zero}")).await;
        let (token, answer) = sign_in_answer(&a, &mut auth, &key).await;
        assert_eq!(sign_in_finish(&a, &token, &answer).await, 200);
        if zero {
            counters_to_zero(&db).await;
        }
        // The clock goes back: A's token and A's use were before it.
        let token = a_accounts.reseal_login_ahead(&token, STEP_BACK_US);
        uses_recorded_before_the_step(&db, STEP_BACK_US).await;
        let (sessions, clones) = (live_sessions(&db).await, clone_rows(&db).await);
        // B's sign in waits too: A's use is after B's now.
        let (b_token, b_answer) = sign_in_answer(&b, &mut auth, &key).await;
        assert_eq!(
            sign_in_finish(&b, &b_token, &b_answer).await,
            409,
            "zero {zero}"
        );

        assert_eq!(
            sign_in_finish(&a, &token, &answer).await,
            409,
            "zero {zero}"
        );
        assert_eq!(clone_rows(&db).await, clones, "zero {zero}");
        assert_eq!(live_sessions(&db).await, sessions, "zero {zero}");
    }
}

/// A passkey signs in, the clock goes back 3 s, and it signs in again with a fresh token: 409
/// until the clock is past its last use, and nobody is signed in.
#[tokio::test]
async fn a_sign_in_after_a_clock_step_back_waits_for_the_last_use() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    let (_, router) = setup_full(db.app.clone(), &cfg, &open_rules(), sn_core::Metrics::new());
    let mut auth = SoftPasskey::new(true);
    let key = signed_up(&router, &mut auth, "used_then_stepped").await;
    let (token, answer) = sign_in_answer(&router, &mut auth, &key).await;
    assert_eq!(sign_in_finish(&router, &token, &answer).await, 200);
    uses_recorded_before_the_step(&db, STEP_BACK_US).await;
    let sessions = live_sessions(&db).await;

    let (token, answer) = sign_in_answer(&router, &mut auth, &key).await;
    assert_eq!(sign_in_finish(&router, &token, &answer).await, 409);
    assert_eq!(live_sessions(&db).await, sessions);
}
