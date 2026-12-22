#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Passkeys: sign up and sign in with a passkey, the passkey step up, and adding, listing and
//! removing passkeys (DESIGN 4.4.3), through the routes with a software authenticator.

mod common;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sn_db::db_or_skip;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Url,
};

use common::*;

const SIGNUP_START: &str = "/api/v1/auth/signup/passkey/start";
const SIGNUP_FINISH: &str = "/api/v1/auth/signup/passkey/finish";
const LOGIN_START: &str = "/api/v1/auth/login/passkey/start";
const LOGIN_FINISH: &str = "/api/v1/auth/login/passkey/finish";
const STEP_UP_START: &str = "/api/v1/me/step-up/passkey/start";
const STEP_UP_FINISH: &str = "/api/v1/me/step-up/passkey/finish";
const PASSKEYS: &str = "/api/v1/me/passkeys";
const ADD_START: &str = "/api/v1/me/passkeys/start";
const ADD_FINISH: &str = "/api/v1/me/passkeys/finish";
const CODES: &str = "/api/v1/me/recovery-codes";
const PASSWORD_ROUTE: &str = "/api/v1/me/password";
const EVENTS: &str = "/api/v1/me/security-events";
const ME: &str = "/api/v1/me";
/// `auth.rp_origin` of the test configuration (`deploy/config.example.toml`).
const ORIGIN: &str = "https://app.example.org";
/// A subdomain of the relying party: the authenticator signs for it, the server must refuse it.
const SUBDOMAIN: &str = "https://evil.app.example.org";

/// A software authenticator that reports user verification, with what it registered.
struct Device {
    auth: SoftPasskey,
    /// The credential id (base64url) and user handle (base64url) of each registration.
    keys: Vec<(String, String)>,
}

impl Device {
    fn new() -> Device {
        Device {
            auth: SoftPasskey::new(true),
            keys: Vec::new(),
        }
    }

    /// Answers creation options from `origin` and remembers the credential, as a browser with
    /// an authenticator that keeps discoverable credentials does: the software authenticator
    /// refuses to be asked for one, so the request is taken off its copy of the options, and the
    /// answer reports `credProps.rk` true, as the browser would.
    fn register_from(&mut self, options: &Value, origin: &str) -> Value {
        let mut asked = options.clone();
        if let Some(selection) = asked["authenticatorSelection"].as_object_mut() {
            selection.remove("residentKey");
            selection.insert("requireResidentKey".to_owned(), json!(false));
        }
        let ccr: CreationChallengeResponse =
            serde_json::from_value(json!({ "publicKey": asked })).unwrap();
        let reg: RegisterPublicKeyCredential = self
            .auth
            .do_registration(Url::parse(origin).unwrap(), ccr)
            .unwrap();
        let handle = options["user"]["id"].as_str().unwrap().to_owned();
        self.keys.push((reg.id.clone(), handle));
        let mut answer = serde_json::to_value(&reg).unwrap();
        answer["extensions"] = json!({ "credProps": { "rk": true } });
        answer
    }

    fn register(&mut self, options: &Value) -> Value {
        self.register_from(options, ORIGIN)
    }

    /// The last credential id registered.
    fn credential_id(&self) -> String {
        self.keys.last().unwrap().0.clone()
    }

    /// Answers request options with credential `key` from `origin`. With `discoverable`, the
    /// credential is chosen by the authenticator and the answer names the user, as a discoverable
    /// credential does: the options carry no credential list, so one is put in for the software
    /// authenticator, and the user handle is added to the answer (it is not signed).
    fn assert_from(
        &mut self,
        options: &Value,
        key: usize,
        origin: &str,
        discoverable: bool,
    ) -> Value {
        let (credential_id, handle) = self.keys[key].clone();
        let mut options = options.clone();
        if discoverable {
            options["allowCredentials"] = json!([{ "type": "public-key", "id": credential_id }]);
        }
        let rcr: RequestChallengeResponse =
            serde_json::from_value(json!({ "publicKey": options })).unwrap();
        let cred: PublicKeyCredential = self
            .auth
            .do_authentication(Url::parse(origin).unwrap(), rcr)
            .unwrap();
        let mut cred = serde_json::to_value(&cred).unwrap();
        if discoverable {
            cred["response"]["userHandle"] = json!(handle);
        }
        cred
    }
}

fn passkey_signup_body(username: &str) -> Value {
    let mut body = signup_body(username, ADULT_MONTH);
    body.as_object_mut().unwrap().remove("password");
    body
}

async fn post(app: &App, path: &str, body: &Value, sid: Option<&str>) -> Resp {
    send(&app.router, request("POST", path, Some(body), sid)).await
}

async fn get(app: &App, path: &str, sid: &str) -> Resp {
    send(&app.router, request("GET", path, None, Some(sid))).await
}

/// Starts a ceremony and returns the challenge id and the options.
async fn start(app: &App, path: &str, body: &Value, sid: Option<&str>) -> (Value, Value) {
    let resp = post(app, path, body, sid).await;
    assert_eq!(resp.status, 200, "{path}: {}", resp.body);
    assert!(resp.body["challenge_id"].is_string(), "{}", resp.body);
    (
        resp.body["challenge_id"].clone(),
        resp.body["options"].clone(),
    )
}

async fn finish(
    app: &App,
    path: &str,
    challenge: &Value,
    credential: &Value,
    sid: Option<&str>,
) -> Resp {
    post(
        app,
        path,
        &json!({ "challenge_id": challenge, "credential": credential }),
        sid,
    )
    .await
}

/// Signs `username` up with a new passkey of `device`; returns the session token.
async fn passkey_signup(app: &App, device: &mut Device, username: &str) -> String {
    let (challenge, options) = start(app, SIGNUP_START, &passkey_signup_body(username), None).await;
    let credential = device.register(&options);
    let resp = finish(app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    resp.sid().unwrap()
}

/// Signs in with passkey `key` of `device`.
async fn passkey_login(app: &App, device: &mut Device, key: usize) -> Resp {
    let (challenge, options) = start(app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, key, ORIGIN, true);
    finish(app, LOGIN_FINISH, &challenge, &credential, None).await
}

/// A passkey step up on session `sid` with passkey `key` of `device`.
async fn step_up(app: &App, device: &mut Device, key: usize, sid: &str) -> Resp {
    let (challenge, options) = start(app, STEP_UP_START, &json!({}), Some(sid)).await;
    let credential = device.assert_from(&options, key, ORIGIN, false);
    finish(app, STEP_UP_FINISH, &challenge, &credential, Some(sid)).await
}

/// Adds a passkey of `device` named `name` on session `sid`, with `password` as the step up.
async fn add_passkey(
    app: &App,
    device: &mut Device,
    sid: &str,
    name: &str,
    password: Option<&str>,
) -> Resp {
    let (challenge, options) = start(
        app,
        ADD_START,
        &json!({ "name": name, "password": password }),
        Some(sid),
    )
    .await;
    let credential = device.register(&options);
    finish(app, ADD_FINISH, &challenge, &credential, Some(sid)).await
}

/// `DELETE /me/passkeys/{credential_id}` on session `sid`, with `password` as its step up.
async fn remove_passkey(app: &App, credential_id: &str, sid: &str, password: Option<&str>) -> Resp {
    let path = format!("{PASSKEYS}/{credential_id}");
    let body = json!({ "password": password });
    send(
        &app.router,
        request("DELETE", &path, Some(&body), Some(sid)),
    )
    .await
}

async fn regenerate(app: &App, sid: &str, password: Option<&str>) -> Resp {
    post(app, CODES, &json!({ "password": password }), Some(sid)).await
}

async fn audit_details(app: &App, uid: i64, action: &str) -> Vec<Value> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT detail::text FROM audit_log WHERE object_type = 'user' AND object_id = $1 \
         AND action = $2 ORDER BY id",
    )
    .bind(uid)
    .bind(action)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    rows.iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect()
}

