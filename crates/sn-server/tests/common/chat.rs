#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, and each test file uses some of them"
)]

//! A chat client for the assembled application: the native sn-mls crate plays the browser, and
//! every step goes through the mounted routes (DESIGN 4.10.4 to 4.10.6).

use base64::Engine as _;
use serde_json::{Value, json};
use sn_api::App;

use super::{PASSWORD, b64, call, login};

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub fn unb64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

pub fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// A user with the identity only their client knows.
pub struct Person {
    pub name: String,
    pub id: String,
    pub seed: Vec<u8>,
    pub key: Vec<u8>,
    pub sid: String,
}

/// A certified device with its native MLS client and the session bound to it.
pub struct Dev {
    pub user_id: String,
    pub sid: String,
    pub id: String,
    pub client: sn_mls::MlsClient,
}

/// A registered device that was never certified, or not yet.
pub struct Registered {
    pub sid: String,
    pub id: String,
    pub pair: Vec<u8>,
    pub public: Vec<u8>,
}

/// Signs `name` up with a fresh identity.
pub async fn person(app: &App, name: &str) -> Person {
    let v: Value = serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
    let seed = unb64(v["seed"].as_str().unwrap());
    let key = unb64(v["public"].as_str().unwrap());
    let recovery = sn_mls::recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let e: Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(&seed, &recovery).unwrap()).unwrap();
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(json!({
            "username": name, "password": PASSWORD, "birth_month": "1990-05",
            "terms_version": 1, "invite_code": null,
            "identity": {"identity_key": b64(&key), "escrow": e["escrow"], "escrow_salt": e["escrow_salt"]},
        })),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    Person {
        name: name.to_owned(),
        id: ["id", "user_id"]
            .iter()
            .find_map(|k| resp.body["me"][k].as_str())
            .or_else(|| resp.body["me"]["user"]["id"].as_str())
            .unwrap_or_else(|| panic!("no user id in {}", resp.body["me"]))
            .to_owned(),
        seed,
        key,
        sid: resp.sid.unwrap(),
    }
}