async fn passkey_count(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM passkeys WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

async fn set_stepped_up(app: &App, sid: &str, minutes_ago: i32) {
    sqlx::query(
        "UPDATE sessions SET stepped_up_at = now() - make_interval(mins => $2) \
         WHERE token_hash = $1",
    )
    .bind(sha256(sid.as_bytes()))
    .bind(minutes_ago)
    .execute(&app.db.owner)
    .await
    .unwrap();
}

async fn stepped_up_set(app: &App, sid: &str) -> bool {
    sqlx::query_scalar("SELECT stepped_up_at IS NOT NULL FROM sessions WHERE token_hash = $1")
        .bind(sha256(sid.as_bytes()))
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

#[tokio::test]
async fn passkey_signup_and_login() {
    let app = app(db_or_skip!());
    let mut device = Device::new();

    let resp = post(&app, SIGNUP_START, &passkey_signup_body("keyed_1"), None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let challenge = resp.body["challenge_id"].clone();
    let options = resp.body["options"].clone();
    assert_eq!(options["rp"]["id"], "app.example.org", "{options}");
    assert_eq!(options["user"]["name"], "keyed_1");
    assert_eq!(
        options["authenticatorSelection"]["userVerification"], "required",
        "{options}"
    );
    // Nothing is written before the passkey answers.
    assert_eq!(count(&app, "users").await, 0);

    let credential = device.register(&options);
    let resp = finish(&app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    assert_eq!(resp.body["me"]["user"]["username"], "keyed_1");
    assert_eq!(resp.body["me"]["has_password"], false);
    assert_eq!(resp.body["recovery_codes"].as_array().unwrap().len(), 10);
    assert_eq!(resp.headers["cache-control"], "no-store");
    let sid = resp.sid().unwrap();
    let uid = user_id(&app, "keyed_1").await;

    // The identity uploaded at start is written by finish, with the user and the passkey.
    let identity: (Vec<u8>, Vec<u8>, Vec<u8>, i64) = sqlx::query_as(
        "SELECT identity_key, escrow, escrow_salt, seq FROM identities WHERE user_id = $1",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(identity, (vec![7u8; 32], vec![9u8; 48], vec![5u8; 16], 1));
    assert_eq!(passkey_count(&app, uid).await, 1);
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT credential_id FROM passkeys WHERE user_id = $1")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(stored), device.credential_id());
    assert_eq!(count(&app, "password_credentials").await, 0);
    assert_eq!(count(&app, "recovery_codes").await, 10);
    assert_eq!(
        audit_details(&app, uid, "auth.signup").await,
        vec![json!({})]
    );
    assert_eq!(
        audit_details(&app, uid, "identity.set").await,
        vec![json!({ "seq": 1 })]
    );
    assert_eq!(get(&app, ME, &sid).await.status, 200);

    // A token serves once: another answer to it would make the user it made already, so the
    // write conflicts and nothing is added.
    let other = Device::new().register(&options);
    let again = finish(&app, SIGNUP_FINISH, &challenge, &other, None).await;
    assert_eq!(
        (again.status, again.code()),
        (409, "conflict"),
        "{}",
        again.body
    );
    assert_eq!(count(&app, "users").await, 1);
    // The name is taken now.
    let resp = post(&app, SIGNUP_START, &passkey_signup_body("KEYED_1"), None).await;
    assert_eq!((resp.status, resp.code()), (409, "username_taken"));

    // Sign in with no username: the authenticator names the user.
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    assert_eq!(options["userVerification"], "required", "{options}");
    assert!(
        options["allowCredentials"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{options}"
    );
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["me"]["user"]["username"], "keyed_1");
    assert_eq!(resp.headers["cache-control"], "no-store");
    let second = resp.sid().unwrap();
    assert_ne!(second, sid);
    assert_eq!(get(&app, ME, &second).await.status, 200);
    assert_eq!(
        audit_details(&app, uid, "auth.login").await,
        vec![json!({ "method": "passkey" })]
    );
    let used: bool =
        sqlx::query_scalar("SELECT last_used_at IS NOT NULL FROM passkeys WHERE user_id = $1")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert!(used);
    // The login token serves once too: the passkey row holds the last token it accepted.
    let again = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!(
        (again.status, again.code()),
        (409, "conflict"),
        "{}",
        again.body
    );

    // An assertion made for another origin, even a subdomain of the relying party, is refused.
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, SUBDOMAIN, true);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    assert!(resp.sid().is_none());
    // An answer that names another user for this credential is refused.
    let mut other = Device::new();
    passkey_signup(&app, &mut other, "keyed_2").await;
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let mut credential = device.assert_from(&options, 0, ORIGIN, true);
    credential["response"]["userHandle"] = json!(other.keys[0].1);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    // A credential the server never registered is refused alike.
    let mut stranger = Device::new();
    let (_, options) = start(&app, SIGNUP_START, &passkey_signup_body("keyed_3"), None).await;
    stranger.register(&options);
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = stranger.assert_from(&options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    // A sign up whose passkey answered for another origin writes nothing.
    let (challenge, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("keyed_4"), None).await;
    let credential = Device::new().register_from(&options, SUBDOMAIN);
    let resp = finish(&app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!((resp.status, resp.code()), (422, "validation_failed"));
    assert_eq!(count(&app, "users").await, 2);
}

#[tokio::test]
async fn passkey_step_up_window() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "stepped_1").await;
    let uid = user_id(&app, "stepped_1").await;

    // A fresh session alone passes no step up.
    assert_eq!(regenerate(&app, &sid, None).await.status, 403);
    let resp = step_up(&app, &mut device, 0, &sid).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert!(stepped_up_set(&app, &sid).await);
    assert_eq!(
        audit_details(&app, uid, "auth.step_up").await,
        vec![json!({ "method": "passkey" })]
    );
    // The assertion passes step up for 10 minutes, then not.
    assert_eq!(regenerate(&app, &sid, None).await.status, 200);
    set_stepped_up(&app, &sid, 9).await;
    assert_eq!(regenerate(&app, &sid, None).await.status, 200);
    set_stepped_up(&app, &sid, 11).await;
    let resp = regenerate(&app, &sid, None).await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    // Another assertion opens a new window.
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    assert_eq!(regenerate(&app, &sid, None).await.status, 200);
}

#[tokio::test]
async fn passkey_add_requires_step_up() {
    let app = app(db_or_skip!());
    let sid = signup(&app, "adder_1").await;
    let uid = user_id(&app, "adder_1").await;
    let mut device = Device::new();

    // A fresh session alone cannot add a passkey, and a wrong password neither.
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "laptop", "password": null }),
        Some(&sid),
    )
    .await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "laptop", "password": "not my password" }),
        Some(&sid),
    )
    .await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    assert_eq!(passkey_count(&app, uid).await, 0);

    // With the password it is added, listed and audited as a security event.
    let resp = add_passkey(&app, &mut device, &sid, "laptop", Some(PASSWORD)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let list = get(&app, PASSKEYS, &sid).await;
    assert_eq!(list.status, 200, "{}", list.body);
    let items = list.body.as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", list.body);
    assert_eq!(items[0]["credential_id"], device.credential_id());
    assert_eq!(items[0]["name"], "laptop");
    assert!(items[0]["created_at"].is_string());
    assert!(items[0]["last_used_at"].is_null());
    let events = get(&app, EVENTS, &sid).await;
    assert_eq!(events.body["items"][0]["action"], "auth.passkey_added");
    // The new passkey signs in.
    assert_eq!(passkey_login(&app, &mut device, 0).await.status, 200);

    // The step up must still hold when the passkey is written: a passkey step up that ends
    // between start and finish adds nothing.
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let (challenge, options) = start(
        &app,
        ADD_START,
        &json!({ "name": "phone", "password": null }),
        Some(&sid),
    )
    .await;
    let credential = Device::new().register(&options);
    set_stepped_up(&app, &sid, 11).await;
    let resp = finish(&app, ADD_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    assert_eq!(passkey_count(&app, uid).await, 1);
    // A challenge started on one session does not finish on another.
    let other = passkey_login(&app, &mut device, 0).await.sid().unwrap();
    let (challenge, options) = start(
        &app,
        ADD_START,
        &json!({ "name": "phone", "password": PASSWORD }),
        Some(&sid),
    )
    .await;
    let credential = Device::new().register(&options);
    let resp = finish(&app, ADD_FINISH, &challenge, &credential, Some(&other)).await;
    assert_eq!(resp.status, 404, "{}", resp.body);
    assert_eq!(passkey_count(&app, uid).await, 1);
    // Names follow the rules of display names.
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "x".repeat(65), "password": PASSWORD }),
        Some(&sid),
    )
    .await;
    assert_eq!(resp.status, 422);
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "bad\u{202E}name", "password": PASSWORD }),
        Some(&sid),
    )
    .await;
    assert_eq!(resp.status, 422);
}

#[tokio::test]
async fn step_up_required() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "keystep_1").await;
    let other = passkey_login(&app, &mut device, 0).await.sid().unwrap();
    let uid = user_id(&app, "keystep_1").await;

    // Without a password or a passkey step up on this session, nothing that needs step up runs.
    let resp = regenerate(&app, &sid, None).await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    let resp = post(
        &app,
        PASSWORD_ROUTE,
        &json!({ "current_password": null, "new_password": "a first long password" }),
        Some(&sid),
    )
    .await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "x", "password": null }),
        Some(&sid),
    )
    .await;
    assert_eq!((resp.status, resp.code()), (403, "step_up_required"));
    // A user without a password cannot step up with one.
    let resp = regenerate(&app, &sid, Some(PASSWORD)).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));

    // A step up on another session of the user does not count for this one.
    assert_eq!(step_up(&app, &mut device, 0, &other).await.status, 204);
    assert_eq!(regenerate(&app, &sid, None).await.status, 403);
    // A challenge started on the other session does not finish on this one.
    let (challenge, options) = start(&app, STEP_UP_START, &json!({}), Some(&other)).await;
    let credential = device.assert_from(&options, 0, ORIGIN, false);
    let resp = finish(&app, STEP_UP_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!(resp.status, 404, "{}", resp.body);
    assert!(!stepped_up_set(&app, &sid).await);
    // Another user's passkey does not step this user up.
    let mut stranger = Device::new();
    passkey_signup(&app, &mut stranger, "keystep_2").await;
    let (challenge, options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    let mut options = options;
    options["allowCredentials"] = json!([{ "type": "public-key", "id": stranger.credential_id() }]);
    let credential = stranger.assert_from(&options, 0, ORIGIN, false);
    let resp = finish(&app, STEP_UP_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    // An assertion for another origin does not either.
    let (challenge, options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    let credential = device.assert_from(&options, 0, SUBDOMAIN, false);
    let resp = finish(&app, STEP_UP_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    assert!(!stepped_up_set(&app, &sid).await);
    assert_eq!(regenerate(&app, &sid, None).await.status, 403);

    // A passkey assertion on this session passes, a first password included.
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    assert_eq!(regenerate(&app, &sid, None).await.status, 200);
    let resp = post(
        &app,
        PASSWORD_ROUTE,
        &json!({ "current_password": null, "new_password": "a first long password" }),
        Some(&sid),
    )
    .await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(count(&app, "password_credentials").await, 1);
    assert_eq!(
        audit_details(&app, uid, "auth.password_changed")
            .await
            .len(),
        1
    );
}

#[tokio::test]
async fn last_factor_not_removable() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "lastkey_1").await;
    let uid = user_id(&app, "lastkey_1").await;
    let first = device.credential_id();

    // The only passkey of a user without a password is the last sign in factor.
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let resp = remove_passkey(&app, &first, &sid, None).await;
    assert_eq!((resp.status, resp.code()), (409, "conflict"));
    assert_eq!(passkey_count(&app, uid).await, 1);
    // Unknown and malformed ids answer 404.
    assert_eq!(
        remove_passkey(&app, "AAAAAAAA", &sid, None).await.status,
        404
    );
    assert_eq!(
        remove_passkey(&app, "not!base64", &sid, None).await.status,
        404
    );

    // With a second passkey, either can go, and then the other is the last.
    let mut second = Device::new();
    let resp = add_passkey(&app, &mut second, &sid, "spare", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let resp = remove_passkey(&app, &first, &sid, None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(passkey_count(&app, uid).await, 1);
    assert_eq!(
        audit_details(&app, uid, "auth.passkey_removed").await.len(),
        1
    );
    // The removal ended this session's step up.
    set_stepped_up(&app, &sid, 0).await;
    let resp = remove_passkey(&app, &second.credential_id(), &sid, None).await;
    assert_eq!((resp.status, resp.code()), (409, "conflict"));
    // The removed passkey no longer signs in.
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!(resp.status, 401, "{}", resp.body);

    // Another user's passkey answers 404 and stays.
    let intruder = signup(&app, "lastkey_2").await;
    let resp = remove_passkey(&app, &second.credential_id(), &intruder, Some(PASSWORD)).await;
    assert_eq!(resp.status, 404);
    assert_eq!(passkey_count(&app, uid).await, 1);

    // A user with a password may remove every passkey: the password stays a factor.
    let mut third = Device::new();
    let resp = add_passkey(&app, &mut third, &intruder, "only", Some(PASSWORD)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let resp = remove_passkey(&app, &third.credential_id(), &intruder, Some(PASSWORD)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
}

/// Sets the signature counter stored with the user's passkeys, as a copy of the authenticator
/// that had been used more often would leave it.
async fn set_stored_counter(app: &App, uid: i64, counter: i64) {
    sqlx::query(
        "UPDATE passkeys SET passkey = jsonb_set(passkey, '{cred,counter}', to_jsonb($2::bigint)) \
         WHERE user_id = $1",
    )
    .bind(uid)
    .bind(counter)
    .execute(&app.db.owner)
    .await
    .unwrap();
}

#[tokio::test]
async fn passkey_counter_must_grow() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "counted_1").await;
    let uid = user_id(&app, "counted_1").await;

    // Each use stores the authenticator's counter, and the next use must pass it.
    assert_eq!(passkey_login(&app, &mut device, 0).await.status, 200);
    set_stored_counter(&app, uid, 1000).await;
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    let resp = step_up(&app, &mut device, 0, &sid).await;
    assert_eq!((resp.status, resp.code()), (401, "invalid_credentials"));
    assert!(!stepped_up_set(&app, &sid).await);

    // Each counter at or below the stored one is recorded as a suspected clone, and the passkey
    // stays.
    let key = device.credential_id();
    assert_eq!(
        audit_details(&app, uid, "auth.passkey_clone_suspected").await,
        vec![
            json!({ "credential_id": key, "method": "login" }),
            json!({ "credential_id": key, "method": "step_up" }),
        ]
    );
    assert_eq!(passkey_count(&app, uid).await, 1);
    // The user sees each one among their security events.
    let events = get(&app, EVENTS, &sid).await;
    assert_eq!(events.status, 200, "{}", events.body);
    let seen = events.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "auth.passkey_clone_suspected")
        .count();
    assert_eq!(seen, 2, "{}", events.body);

    // A counter above the stored one passes and is stored.
    set_stored_counter(&app, uid, 1).await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let stored: i64 = sqlx::query_scalar(
        "SELECT (passkey -> 'cred' ->> 'counter')::bigint FROM passkeys WHERE user_id = $1",
    )
    .bind(uid)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert!(stored > 1, "{stored}");
}

/// Two tabs answer with counters n and n + 1, and n + 1 commits first: the slower one lost a race,
/// which is refused with a request to start again, and is no suspected clone.
#[tokio::test]
async fn a_passkey_race_lost_is_no_clone() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "racing_1").await;
    let uid = user_id(&app, "racing_1").await;

    // Two step ups.
    let (first, first_options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    let (second, second_options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    let slower = device.assert_from(&first_options, 0, ORIGIN, false);
    let faster = device.assert_from(&second_options, 0, ORIGIN, false);
    let resp = finish(&app, STEP_UP_FINISH, &second, &faster, Some(&sid)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let resp = finish(&app, STEP_UP_FINISH, &first, &slower, Some(&sid)).await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );

    // Two sign ins.
    let (first, first_options) = start(&app, LOGIN_START, &json!({}), None).await;
    let (second, second_options) = start(&app, LOGIN_START, &json!({}), None).await;
    let slower = device.assert_from(&first_options, 0, ORIGIN, true);
    let faster = device.assert_from(&second_options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &second, &faster, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let resp = finish(&app, LOGIN_FINISH, &first, &slower, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());

    assert!(
        audit_details(&app, uid, "auth.passkey_clone_suspected")
            .await
            .is_empty()
    );
    let events = get(&app, EVENTS, &sid).await;
    assert!(
        !events
            .body
            .to_string()
            .contains("auth.passkey_clone_suspected"),
        "{}",
        events.body
    );
}

/// Two tabs of one passkey sign in, started t1 then t2 and signed t2 then t1, finished in either
/// order: the second to finish presents a counter above the one stored when its token was issued
/// but not above the one stored now, so it lost a race to the other tab: 409 and no clone.
#[tokio::test]
async fn two_sign_in_tabs_in_either_order_are_no_clone() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "tabs_1").await;
    let uid = user_id(&app, "tabs_1").await;
    for older_first in [true, false] {
        let (t1, o1) = start(&app, LOGIN_START, &json!({}), None).await;
        let (t2, o2) = start(&app, LOGIN_START, &json!({}), None).await;
        let a2 = device.assert_from(&o2, 0, ORIGIN, true);
        let a1 = device.assert_from(&o1, 0, ORIGIN, true);
        let (first, second) = if older_first {
            ((&t1, &a1), (&t2, &a2))
        } else {
            ((&t2, &a2), (&t1, &a1))
        };
        let resp = finish(&app, LOGIN_FINISH, first.0, first.1, None).await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        let resp = finish(&app, LOGIN_FINISH, second.0, second.1, None).await;
        assert_eq!(
            (resp.status, resp.code()),
            (409, "conflict"),
            "older first {older_first}: {}",
            resp.body
        );
        assert!(resp.sid().is_none());
    }
    assert_eq!(
        audit_details(&app, uid, "auth.passkey_clone_suspected").await,
        Vec::<Value>::new()
    );
}

/// A suspected clone whose audit row cannot be written is still a 401, logged and counted.
#[tokio::test]
async fn a_failed_clone_audit_keeps_the_refusal() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "unaudited_1").await;
    let uid = user_id(&app, "unaudited_1").await;
    for statement in [
        "CREATE FUNCTION refuse_clone_audit() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.action = 'auth.passkey_clone_suspected' THEN RAISE EXCEPTION 'refused'; \
         END IF; RETURN NEW; END $$",
        "CREATE TRIGGER refuse_clone_audit BEFORE INSERT ON audit_log \
         FOR EACH ROW EXECUTE FUNCTION refuse_clone_audit()",
    ] {
        sqlx::query(statement).execute(&app.db.owner).await.unwrap();
    }
    set_stored_counter(&app, uid, 1000).await;
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    let resp = step_up(&app, &mut device, 0, &sid).await;
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert!(
        app.metrics
            .render()
            .contains("sn_auth_passkey_clone_audit_failed_total 2"),
        "{}",
        app.metrics.render()
    );
}

/// Removing a passkey ends the caller's own step up too, and a removal with no body at all is
/// one with a password of null.
#[tokio::test]
async fn removing_a_passkey_ends_the_callers_step_up() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "unstepped_1").await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    for n in 2..=3 {
        let resp = add_passkey(&app, &mut Device::new(), &sid, &format!("key {n}"), None).await;
        assert_eq!(resp.status, 204, "{}", resp.body);
    }
    let resp = remove_passkey(&app, &device.credential_id(), &sid, None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert!(!stepped_up_set(&app, &sid).await);

    set_stepped_up(&app, &sid, 0).await;
    let listed = get(&app, PASSKEYS, &sid).await;
    let next = listed.body[0]["credential_id"].as_str().unwrap().to_owned();
    let resp = send(
        &app.router,
        from(
            "DELETE",
            &format!("{PASSKEYS}/{next}"),
            None,
            Some(&sid),
            peer(1),
        ),
    )
    .await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert!(!stepped_up_set(&app, &sid).await);
}

/// A session holds two live ceremonies and a user eight: a session's new start replaces only its
/// own oldest, and a start past the user's bound is refused.
#[tokio::test]
async fn signed_in_ceremonies_are_bounded_per_session_and_per_user() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "sessions_1").await;
    let mut others = Vec::new();
    for _ in 0..4 {
        others.push(passkey_login(&app, &mut device, 0).await.sid().unwrap());
    }

    // Many starts on another session leave this session's ceremony alive.
    let (kept, kept_options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    for _ in 0..20 {
        let resp = post(&app, STEP_UP_START, &json!({}), Some(&others[0])).await;
        assert_eq!(resp.status, 200, "{}", resp.body);
    }
    let credential = device.assert_from(&kept_options, 0, ORIGIN, false);
    let resp = finish(&app, STEP_UP_FINISH, &kept, &credential, Some(&sid)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);

    // Eight live ceremonies over four sessions; a ninth on a fifth session is refused.
    for session in [&sid, &others[1], &others[2]] {
        for _ in 0..2 {
            let resp = post(&app, STEP_UP_START, &json!({}), Some(session)).await;
            assert_eq!(resp.status, 200, "{}", resp.body);
        }
    }
    let resp = post(&app, STEP_UP_START, &json!({}), Some(&others[3])).await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    assert_eq!(
        resp.body["error"]["extra"]["limit"], "passkey_ceremonies",
        "{}",
        resp.body
    );
    // A session at its own two still starts again, in place of its oldest.
    let resp = post(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
}

/// Verified passkey sign ins of one user spend the user key of `passkey_login`, after the
/// assertion verified and before a session is made.
#[tokio::test]
async fn verified_sign_ins_are_budgeted_per_user() {
    let mut rules = open_rules();
    rules.retain(|r| {
        !(r.action == sn_core::RateAction::PasskeyLogin && r.key == sn_core::RateKeyKind::User)
    });
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyLogin,
        key: sn_core::RateKeyKind::User,
        per_hour: 1,
        burst: 2,
    });
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "budgeted_1").await;
    let uid = user_id(&app, "budgeted_1").await;
    for _ in 0..2 {
        assert_eq!(passkey_login(&app, &mut device, 0).await.status, 200);
    }
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!(
        (resp.status, resp.code()),
        (429, "rate_limited"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(sessions, 3);
    assert_eq!(audit_details(&app, uid, "auth.login").await.len(), 2);
}

/// A failed visitor finish spends the address key of `passkey_finish`; past the budget a failure
/// answers 429, and another address is not touched.
#[tokio::test]
async fn visitor_finishes_are_budgeted_per_address() {
    let mut rules = open_rules();
    rules.retain(|r| r.action != sn_core::RateAction::PasskeyFinish);
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyFinish,
        key: sn_core::RateKeyKind::Ip,
        per_hour: 1,
        burst: 2,
    });
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    // Finishes whose passkey fails verification: a bad signature, and a registration made for
    // another origin.
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "finisher_0").await;
    let (signup_token, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("finisher_1"), None).await;
    let registration = Device::new().register_from(&options, SUBDOMAIN);
    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let assertion = with_bad_signature(&device.assert_from(&options, 0, ORIGIN, true));
    let mut seen = Vec::new();
    for (path, challenge, credential) in [
        (LOGIN_FINISH, &token, &assertion),
        (SIGNUP_FINISH, &signup_token, &registration),
        (LOGIN_FINISH, &token, &assertion),
    ] {
        let body = json!({ "challenge_id": challenge, "credential": credential });
        let resp = send(&app.router, from("POST", path, Some(&body), None, peer(9))).await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![401, 422, 429]);
    // Another address is not touched.
    let body = json!({ "challenge_id": token, "credential": assertion });
    let resp = send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&body), None, peer(10)),
    )
    .await;
    assert_eq!(resp.status, 401, "{}", resp.body);
    // A garbled token spends nothing: it answers 404 every time.
    let garbled = json!({ "challenge_id": "garbled", "credential": assertion });
    let mut seen = Vec::new();
    for _ in 0..3 {
        let resp = send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&garbled), None, peer(11)),
        )
        .await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![404, 404, 404]);
}