/// Each follows the other, so each may message the other.
pub async fn befriend(app: &App, a: &Person, b: &Person) {
    for (who, whom) in [(a, b), (b, a)] {
        let r = call(
            app,
            "PUT",
            &format!("/api/v1/users/{}/follow", whom.id),
            Some(&who.sid),
            Some(json!({})),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
}

/// A new device of `p`, registered from a new session and not certified.
pub async fn register(app: &App, p: &Person, label: &str) -> Registered {
    let sid = login(app, &p.name).await.sid.unwrap();
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let public = sn_mls::signature_public_key(&pair).unwrap();
    let r = call(
        app,
        "POST",
        "/api/v1/devices",
        Some(&sid),
        Some(json!({"name": label, "signature_key": b64(&public)})),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    Registered {
        sid,
        id: r.body["id"].as_str().unwrap().to_owned(),
        pair,
        public,
    }
}

/// Certifies a registered device at identity seq 1.
pub async fn certify(app: &App, p: &Person, d: &Registered) {
    let issued = now_ms();
    let expires = issued + 14 * DAY_MS;
    let cert =
        sn_mls::sign_device_certificate(&p.seed, &p.id, &d.id, &d.public, issued, expires).unwrap();
    let r = call(
        app,
        "PUT",
        &format!("/api/v1/devices/{}/certificate", d.id),
        Some(&d.sid),
        Some(json!({
            "identity_seq": 1, "issued_at_ms": issued, "expires_at_ms": expires,
            "certificate": b64(&cert),
        })),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

/// The client of a registered device, with its key packages stocked on the server.
pub async fn stock(app: &App, p: &Person, d: &Registered) -> Dev {
    let mut client = sn_mls::MlsClient::create(&d.pair, &p.id, &d.id).unwrap();
    let packages: Vec<String> = serde_json::from_str(&client.new_key_packages(5).unwrap()).unwrap();
    let last: String =
        serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
    let r = call(
        app,
        "POST",
        &format!("/api/v1/devices/{}/key-packages", d.id),
        Some(&d.sid),
        Some(json!({"key_packages": packages, "last_resort": last})),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    Dev {
        user_id: p.id.clone(),
        sid: d.sid.clone(),
        id: d.id.clone(),
        client,
    }
}

/// A registered, certified device with stocked key packages.
pub async fn device(app: &App, p: &Person, label: &str) -> Dev {
    let d = register(app, p, label).await;
    certify(app, p, &d).await;
    stock(app, p, &d).await
}

/// The pins of the given users, as their clients hold them.
pub fn pins(people: &[&Person]) -> String {
    let mut map = serde_json::Map::new();
    for p in people {
        map.insert(p.id.clone(), json!({"identity_key": b64(&p.key), "seq": 1}));
    }
    Value::Object(map).to_string()
}

/// The directories of the given users, read through the route as `sid`.
pub async fn directories(app: &App, sid: &str, users: &[&Person]) -> String {
    let mut all = Vec::new();
    for p in users {
        let r = call(
            app,
            "GET",
            &format!("/api/v1/users/{}/devices", p.id),
            Some(sid),
            None,
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        all.push(r.body);
    }
    Value::Array(all).to_string()
}

/// A client message id: 32 hex characters, distinct within the run.
pub fn msg_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    format!(
        "{:016x}{:016x}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// One send of an MLS message by `d`.
pub async fn send_raw(
    app: &App,
    sid: &str,
    cid: &str,
    device: &str,
    mls: &str,
    declared: Option<(&[String], &[String])>,
    welcome: Option<&str>,
) -> super::Resp {
    call(
        app,
        "POST",
        &format!("/api/v1/conversations/{cid}/messages"),
        Some(sid),
        Some(json!({
            "device_id": device,
            "client_msg_id": msg_id(),
            "mls_message": mls,
            "declared": declared.map(|(a, r)| json!({"adds": a, "removes": r})),
            "welcome": welcome,
        })),
    )
    .await
}

/// `d` encrypts `text` into the group and sends it.
pub async fn say(app: &App, d: &mut Dev, cid: &str, group: &str, text: &str) -> super::Resp {
    let out: Value =
        serde_json::from_str(&d.client.encrypt(group, text.as_bytes()).unwrap()).unwrap();
    send_raw(
        app,
        &d.sid,
        cid,
        &d.id,
        out["mls_message"].as_str().unwrap(),
        None,
        None,
    )
    .await
}

/// A conversation `creator` makes with one device of each of `others`, every device added by
/// one commit with its Welcome: (conversation id, group id). The creator's client has merged
/// the commit.
pub async fn create(
    app: &App,
    creator: &mut Dev,
    creator_p: &Person,
    others: &[(&Person, &Dev)],
    direct: bool,
) -> (String, String) {
    let mut packages = Vec::new();
    let mut who: Vec<&Person> = vec![creator_p];
    for (p, _) in others {
        who.push(p);
        let r = call(
            app,
            "POST",
            &format!("/api/v1/users/{}/key-packages/claim", p.id),
            Some(&creator.sid),
            Some(json!({})),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        for pkg in r.body["packages"].as_array().unwrap() {
            packages.push(json!({
                "user_id": p.id, "device_id": pkg["device_id"], "key_package": pkg["key_package"],
            }));
        }
    }
    let group = creator.client.create_group().unwrap();
    let created = call(
        app,
        "POST",
        "/api/v1/conversations",
        Some(&creator.sid),
        Some(json!({
            "device_id": creator.id,
            "member_user_ids": others.iter().map(|(p, _)| p.id.clone()).collect::<Vec<_>>(),
            "group_id": group,
            "is_direct": direct,
        })),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let cid = created.body["id"].as_str().unwrap().to_owned();
    let dirs = directories(app, &creator.sid, &who).await;
    let out: Value = serde_json::from_str(
        &creator
            .client
            .add_devices(
                &group,
                &Value::Array(packages).to_string(),
                &dirs,
                &pins(&who),
                now_ms(),
            )
            .unwrap(),
    )
    .unwrap();
    let added: Vec<String> = out["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device_id"].as_str().unwrap().to_owned())
        .collect();
    let sent = send_raw(
        app,
        &creator.sid,
        &cid,
        &creator.id,
        out["commit"].as_str().unwrap(),
        Some((&added, &[])),
        out["welcome"].as_str(),
    )
    .await;
    assert_eq!(sent.status, 201, "{}", sent.body);
    creator.client.merge_pending_commit(&group).unwrap();
    (cid, group)
}

/// The Welcome rows `d` can read.
pub async fn welcomes(app: &App, d: &Dev) -> Vec<Value> {
    let r = call(
        app,
        "GET",
        &format!("/api/v1/devices/{}/welcomes", d.id),
        Some(&d.sid),
        None,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
        .as_array()
        .cloned()
        .unwrap_or_else(|| r.body["items"].as_array().cloned().unwrap_or_default())
}

fn device_ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|d| match d {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => other["device_id"].as_str().unwrap().to_owned(),
        })
        .collect()
}

/// `d` joins the group of a Welcome row; its group id.
pub async fn join(app: &App, d: &mut Dev, row: &Value, people: &[&Person]) -> String {
    let dirs = directories(app, &d.sid, people).await;
    let group = row["group_id"].as_str().unwrap();
    let joined: Value = serde_json::from_str(
        &d.client
            .join(
                row["welcome"].as_str().unwrap(),
                group,
                row["epoch"].as_u64().unwrap(),
                &device_ids(&row["roster"]),
                &device_ids(&row["added"]),
                &dirs,
                &pins(people),
                now_ms(),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(joined["group_id"], group);
    group.to_owned()
}

/// The envelopes of a conversation after `after`, as `d` fetches them.
pub async fn fetch(app: &App, d: &Dev, cid: &str, after: i64) -> Vec<Value> {
    let r = call(
        app,
        "GET",
        &format!(
            "/api/v1/conversations/{cid}/messages?device_id={}&after_seq={after}&limit=200",
            d.id
        ),
        Some(&d.sid),
        None,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.body["items"].as_array().unwrap().clone()
}

/// What `d` reads of one envelope: the plaintext of an application message, None otherwise.
pub async fn read(app: &App, d: &mut Dev, env: &Value, people: &[&Person]) -> Option<String> {
    let dirs = directories(app, &d.sid, people).await;
    let declared = |key: &str| -> Vec<String> {
        env["declared"][key]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    };
    let out: Value = serde_json::from_str(
        &d.client
            .process(
                env["mls_message"].as_str().unwrap(),
                &declared("adds"),
                &declared("removes"),
                &dirs,
                &pins(people),
                now_ms(),
            )
            .unwrap(),
    )
    .unwrap();
    (out["kind"] == "application")
        .then(|| String::from_utf8(unb64(out["plaintext"].as_str().unwrap())).unwrap())
}