/// Only failed visitor finishes spend the address key of `passkey_finish`: someone behind the
/// same address who spends it on bad finishes gets 429, and a good finish from that address
/// still signs in and spends nothing.
#[tokio::test]
async fn a_good_finish_from_an_address_over_budget_still_signs_in() {
    let mut rules = open_rules();
    rules.retain(|r| r.action != sn_core::RateAction::PasskeyFinish);
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyFinish,
        key: sn_core::RateKeyKind::Ip,
        per_hour: 1,
        burst: 2,
    });
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "neighbour_1").await;

    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let assertion = device.assert_from(&options, 0, ORIGIN, true);
    let bad = json!({ "challenge_id": token, "credential": with_bad_signature(&assertion) });
    let mut seen = Vec::new();
    for _ in 0..3 {
        let resp = send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&bad), None, peer(9)),
        )
        .await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![401, 401, 429]);

    let good = json!({ "challenge_id": token, "credential": assertion });
    let resp = send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&good), None, peer(9)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    // The success spent nothing: the next failure is still refused, no sooner and no later.
    let resp = bad_signature_from(&app, &mut device, peer(9)).await;
    assert_eq!(resp.status, 429, "{}", resp.body);
}

fn visitor_verifications(app: &App) -> u64 {
    let text = app.metrics.render();
    let line = text
        .lines()
        .find(|l| l.starts_with("sn_auth_passkey_visitor_verifications_total "))
        .expect("the verification counter is exported");
    line.rsplit(' ').next().unwrap().parse().unwrap()
}

/// A flood of failing finishes from one address, as fast as it can send them, causes no more
/// passkey verifications than `passkey_finish_ceiling` allows: its burst and one every 100 ms.
/// A user at another address signs in during the flood, and a user at the flooded address signs
/// in once the flood falls under the ceiling's rate.
#[tokio::test]
async fn a_flood_of_bad_finishes_from_one_address_is_cut_by_the_ceiling() {
    let mut rules = open_rules();
    rules.retain(|r| {
        !matches!(
            r.action,
            sn_core::RateAction::PasskeyFinish | sn_core::RateAction::PasskeyFinishCeiling
        )
    });
    for (action, per_hour, burst) in [
        (sn_core::RateAction::PasskeyFinish, 240, 60),
        (sn_core::RateAction::PasskeyFinishCeiling, 36_000, 600),
    ] {
        rules.push(sn_core::RateRule {
            action,
            key: sn_core::RateKeyKind::Ip,
            per_hour,
            burst,
        });
    }
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let mut attacker = Device::new();
    passkey_signup(&app, &mut attacker, "flooder_1").await;
    let mut near = Device::new();
    passkey_signup(&app, &mut near, "same_address_1").await;
    let mut far = Device::new();
    passkey_signup(&app, &mut far, "other_address_1").await;

    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let mut bad = attacker.assert_from(&options, 0, ORIGIN, true);
    let sig = bad["response"]["signature"].as_str().unwrap().to_owned();
    let mut raw = URL_SAFE_NO_PAD.decode(&sig).unwrap();
    let last = raw.len() - 1;
    raw[last] ^= 1;
    bad["response"]["signature"] = json!(URL_SAFE_NO_PAD.encode(raw));
    let bad = json!({ "challenge_id": token, "credential": bad });
    let (near_token, near_options) = start(&app, LOGIN_START, &json!({}), None).await;
    let near_good = json!({
        "challenge_id": near_token,
        "credential": near.assert_from(&near_options, 0, ORIGIN, true),
    });

    let before = visitor_verifications(&app);
    let began = std::time::Instant::now();
    let mut refused_with_retry = 0u32;
    for _ in 0..5_000 {
        let resp = send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&bad), None, peer(9)),
        )
        .await;
        assert!(matches!(resp.status, 401 | 429), "{}", resp.status);
        if resp.status == 429 && resp.headers.contains_key("retry-after") {
            refused_with_retry += 1;
        }
    }
    let elapsed = began.elapsed().as_secs_f64();
    let done = visitor_verifications(&app) - before;
    // The ceiling allows its burst and one more for every 100 ms the flood lasted.
    let allowed = 600 + (elapsed * 10.0).ceil() as u64 + 1;
    assert!(
        done <= allowed,
        "{done} verifications in {elapsed:.1} s, the ceiling allows {allowed}"
    );
    assert!(refused_with_retry > 0, "no 429 with Retry-After");

    // Another address is not touched by the flood.
    let resp = passkey_login_from(&app, &mut far, peer(10)).await;
    assert_eq!(resp.status, 200, "{}", resp.body);

    // The flood goes on under the ceiling's rate, one finish every 200 ms; the user at its
    // address signs in.
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&bad), None, peer(9)),
        )
        .await;
    }
    let resp = send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&near_good), None, peer(9)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
}

/// Both visitor finishes spend the address's ceiling before anything else, a good finish as well
/// as a bad one, and answer 429 with Retry-After past it.
#[tokio::test]
async fn both_visitor_finishes_spend_the_ceiling_first() {
    let mut rules = open_rules();
    rules.retain(|r| r.action != sn_core::RateAction::PasskeyFinishCeiling);
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyFinishCeiling,
        key: sn_core::RateKeyKind::Ip,
        per_hour: 1,
        burst: 2,
    });
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "ceiling_1").await;
    let (_, options) = start(&app, SIGNUP_START, &passkey_signup_body("ceiling_2"), None).await;
    let registration = Device::new().register(&options);
    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let assertion = device.assert_from(&options, 0, ORIGIN, true);
    for (path, credential, n) in [
        (SIGNUP_FINISH, &registration, 20),
        (LOGIN_FINISH, &assertion, 21),
    ] {
        let bad = json!({ "challenge_id": "garbled", "credential": credential });
        let mut seen = Vec::new();
        for _ in 0..3 {
            let resp = send(&app.router, from("POST", path, Some(&bad), None, peer(n))).await;
            seen.push((resp.status, resp.headers.contains_key("retry-after")));
        }
        assert_eq!(
            seen,
            vec![(404, false), (404, false), (429, true)],
            "{path}"
        );
    }
    // A good finish past the ceiling is refused too, before its token is used.
    let good = json!({ "challenge_id": token, "credential": assertion });
    let resp = send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&good), None, peer(21)),
    )
    .await;
    assert_eq!(resp.status, 429, "{}", resp.body);
    let resp = passkey_login_from(&app, &mut device, peer(22)).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
}

async fn passkey_login_from(app: &App, device: &mut Device, addr: std::net::SocketAddr) -> Resp {
    let (token, options) = start(app, LOGIN_START, &json!({}), None).await;
    let body = json!({
        "challenge_id": token,
        "credential": device.assert_from(&options, 0, ORIGIN, true),
    });
    send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&body), None, addr),
    )
    .await
}

/// A restarted process seals with a new sealer id; its tokens start counting again, and a passkey
/// row that holds the last token of the old process accepts them.
#[tokio::test]
async fn sign_in_after_a_restart_is_accepted() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "restarted_1").await;
    for _ in 0..3 {
        assert_eq!(passkey_login(&app, &mut device, 0).await.status, 200);
    }
    let limiter = sn_core::RateLimiter::new(&open_rules());
    let restarted = sn_accounts::Accounts::new(
        app.db.app.clone(),
        std::sync::Arc::new(sn_core::IdGen::new(1001).unwrap()),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    let router = mount(&restarted, limiter, axum::Router::new());
    let resp = send(
        &router,
        from("POST", LOGIN_START, Some(&json!({})), None, peer(1)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let assertion = device.assert_from(&resp.body["options"], 0, ORIGIN, true);
    let body = json!({ "challenge_id": resp.body["challenge_id"], "credential": assertion });
    let resp = send(
        &router,
        from("POST", LOGIN_FINISH, Some(&body), None, peer(1)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
}

/// A second process on the same database, as during the overlap of a restart.
fn second_process(app: &App) -> axum::Router {
    let limiter = sn_core::RateLimiter::new(&open_rules());
    let other = sn_accounts::Accounts::new(
        app.db.app.clone(),
        std::sync::Arc::new(sn_core::IdGen::new(1002).unwrap()),
        &auth_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        sn_core::Metrics::new(),
    )
    .unwrap();
    mount(&other, limiter, axum::Router::new())
}

/// A sign in through `router` with passkey `key` of `device`: the finish body and its answer.
async fn sign_in_through(router: &axum::Router, device: &mut Device, key: usize) -> (Value, Resp) {
    let resp = send(
        router,
        from("POST", LOGIN_START, Some(&json!({})), None, peer(1)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let assertion = device.assert_from(&resp.body["options"], key, ORIGIN, true);
    let body = json!({ "challenge_id": resp.body["challenge_id"], "credential": assertion });
    let resp = send(
        router,
        from("POST", LOGIN_FINISH, Some(&body), None, peer(1)),
    )
    .await;
    (body, resp)
}

async fn sessions_of(app: &App, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(uid)
        .fetch_one(&app.db.owner)
        .await
        .unwrap()
}

/// A recorded sign in finish replayed at the process that issued it, after the passkey signed in
/// through another process: the token was issued before the passkey's last use, so it is refused
/// with 409, with no session and no suspected clone, also for a passkey whose counter stays 0.
#[tokio::test]
async fn a_finish_replayed_across_processes_is_refused() {
    let app = app(db_or_skip!());
    let other = second_process(&app);
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "replayed_1").await;
    let uid = user_id(&app, "replayed_1").await;

    // At one process: the first finish signs in, its replay is a 409; the other process cannot
    // open the token.
    let (recorded, resp) = sign_in_through(&app.router, &mut device, 0).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let resp = send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&recorded), None, peer(1)),
    )
    .await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    let resp = send(
        &other,
        from("POST", LOGIN_FINISH, Some(&recorded), None, peer(1)),
    )
    .await;
    assert_eq!(
        (resp.status, resp.code()),
        (404, "not_found"),
        "{}",
        resp.body
    );

    for counter_kept_at_zero in [false, true] {
        let (recorded, resp) = sign_in_through(&app.router, &mut device, 0).await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        let (_, resp) = sign_in_through(&other, &mut device, 0).await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        if counter_kept_at_zero {
            set_stored_counter(&app, uid, 0).await;
        }
        let sessions = sessions_of(&app, uid).await;
        let resp = send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&recorded), None, peer(1)),
        )
        .await;
        assert_eq!(
            (resp.status, resp.code()),
            (409, "conflict"),
            "counter kept at 0 {counter_kept_at_zero}: {}",
            resp.body
        );
        assert!(resp.sid().is_none());
        assert_eq!(sessions_of(&app, uid).await, sessions);
    }
    assert_eq!(
        audit_details(&app, uid, "auth.passkey_clone_suspected").await,
        Vec::<Value>::new()
    );
}

/// A sign in finish replayed at the process that issued it is refused by the token's sequence
/// number alone, even where the counter cannot see the replay: here the stored counter is put
/// back to 0 after the first finish, as a passkey that keeps no counter leaves it.
#[tokio::test]
async fn a_finish_replayed_at_its_process_is_refused_without_the_counter() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "replayed_2").await;
    let uid = user_id(&app, "replayed_2").await;

    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let sessions = sessions_of(&app, uid).await;

    set_stored_counter(&app, uid, 0).await;
    let resp = finish(&app, LOGIN_FINISH, &challenge, &credential, None).await;
    assert_eq!(resp.status, 409, "{}", resp.body);
    assert_eq!(sessions_of(&app, uid).await, sessions);
}

/// A failed sign up finish spends the address key of `passkey_finish` as a sign in finish does.
#[tokio::test]
async fn failed_sign_up_finishes_spend_the_address_budget() {
    let mut rules = open_rules();
    rules.retain(|r| r.action != sn_core::RateAction::PasskeyFinish);
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyFinish,
        key: sn_core::RateKeyKind::Ip,
        per_hour: 1,
        burst: 2,
    });
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let mut device = Device::new();
    let (token, options) = start(&app, SIGNUP_START, &passkey_signup_body("spender_1"), None).await;
    let registration = device.register_from(&options, SUBDOMAIN);
    let body = json!({ "challenge_id": token, "credential": registration });
    let mut seen = Vec::new();
    for _ in 0..3 {
        let resp = send(
            &app.router,
            from("POST", SIGNUP_FINISH, Some(&body), None, peer(9)),
        )
        .await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![422, 422, 429]);
}

/// Each start spends its budget: the sign in start the address key of `passkey_login`, the step
/// up start and the passkey add start the user's `step_up` key.
#[tokio::test]
async fn every_signed_in_and_sign_in_start_spends_its_budget() {
    let mut rules = open_rules();
    rules.retain(|r| {
        !(r.action == sn_core::RateAction::PasskeyLogin && r.key == sn_core::RateKeyKind::Ip)
            && r.action != sn_core::RateAction::StepUp
    });
    for (action, key) in [
        (sn_core::RateAction::PasskeyLogin, sn_core::RateKeyKind::Ip),
        (sn_core::RateAction::StepUp, sn_core::RateKeyKind::User),
    ] {
        rules.push(sn_core::RateRule {
            action,
            key,
            per_hour: 1,
            burst: 2,
        });
    }
    let app = app_with(db_or_skip!(), &auth_cfg(), &rules);
    let starts = |path: &'static str, body: Value, sid: Option<String>| {
        let app = &app;
        async move {
            let mut seen = Vec::new();
            for _ in 0..3 {
                seen.push(post(app, path, &body, sid.as_deref()).await.status);
            }
            seen
        }
    };
    assert_eq!(
        starts(LOGIN_START, json!({}), None).await,
        vec![200, 200, 429]
    );

    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "starter_1").await;
    assert_eq!(
        starts(STEP_UP_START, json!({}), Some(sid)).await,
        vec![200, 200, 429]
    );

    let sid = passkey_signup(&app, &mut Device::new(), "starter_2").await;
    set_stepped_up(&app, &sid, 0).await;
    assert_eq!(
        starts(
            ADD_START,
            json!({ "name": "spare", "password": null }),
            Some(sid)
        )
        .await,
        vec![200, 200, 429]
    );
}

/// A suspended user's passkey sign in is refused with 403 once the assertion verified, and makes
/// no session.
#[tokio::test]
async fn a_suspended_user_cannot_sign_in_with_a_passkey() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "suspended_1").await;
    let uid = user_id(&app, "suspended_1").await;
    sqlx::query("UPDATE users SET state = 1 WHERE id = $1")
        .bind(uid)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let sessions = sessions_of(&app, uid).await;
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!(
        (resp.status, resp.code()),
        (403, "forbidden"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
    assert_eq!(sessions_of(&app, uid).await, sessions);
}

/// A credential id belongs to one user: an add finish whose credential another user holds is
/// refused, and the credential stays exactly once, the other user's.
#[tokio::test]
async fn an_added_credential_held_by_another_user_is_refused() {
    let app = app(db_or_skip!());
    passkey_signup(&app, &mut Device::new(), "holder_1").await;
    let holder = user_id(&app, "holder_1").await;
    let sid = passkey_signup(&app, &mut Device::new(), "adder_1").await;
    let adder = user_id(&app, "adder_1").await;
    set_stepped_up(&app, &sid, 0).await;

    let mut device = Device::new();
    let (challenge, options) = start(
        &app,
        ADD_START,
        &json!({ "name": "taken", "password": null }),
        Some(&sid),
    )
    .await;
    let credential = device.register(&options);
    let id = URL_SAFE_NO_PAD.decode(device.credential_id()).unwrap();
    // The holder registered the same credential id first.
    sqlx::query(
        "INSERT INTO passkeys (credential_id, user_id, passkey) \
         SELECT $1, user_id, passkey FROM passkeys WHERE user_id = $2",
    )
    .bind(&id)
    .bind(holder)
    .execute(&app.db.owner)
    .await
    .unwrap();

    let resp = finish(&app, ADD_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!(
        (resp.status, resp.code()),
        (422, "validation_failed"),
        "{}",
        resp.body
    );
    let owners: Vec<i64> =
        sqlx::query_scalar("SELECT user_id FROM passkeys WHERE credential_id = $1")
            .bind(&id)
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(owners, vec![holder]);
    assert_eq!(passkey_count(&app, adder).await, 1);
}

#[tokio::test]
async fn passkeys_per_user_capped() {
    let app = app(db_or_skip!());
    let mut first = Device::new();
    let sid = passkey_signup(&app, &mut first, "capped_1").await;
    let uid = user_id(&app, "capped_1").await;
    assert_eq!(step_up(&app, &mut first, 0, &sid).await.status, 204);
    for n in 2..=9 {
        let resp = add_passkey(&app, &mut Device::new(), &sid, &format!("key {n}"), None).await;
        assert_eq!(resp.status, 204, "{}", resp.body);
    }
    assert_eq!(passkey_count(&app, uid).await, 9);

    // Two adds started at 9 passkeys: the first to finish makes 10, the second is refused at its
    // finish and writes nothing.
    let (challenge_a, options_a) = start(
        &app,
        ADD_START,
        &json!({ "name": "a", "password": null }),
        Some(&sid),
    )
    .await;
    let (challenge_b, options_b) = start(
        &app,
        ADD_START,
        &json!({ "name": "b", "password": null }),
        Some(&sid),
    )
    .await;
    let credential_a = Device::new().register(&options_a);
    let credential_b = Device::new().register(&options_b);
    let resp = finish(&app, ADD_FINISH, &challenge_a, &credential_a, Some(&sid)).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let resp = finish(&app, ADD_FINISH, &challenge_b, &credential_b, Some(&sid)).await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    assert_eq!(resp.body["error"]["extra"], json!({ "limit": "passkeys" }));
    assert_eq!(passkey_count(&app, uid).await, 10);

    // At 10, the start is refused before any ceremony.
    let resp = post(
        &app,
        ADD_START,
        &json!({ "name": "c", "password": null }),
        Some(&sid),
    )
    .await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    assert_eq!(resp.body["error"]["extra"], json!({ "limit": "passkeys" }));

    // Removing one makes room again.
    let listed = get(&app, PASSKEYS, &sid).await;
    let gone = listed.body[1]["credential_id"].as_str().unwrap().to_owned();
    assert_eq!(remove_passkey(&app, &gone, &sid, None).await.status, 204);
    // The removal ended this session's step up.
    assert_eq!(step_up(&app, &mut first, 0, &sid).await.status, 204);
    let resp = add_passkey(&app, &mut Device::new(), &sid, "again", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(passkey_count(&app, uid).await, 10);
}

#[tokio::test]
async fn add_start_flood_leaves_other_ceremonies_served() {
    let app = app(db_or_skip!());
    let mut flooder = Device::new();
    let flooder_sid = passkey_signup(&app, &mut flooder, "flooder_1").await;
    let mut other = Device::new();
    let other_sid = passkey_signup(&app, &mut other, "bystander_1").await;
    assert_eq!(
        step_up(&app, &mut flooder, 0, &flooder_sid).await.status,
        204
    );

    let body = json!({ "name": "x", "password": null });
    let (first, first_options) = start(&app, ADD_START, &body, Some(&flooder_sid)).await;
    for n in 0..20_000 {
        let resp = post(&app, ADD_START, &body, Some(&flooder_sid)).await;
        assert_eq!(resp.status, 200, "start {n}: {}", resp.body);
    }

    // Another visitor's sign in and another user's step up are still served.
    let resp = send(
        &app.router,
        from("POST", LOGIN_START, Some(&json!({})), None, peer(2)),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(step_up(&app, &mut other, 0, &other_sid).await.status, 204);

    // The flooder's own newer starts took the place of the first one.
    let credential = Device::new().register(&first_options);
    let resp = finish(&app, ADD_FINISH, &first, &credential, Some(&flooder_sid)).await;
    assert_eq!(resp.status, 404, "{}", resp.body);
}

/// A request from the /64 numbered `n` of 2001:db8::/32.
fn from_network(path: &str, body: &Value, n: u32) -> axum::http::Request<axum::body::Body> {
    let [a, b, c, d] = n.to_be_bytes();
    let ip = std::net::Ipv6Addr::new(
        0x2001,
        0xdb8,
        u16::from_be_bytes([a, b]),
        u16::from_be_bytes([c, d]),
        0,
        0,
        0,
        1,
    );
    from(
        "POST",
        path,
        Some(body),
        None,
        std::net::SocketAddr::from((ip, 40_000)),
    )
}

#[tokio::test]
async fn visitor_starts_from_many_networks_leave_an_open_sign_in_able_to_finish() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "steady_1").await;

    // An honest sign in is open while 20,000 visitor starts come from 20,000 distinct /64s.
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    for n in 0..20_000 {
        let resp = send(&app.router, from_network(LOGIN_START, &json!({}), n)).await;
        assert_eq!(resp.status, 200, "start {n}: {}", resp.body);
    }
    let assertion = device.assert_from(&options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &challenge, &assertion, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
}

#[tokio::test]
async fn five_sign_ins_from_one_address_all_finish() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "shared_1").await;
    let mut started = Vec::new();
    for _ in 0..5 {
        let resp = send(
            &app.router,
            from("POST", LOGIN_START, Some(&json!({})), None, peer(5)),
        )
        .await;
        assert_eq!(resp.status, 200, "{}", resp.body);
        started.push(resp.body);
    }
    for (n, body) in started.iter().enumerate() {
        let assertion = device.assert_from(&body["options"], 0, ORIGIN, true);
        let resp = finish(&app, LOGIN_FINISH, &body["challenge_id"], &assertion, None).await;
        assert_eq!(resp.status, 200, "sign in {n}: {}", resp.body);
    }
}

#[tokio::test]
async fn a_visitor_token_finishes_only_its_own_ceremony_once() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "tokened_1").await;

    // A sign in token cannot finish a sign up, nor a sign up token a sign in.
    let (login, login_options) = start(&app, LOGIN_START, &json!({}), None).await;
    let (signup, signup_options) =
        start(&app, SIGNUP_START, &passkey_signup_body("tokened_2"), None).await;
    let registration = Device::new().register(&signup_options);
    let resp = finish(&app, SIGNUP_FINISH, &login, &registration, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (404, "not_found"),
        "{}",
        resp.body
    );
    let assertion = device.assert_from(&login_options, 0, ORIGIN, true);
    let resp = finish(&app, LOGIN_FINISH, &signup, &assertion, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (404, "not_found"),
        "{}",
        resp.body
    );

    // A tampered token is refused.
    let text = login.as_str().unwrap();
    let mid = text.len() / 2;
    let swapped = if &text[mid..=mid] == "A" { "B" } else { "A" };
    let tampered = json!(format!("{}{swapped}{}", &text[..mid], &text[mid + 1..]));
    let resp = finish(&app, LOGIN_FINISH, &tampered, &assertion, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (404, "not_found"),
        "{}",
        resp.body
    );

    // The real one finishes once; the same verified finish sent again is refused by the passkey
    // row, which holds the last token it accepted.
    let resp = finish(&app, LOGIN_FINISH, &login, &assertion, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let resp = finish(&app, LOGIN_FINISH, &login, &assertion, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (409, "conflict"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
}

#[tokio::test]
async fn passkeys_must_sign_in_without_a_username() {
    let app = app(db_or_skip!());
    let not_discoverable = |mut credential: Value| {
        credential["extensions"] = json!({ "credProps": { "rk": false } });
        credential
    };

    // Sign up asks for a discoverable credential and its properties.
    let (challenge, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("resident_1"), None).await;
    assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(
        options["authenticatorSelection"]["requireResidentKey"],
        true
    );
    assert_eq!(options["extensions"]["credProps"], true);
    // A credential its browser reports as not discoverable is refused and nothing is written.
    let credential = not_discoverable(Device::new().register(&options));
    let resp = finish(&app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (422, "validation_failed"),
        "{}",
        resp.body
    );
    assert_eq!(
        resp.body["error"]["extra"],
        json!({ "reason": "not_discoverable" })
    );
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE username = 'resident_1'")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(users, 0);

    // Adding a passkey asks the same, and refuses the same.
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "resident_2").await;
    let uid = user_id(&app, "resident_2").await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let (challenge, options) = start(
        &app,
        ADD_START,
        &json!({ "name": "key", "password": null }),
        Some(&sid),
    )
    .await;
    assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(
        options["authenticatorSelection"]["requireResidentKey"],
        true
    );
    assert_eq!(options["extensions"]["credProps"], true);
    let credential = not_discoverable(Device::new().register(&options));
    let resp = finish(&app, ADD_FINISH, &challenge, &credential, Some(&sid)).await;
    assert_eq!(
        (resp.status, resp.code()),
        (422, "validation_failed"),
        "{}",
        resp.body
    );
    assert_eq!(
        resp.body["error"]["extra"],
        json!({ "reason": "not_discoverable" })
    );
    assert_eq!(passkey_count(&app, uid).await, 1);
}

#[tokio::test]
async fn passkey_removal_is_a_credential_write() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "remover_1").await;
    let uid = user_id(&app, "remover_1").await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let mut spare = Device::new();
    let resp = add_passkey(&app, &mut spare, &sid, "spare", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    // Another session, signed in with the spare passkey and stepped up.
    let resp = passkey_login(&app, &mut spare, 0).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let other = resp.sid().unwrap();
    assert_eq!(step_up(&app, &mut spare, 0, &other).await.status, 204);

    // Without a step up that holds, nothing is removed and nothing ends.
    set_stepped_up(&app, &sid, 11).await;
    let resp = remove_passkey(&app, &spare.credential_id(), &sid, None).await;
    assert_eq!(
        (resp.status, resp.code()),
        (403, "step_up_required"),
        "{}",
        resp.body
    );
    assert_eq!(passkey_count(&app, uid).await, 2);
    assert_eq!(get(&app, ME, &other).await.status, 200);

    // With one, the passkey goes, and every other session ends and loses its step up.
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let resp = remove_passkey(&app, &spare.credential_id(), &sid, None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    assert_eq!(passkey_count(&app, uid).await, 1);
    assert_eq!(get(&app, ME, &other).await.status, 401);
    assert!(!stepped_up_set(&app, &other).await);
    assert_eq!(get(&app, ME, &sid).await.status, 200);
}

/// Waits until a statement of this database waits on a lock.
async fn wait_for_lock_waiter(app: &App) {
    for _ in 0..2000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted \
             AND pid IN (SELECT pid FROM pg_stat_activity WHERE datname = current_database())",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("no statement waited on the lock");
}

/// Sends `body` to `path` on session `sid` while the test holds the user row of `uid`, and once
/// the request waits on it, runs `change` on the row before letting go.
async fn behind_user_lock(
    app: &App,
    uid: i64,
    path: &str,
    body: Value,
    sid: Option<&str>,
    change: &'static str,
) -> Resp {
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let req = request("POST", path, Some(&body), sid);
    let router = app.router.clone();
    let task = tokio::spawn(async move { send(&router, req).await });
    wait_for_lock_waiter(app).await;
    sqlx::query(change)
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    locker.commit().await.unwrap();
    task.await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn step_up_finish_honours_the_user_state() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "frozen_1").await;
    let uid = user_id(&app, "frozen_1").await;
    // Suspended or pending deletion while the finish waited for the user row: no step up.
    for change in [
        "UPDATE users SET state = 1 WHERE id = $1",
        "UPDATE users SET state = 2 WHERE id = $1",
    ] {
        sqlx::query("UPDATE users SET state = 0 WHERE id = $1")
            .bind(uid)
            .execute(&app.db.owner)
            .await
            .unwrap();
        let (challenge, options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
        let credential = device.assert_from(&options, 0, ORIGIN, false);
        let body = json!({ "challenge_id": challenge, "credential": credential });
        let resp = behind_user_lock(&app, uid, STEP_UP_FINISH, body, Some(&sid), change).await;
        assert_eq!(
            (resp.status, resp.code()),
            (403, "forbidden"),
            "{change}: {}",
            resp.body
        );
        assert!(!stepped_up_set(&app, &sid).await, "{change}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn passkey_sign_in_of_a_user_deleted_meanwhile() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "vanished_1").await;
    let uid = user_id(&app, "vanished_1").await;
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let body = json!({ "challenge_id": challenge, "credential": credential });
    let resp = behind_user_lock(
        &app,
        uid,
        LOGIN_FINISH,
        body,
        None,
        "DELETE FROM users WHERE id = $1",
    )
    .await;
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert!(resp.sid().is_none());
}

/// Sends every request at once, behind a barrier, and waits at most a minute for all of them:
/// a deadlock fails the test instead of hanging it.
async fn at_once(app: &App, reqs: Vec<axum::http::Request<axum::body::Body>>) -> Vec<Resp> {
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(reqs.len()));
    let tasks: Vec<_> = reqs
        .into_iter()
        .map(|req| {
            let (router, start) = (app.router.clone(), start.clone());
            tokio::spawn(async move {
                start.wait().await;
                send(&router, req).await
            })
        })
        .collect();
    let mut out = Vec::new();
    for task in tasks {
        let done = tokio::time::timeout(std::time::Duration::from_secs(60), task).await;
        out.push(done.expect("a request did not finish: deadlock").unwrap());
    }
    out
}

fn finish_request(
    path: &str,
    challenge: &Value,
    credential: &Value,
    sid: Option<&str>,
) -> axum::http::Request<axum::body::Body> {
    let body = json!({ "challenge_id": challenge, "credential": credential });
    request("POST", path, Some(&body), sid)
}

fn remove_request(credential_id: &str, sid: &str) -> axum::http::Request<axum::body::Body> {
    let path = format!("{PASSKEYS}/{credential_id}");
    request(
        "DELETE",
        &path,
        Some(&json!({ "password": null })),
        Some(sid),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_adds_at_the_cap_at_once() {
    let app = app(db_or_skip!());
    let mut first = Device::new();
    let sid = passkey_signup(&app, &mut first, "atcap_1").await;
    let uid = user_id(&app, "atcap_1").await;
    assert_eq!(step_up(&app, &mut first, 0, &sid).await.status, 204);
    for n in 2..=9 {
        let resp = add_passkey(&app, &mut Device::new(), &sid, &format!("key {n}"), None).await;
        assert_eq!(resp.status, 204, "{}", resp.body);
    }
    let mut reqs = Vec::new();
    for name in ["a", "b"] {
        let body = json!({ "name": name, "password": null });
        let (challenge, options) = start(&app, ADD_START, &body, Some(&sid)).await;
        let credential = Device::new().register(&options);
        reqs.push(finish_request(
            ADD_FINISH,
            &challenge,
            &credential,
            Some(&sid),
        ));
    }
    let mut statuses: Vec<(u16, String)> = at_once(&app, reqs)
        .await
        .iter()
        .map(|r| (r.status, r.code().to_owned()))
        .collect();
    statuses.sort();
    assert_eq!(
        statuses,
        vec![(204, String::new()), (409, "conflict".to_owned())]
    );
    assert_eq!(passkey_count(&app, uid).await, 10);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_removals_at_once_keep_the_last_factor() {
    let app = app(db_or_skip!());
    let mut first = Device::new();
    let sid = passkey_signup(&app, &mut first, "twokeys_1").await;
    let uid = user_id(&app, "twokeys_1").await;
    assert_eq!(step_up(&app, &mut first, 0, &sid).await.status, 204);
    let mut second = Device::new();
    let resp = add_passkey(&app, &mut second, &sid, "spare", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let reqs = vec![
        remove_request(&first.credential_id(), &sid),
        remove_request(&second.credential_id(), &sid),
    ];
    let mut statuses: Vec<(u16, String)> = at_once(&app, reqs)
        .await
        .iter()
        .map(|r| (r.status, r.code().to_owned()))
        .collect();
    statuses.sort();
    // The second removal, waiting on the user lock, finds the step up the first one ended.
    assert_eq!(
        statuses,
        vec![(204, String::new()), (403, "step_up_required".to_owned())]
    );
    assert_eq!(passkey_count(&app, uid).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_racing_a_sign_in_with_the_same_key() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "racekey_1").await;
    let uid = user_id(&app, "racekey_1").await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let resp = add_passkey(&app, &mut Device::new(), &sid, "spare", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let reqs = vec![
        finish_request(LOGIN_FINISH, &challenge, &credential, None),
        remove_request(&device.credential_id(), &sid),
    ];
    let answers = at_once(&app, reqs).await;
    let (login, removal) = (&answers[0], &answers[1]);
    assert_eq!(removal.status, 204, "{}", removal.body);
    assert!(matches!(login.status, 200 | 401), "{}", login.body);
    assert_eq!(passkey_count(&app, uid).await, 1);
    // Whichever went first, no session signed in with the removed passkey is left live: a sign
    // in before the removal is ended by it, one after it is refused.
    if let Some(won) = login.sid() {
        assert_eq!(get(&app, ME, &won).await.status, 401);
    }
    assert_eq!(get(&app, ME, &sid).await.status, 200);
}

#[tokio::test]
async fn a_resent_passkey_signup_finish_changes_nothing() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let (challenge, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("resent_1"), None).await;
    let credential = device.register(&options);
    let first = finish(&app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!(first.status, 201, "{}", first.body);
    let first_sid = first.sid().unwrap();
    let uid = user_id(&app, "resent_1").await;
    let codes = |app: &App| {
        let owner = app.db.owner.clone();
        async move {
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT code_hash FROM recovery_codes WHERE user_id = $1 AND used_at IS NULL \
                 ORDER BY code_hash",
            )
            .bind(uid)
            .fetch_all(&owner)
            .await
            .unwrap()
        }
    };
    let before = codes(&app).await;
    assert_eq!(before.len(), 10);

    // A finish body sent again, by the browser after a lost reply or by anyone who recorded it,
    // makes a user and a passkey that exist: the write conflicts, 409, and the account is as it
    // was.
    let again = finish(&app, SIGNUP_FINISH, &challenge, &credential, None).await;
    assert_eq!(
        (again.status, again.code()),
        (409, "conflict"),
        "{}",
        again.body
    );
    // The user id of the token exists: refused by the users primary key, said as such.
    assert_eq!(
        again.body["error"]["message"],
        "this sign up is finished already; sign in with its passkey"
    );
    assert!(again.sid().is_none());
    assert_eq!(get(&app, ME, &first_sid).await.status, 200);
    assert_eq!(codes(&app).await, before);
    assert!(
        audit_details(&app, uid, "auth.signup_resumed")
            .await
            .is_empty()
    );
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(users, 1);

    // The way back from a lost reply: the passkey signs in, and a passkey step up draws codes.
    let resp = passkey_login(&app, &mut device, 0).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let sid = resp.sid().unwrap();
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let resp = regenerate(&app, &sid, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body["recovery_codes"].as_array().unwrap().len(), 10);
}

/// A sign in started, then `step_ups` step ups by the real authenticator, then the sign in
/// finished with an assertion signed at the start: a copy of the passkey that stayed behind.
/// The row's counter is put 5 above the copy's after the start, as an authenticator used more
/// often than its copy leaves it, and the real authenticator signs 10 throwaway assertions so its
/// step ups pass that counter. Returns the finish and the clone rows before and after.
async fn clone_finished_after_step_ups(
    db: sn_db::testing::TestDb,
    step_ups: usize,
    username: &str,
) -> (Resp, usize, usize) {
    let app = app_with(db, &auth_cfg(), &open_rules());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, username).await;
    let uid = user_id(&app, username).await;
    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let copy = device.assert_from(&options, 0, ORIGIN, true);
    let copy_counter = authenticator_counter(&copy);
    set_stored_counter(&app, uid, i64::from(copy_counter) + 5).await;
    for _ in 0..10 {
        device.assert_from(&options, 0, ORIGIN, true);
    }
    for _ in 0..step_ups {
        assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    }
    let before = audit_details(&app, uid, "auth.passkey_clone_suspected")
        .await
        .len();
    let resp = finish(&app, LOGIN_FINISH, &token, &copy, None).await;
    let after = audit_details(&app, uid, "auth.passkey_clone_suspected")
        .await
        .len();
    (resp, before, after)
}

/// The signature counter in an assertion's authenticator data (bytes 33 to 36).
fn authenticator_counter(assertion: &Value) -> u32 {
    let data = URL_SAFE_NO_PAD
        .decode(assertion["response"]["authenticatorData"].as_str().unwrap())
        .unwrap();
    u32::from_be_bytes([data[33], data[34], data[35], data[36]])
}

/// One step up between a sign in's start and its finish: the finish is checked against the
/// counter before that step up, kept as `prior_counter`, so the copy is a suspected clone.
#[tokio::test]
async fn a_clone_finishing_after_one_step_up_is_caught_by_the_counter_before_it() {
    let (resp, before, after) =
        clone_finished_after_step_ups(db_or_skip!(), 1, "stepped_clone_1").await;
    assert_eq!(resp.status, 401, "{}", resp.body);
    assert_eq!(after, before + 1);
}

/// Two step ups between a sign in's start and its finish: the counter at the start is not known,
/// so the copy is let through to the race check and answers 409, with no clone recorded (the
/// admitted limit).
#[tokio::test]
async fn a_clone_finishing_after_two_step_ups_is_a_lost_race() {
    let (resp, before, after) =
        clone_finished_after_step_ups(db_or_skip!(), 2, "stepped_clone_2").await;
    assert_eq!(resp.status, 409, "{}", resp.body);
    assert_eq!(after, before);
}

/// `assertion` with the last byte of its signature changed, so it fails verification.
fn with_bad_signature(assertion: &Value) -> Value {
    let mut bad = assertion.clone();
    let sig = bad["response"]["signature"].as_str().unwrap().to_owned();
    let mut raw = URL_SAFE_NO_PAD.decode(&sig).unwrap();
    let last = raw.len() - 1;
    raw[last] ^= 1;
    bad["response"]["signature"] = json!(URL_SAFE_NO_PAD.encode(raw));
    bad
}

/// The open rules with `passkey_finish` at `burst` and, when given, `passkey_login` by user at
/// a burst of `per_user`.
fn finish_budget_rules(burst: u32, per_user: Option<u32>) -> Vec<sn_core::RateRule> {
    let mut rules = open_rules();
    rules.retain(|r| {
        r.action != sn_core::RateAction::PasskeyFinish
            && !(per_user.is_some()
                && r.action == sn_core::RateAction::PasskeyLogin
                && r.key == sn_core::RateKeyKind::User)
    });
    rules.push(sn_core::RateRule {
        action: sn_core::RateAction::PasskeyFinish,
        key: sn_core::RateKeyKind::Ip,
        per_hour: 1,
        burst,
    });
    if let Some(burst) = per_user {
        rules.push(sn_core::RateRule {
            action: sn_core::RateAction::PasskeyLogin,
            key: sn_core::RateKeyKind::User,
            per_hour: 1,
            burst,
        });
    }
    rules
}

/// A bad signature sent from `addr`: its token is fresh, so only the verification fails.
async fn bad_signature_from(app: &App, device: &mut Device, addr: std::net::SocketAddr) -> Resp {
    let (token, options) = start(app, LOGIN_START, &json!({}), None).await;
    let bad = with_bad_signature(&device.assert_from(&options, 0, ORIGIN, true));
    let body = json!({ "challenge_id": token, "credential": bad });
    send(
        &app.router,
        from("POST", LOGIN_FINISH, Some(&body), None, addr),
    )
    .await
}

/// A user's own sign ins refused by the per user rule spend nothing of the address's budget: a
/// bad signature from that address after them still gets its 401.
#[tokio::test]
async fn per_user_refusals_do_not_spend_the_address_budget() {
    let app = app_with(db_or_skip!(), &auth_cfg(), &finish_budget_rules(2, Some(1)));
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "own_limit_1").await;
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(passkey_login_from(&app, &mut device, peer(9)).await.status);
    }
    assert_eq!(seen, vec![200, 429, 429]);
    let resp = bad_signature_from(&app, &mut device, peer(9)).await;
    assert_eq!(resp.status, 401, "{}", resp.body);
}

/// A good finish answered and then sent again: each resend is a lost race (409) and spends
/// nothing of the address's budget.
#[tokio::test]
async fn replayed_finishes_do_not_spend_the_address_budget() {
    let app = app_with(db_or_skip!(), &auth_cfg(), &finish_budget_rules(2, None));
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "replayer_1").await;
    let (token, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let body = json!({
        "challenge_id": token,
        "credential": device.assert_from(&options, 0, ORIGIN, true),
    });
    let mut seen = Vec::new();
    for _ in 0..4 {
        let resp = send(
            &app.router,
            from("POST", LOGIN_FINISH, Some(&body), None, peer(9)),
        )
        .await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![200, 409, 409, 409]);
    let resp = bad_signature_from(&app, &mut device, peer(9)).await;
    assert_eq!(resp.status, 401, "{}", resp.body);
}

/// A sign in whose answer cannot be loaded is rolled back: it answers the error, not 429, and
/// leaves no session, even from an address whose budget a bad signature spent.
#[tokio::test]
async fn a_sign_in_that_cannot_load_its_answer_leaves_no_session() {
    let app = app_with(db_or_skip!(), &auth_cfg(), &finish_budget_rules(1, None));
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "unloadable_1").await;
    let uid = user_id(&app, "unloadable_1").await;
    let resp = bad_signature_from(&app, &mut device, peer(9)).await;
    assert_eq!(resp.status, 401, "{}", resp.body);
    let sessions = sessions_of(&app, uid).await;

    // The answer reads users.bio; for this one sign in it cannot.
    let rename = |from: &str, to: &str| format!("ALTER TABLE users RENAME COLUMN {from} TO {to}");
    sqlx::query(sqlx::AssertSqlSafe(rename("bio", "bio_hidden")))
        .execute(&app.db.owner)
        .await
        .unwrap();
    let resp = passkey_login_from(&app, &mut device, peer(9)).await;
    sqlx::query(sqlx::AssertSqlSafe(rename("bio_hidden", "bio")))
        .execute(&app.db.owner)
        .await
        .unwrap();

    assert_eq!(resp.status, 500, "{}", resp.body);
    assert!(resp.sid().is_none());
    assert_eq!(sessions_of(&app, uid).await, sessions);
    // Nothing was spent by it: a good finish from that address signs in.
    let resp = passkey_login_from(&app, &mut device, peer(9)).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
}

/// A sign up finish answered and then sent again: each resend is 409 and spends nothing of the
/// address's budget, so a refused registration from that address after them still gets its 422.
#[tokio::test]
async fn resent_sign_up_finishes_do_not_spend_the_address_budget() {
    let app = app_with(db_or_skip!(), &auth_cfg(), &finish_budget_rules(2, None));
    let mut device = Device::new();
    let (token, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("resender_1"), None).await;
    let body = json!({ "challenge_id": token, "credential": device.register(&options) });
    let mut seen = Vec::new();
    for _ in 0..4 {
        let resp = send(
            &app.router,
            from("POST", SIGNUP_FINISH, Some(&body), None, peer(9)),
        )
        .await;
        seen.push(resp.status);
    }
    assert_eq!(seen, vec![201, 409, 409, 409]);
    let (token, options) =
        start(&app, SIGNUP_START, &passkey_signup_body("resender_2"), None).await;
    let refused = json!({
        "challenge_id": token,
        "credential": Device::new().register_from(&options, SUBDOMAIN),
    });
    let resp = send(
        &app.router,
        from("POST", SIGNUP_FINISH, Some(&refused), None, peer(9)),
    )
    .await;
    assert_eq!(resp.status, 422, "{}", resp.body);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_sign_in_waiting_on_a_suspension_answers_403_and_leaves_no_session() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "held_1").await;
    let uid = user_id(&app, "held_1").await;
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let body = json!({ "challenge_id": challenge, "credential": credential });
    let mut tx = app.db.app.begin().await.unwrap();
    app.accounts
        .suspend(&mut tx, sn_core::Id::from_i64(uid))
        .await
        .unwrap();
    let router = app.router.clone();
    let task = tokio::spawn(async move {
        send(&router, request("POST", LOGIN_FINISH, Some(&body), None)).await
    });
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
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(live, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_sign_in_waiting_behind_a_purge_answers_401() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    passkey_signup(&app, &mut device, "held_2").await;
    let uid = user_id(&app, "held_2").await;
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);
    let body = json!({ "challenge_id": challenge, "credential": credential });
    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let purge = tokio::spawn(async move { accounts.purge_user(sn_core::Id::from_i64(uid)).await });
    wait_for_waiters(&app, 1).await;
    let router = app.router.clone();
    let task = tokio::spawn(async move {
        send(&router, request("POST", LOGIN_FINISH, Some(&body), None)).await
    });
    wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    purge.await.unwrap().unwrap();
    let resp = task.await.unwrap();
    assert_eq!(
        (resp.status, resp.code()),
        (401, "invalid_credentials"),
        "{}",
        resp.body
    );
    assert_eq!(passkey_count(&app, uid).await, 0);
    assert_eq!(sessions_of(&app, uid).await, 0);
}

/// A passkey add start whose user is purged while its password hashes: the user's row is gone
/// when the start reads the username, which answers 401 like any ended session, never 500. The
/// purge is aimed at the middle of the hash, timed by a step up measured first; each try that
/// lands there must answer 401, and at least one must land.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_add_start_whose_user_is_purged_meanwhile_answers_401() {
    let app = app(db_or_skip!());
    let mut statuses = Vec::new();
    for n in 0..12 {
        let name = format!("vanishing_{n}");
        let sid = signup(&app, &name).await;
        let uid = user_id(&app, &name).await;
        let body = json!({ "name": "Laptop", "password": PASSWORD });
        let began = std::time::Instant::now();
        let measured = post(&app, CODES, &json!({ "password": PASSWORD }), Some(&sid)).await;
        assert_eq!(measured.status, 200, "{}", measured.body);
        let hash = began.elapsed();
        let router = app.router.clone();
        let task = tokio::spawn(async move {
            send(&router, request("POST", ADD_START, Some(&body), Some(&sid))).await
        });
        tokio::time::sleep(hash / 2).await;
        app.accounts
            .purge_user(sn_core::Id::from_i64(uid))
            .await
            .unwrap();
        let resp = task.await.unwrap();
        assert!(
            matches!(resp.status, 200 | 401),
            "try {n}: {} {}",
            resp.status,
            resp.body
        );
        statuses.push(resp.status);
    }
    assert!(
        statuses.contains(&401),
        "no purge landed in a hash: {statuses:?}"
    );
}

/// A passkey step up finish whose user is purged while it waits for the user row answers 401,
/// as for a session ended meanwhile: the session went with the user.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_step_up_finish_whose_user_is_purged_meanwhile_answers_401() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "vanishing_up").await;
    let uid = user_id(&app, "vanishing_up").await;
    let (challenge, options) = start(&app, STEP_UP_START, &json!({}), Some(&sid)).await;
    let credential = device.assert_from(&options, 0, ORIGIN, false);
    let body = json!({ "challenge_id": challenge, "credential": credential });
    let resp = behind_user_lock(
        &app,
        uid,
        STEP_UP_FINISH,
        body,
        Some(&sid),
        "DELETE FROM users WHERE id = $1",
    )
    .await;
    assert_eq!(
        (resp.status, resp.code()),
        (401, "unauthenticated"),
        "{}",
        resp.body
    );
}

/// A passkey sign in whose passkey is removed while it waits for the user row starts no session:
/// it reads the passkey again under that lock, and the removal ran first. The removal is queued
/// on the row before the sign in, so the order is forced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_sign_in_queued_behind_its_removal_starts_no_session() {
    let app = app(db_or_skip!());
    let mut device = Device::new();
    let sid = passkey_signup(&app, &mut device, "removed_key").await;
    let uid = user_id(&app, "removed_key").await;
    assert_eq!(step_up(&app, &mut device, 0, &sid).await.status, 204);
    let resp = add_passkey(&app, &mut Device::new(), &sid, "spare", None).await;
    assert_eq!(resp.status, 204, "{}", resp.body);
    let (challenge, options) = start(&app, LOGIN_START, &json!({}), None).await;
    let credential = device.assert_from(&options, 0, ORIGIN, true);

    let mut locker = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid)
        .execute(&mut *locker)
        .await
        .unwrap();
    let removal = {
        let (router, req) = (
            app.router.clone(),
            remove_request(&device.credential_id(), &sid),
        );
        tokio::spawn(async move { send(&router, req).await })
    };
    wait_for_waiters(&app, 1).await;
    let login = {
        let (router, req) = (
            app.router.clone(),
            finish_request(LOGIN_FINISH, &challenge, &credential, None),
        );
        tokio::spawn(async move { send(&router, req).await })
    };
    wait_for_waiters(&app, 2).await;
    locker.commit().await.unwrap();
    let (removed, login) = (removal.await.unwrap(), login.await.unwrap());
    assert_eq!(removed.status, 204, "{}", removed.body);
    assert_eq!(
        (login.status, login.code()),
        (401, "invalid_credentials"),
        "{}",
        login.body
    );
    assert!(login.sid().is_none());
    assert_eq!(passkey_count(&app, uid).await, 1);
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1 AND ended_at IS NULL")
            .bind(uid)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(live, 1);
    assert_eq!(get(&app, ME, &sid).await.status, 200);
}
