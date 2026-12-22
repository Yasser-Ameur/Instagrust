//! Users, devices, directories and pins built through the public API, shared by the client tests.

#![allow(
    dead_code,
    reason = "each test binary uses a different subset of these helpers"
)]

pub mod raw;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use sn_mls::{
    MlsClient, MlsError, generate_identity, generate_signature_keypair, sign_device_certificate,
    signature_public_key,
};

/// The time every test pretends it is, in Unix milliseconds.
pub const NOW: i64 = 1_800_000_000_000;
pub const DAY: i64 = 86_400_000;

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn unb64(text: &str) -> Vec<u8> {
    B64.decode(text).unwrap()
}

pub struct User {
    pub id: String,
    pub seed: Vec<u8>,
    pub public: Vec<u8>,
    pub seq: i64,
}

pub fn user(id: u64) -> User {
    let identity: Value = serde_json::from_str(&generate_identity().unwrap()).unwrap();
    User {
        id: id.to_string(),
        seed: unb64(identity["seed"].as_str().unwrap()),
        public: unb64(identity["public"].as_str().unwrap()),
        seq: 1,
    }
}

pub struct Device {
    pub user_id: String,
    pub device_id: String,
    pub keypair: Vec<u8>,
    pub signature_key: Vec<u8>,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    pub certificate: Vec<u8>,
    pub client: MlsClient,
}

impl Device {
    pub fn dev(&self) -> Value {
        json!({ "user_id": self.user_id, "device_id": self.device_id })
    }

    /// One fresh key package of this device, as an entry of key_packages_json.
    pub fn key_package_entry(&mut self) -> Value {
        let packages: Vec<String> =
            serde_json::from_str(&self.client.new_key_packages(1).unwrap()).unwrap();
        json!({ "user_id": self.user_id, "device_id": self.device_id, "key_package": packages[0] })
    }

    /// The device entry of a Directory.
    pub fn directory_entry(&self) -> Value {
        json!({
            "id": self.device_id,
            "signature_key": b64(&self.signature_key),
            "certificate": b64(&self.certificate),
            "issued_at_ms": self.issued_at_ms,
            "expires_at_ms": self.expires_at_ms,
        })
    }
}

/// A device of `user` certified by the user's identity seed for days -1 to +13 around NOW.
pub fn device(user: &User, device_id: u64) -> Device {
    let keypair = generate_signature_keypair().unwrap();
    let signature_key = signature_public_key(&keypair).unwrap();
    let device_id = device_id.to_string();
    let issued_at_ms = NOW - DAY;
    let expires_at_ms = NOW + 13 * DAY;
    let certificate = sign_device_certificate(
        &user.seed,
        &user.id,
        &device_id,
        &signature_key,
        issued_at_ms,
        expires_at_ms,
    )
    .unwrap();
    let client = MlsClient::create(&keypair, &user.id, &device_id).unwrap();
    Device {
        user_id: user.id.clone(),
        device_id,
        keypair,
        signature_key,
        issued_at_ms,
        expires_at_ms,
        certificate,
        client,
    }
}

/// Gives `d` a new certificate from its user's identity for `issued_at_ms` to `expires_at_ms`,
/// as a renewal does; the device keeps its key.
pub fn recertify(user: &User, d: &mut Device, issued_at_ms: i64, expires_at_ms: i64) {
    d.certificate = sign_device_certificate(
        &user.seed,
        &user.id,
        &d.device_id,
        &d.signature_key,
        issued_at_ms,
        expires_at_ms,
    )
    .unwrap();
    d.issued_at_ms = issued_at_ms;
    d.expires_at_ms = expires_at_ms;
}

pub fn directory(user: &User, devices: &[&Device]) -> Value {
    json!({
        "user_id": user.id,
        "identity_key": b64(&user.public),
        "identity_seq": user.seq,
        "prev_identity_key": null,
        "rotation_signature": null,
        "rotation_due": false,
        "identity_reset_at": null,
        "devices": devices.iter().map(|d| d.directory_entry()).collect::<Vec<_>>(),
    })
}

pub fn pins(users: &[&User]) -> String {
    let mut map = serde_json::Map::new();
    for user in users {
        map.insert(
            user.id.clone(),
            json!({ "identity_key": b64(&user.public), "seq": user.seq }),
        );
    }
    Value::Object(map).to_string()
}

/// Adds `targets` to `group_id` from `adder`, merges the pending commit, and returns CommitOut.
pub fn add(
    adder: &mut Device,
    group_id: &str,
    directories: &[Value],
    pins_json: &str,
    targets: &mut [&mut Device],
) -> Value {
    let packages: Vec<Value> = targets.iter_mut().map(|t| t.key_package_entry()).collect();
    let out = adder
        .client
        .add_devices(
            group_id,
            &Value::Array(packages).to_string(),
            &Value::Array(directories.to_vec()).to_string(),
            pins_json,
            NOW,
        )
        .unwrap();
    adder.client.merge_pending_commit(group_id).unwrap();
    serde_json::from_str(&out).unwrap()
}

/// Encrypts `text` from `from` and returns the MLS message in base64.
pub fn send(from: &mut Device, group_id: &str, text: &[u8]) -> String {
    let out: Value = serde_json::from_str(&from.client.encrypt(group_id, text).unwrap()).unwrap();
    out["mls_message"].as_str().unwrap().to_owned()
}

/// The directories and pins a device checks other devices with.
pub struct Trust {
    pub dirs: String,
    pub pins: String,
}

impl Trust {
    /// No directory and no pin: enough for application messages and commits that add nothing.
    pub fn none() -> Trust {
        Trust {
            dirs: "[]".into(),
            pins: "{}".into(),
        }
    }
}

/// The directory of each user with the listed devices, and a pin for each user.
pub fn trust(entries: &[(&User, &[&Device])]) -> Trust {
    let dirs: Vec<Value> = entries.iter().map(|(u, d)| directory(u, d)).collect();
    let users: Vec<&User> = entries.iter().map(|(u, _)| *u).collect();
    trust_of(&dirs, &users)
}

/// These directories, and a pin for each of these users.
pub fn trust_of(dirs: &[Value], users: &[&User]) -> Trust {
    Trust {
        dirs: Value::Array(dirs.to_vec()).to_string(),
        pins: pins(users),
    }
}

/// The device ids a CommitOut lists, as the delivery service declares them.
pub fn declared(out: &Value) -> (Vec<String>, Vec<String>) {
    let ids = |key: &str| -> Vec<String> {
        out[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["device_id"].as_str().unwrap().to_owned())
            .collect()
    };
    (ids("added"), ids("removed"))
}

/// A message that declares nothing, read at NOW: what every application message is.
pub trait Recv {
    fn recv(&mut self, message: &str) -> Result<String, MlsError>;
}

impl Recv for MlsClient {
    fn recv(&mut self, message: &str) -> Result<String, MlsError> {
        self.process(message, &[], &[], "[]", "{}", NOW)
    }
}

/// Processes an application message and returns its plaintext.
pub fn receive(to: &mut Device, message: &str) -> Vec<u8> {
    let out: Value = serde_json::from_str(&to.client.recv(message).unwrap()).unwrap();
    assert_eq!(out["kind"], "application", "{out}");
    unb64(out["plaintext"].as_str().unwrap())
}

/// What a joining device expects of a Welcome: the group id, its current epoch, the device ids
/// of the current leaves and those the Welcome's commit added, as the server's conversation
/// view names them. An empty `added` stands for the joining device alone.
pub struct Roster {
    pub group: String,
    pub epoch: u64,
    pub devices: Vec<String>,
    pub added: Vec<String>,
}

/// The roster of `group` as `of`, a member that merged the latest commit, sees it.
pub fn roster(of: &Device, group: &str) -> Roster {
    let members: Vec<Value> = serde_json::from_str(&of.client.members(group).unwrap()).unwrap();
    Roster {
        group: group.to_owned(),
        epoch: of.client.epoch(group).unwrap(),
        devices: members
            .iter()
            .map(|m| m["device_id"].as_str().unwrap().to_owned())
            .collect(),
        added: Vec::new(),
    }
}

/// Joins from `welcome` with `r` expected, checking every member against `t` at `now`.
pub fn try_join(
    to: &mut Device,
    welcome: &str,
    r: &Roster,
    t: &Trust,
    now: i64,
) -> Result<String, MlsError> {
    let added = if r.added.is_empty() {
        vec![to.device_id.clone()]
    } else {
        r.added.clone()
    };
    to.client.join(
        welcome, &r.group, r.epoch, &r.devices, &added, &t.dirs, &t.pins, now,
    )
}

/// Joins from `welcome` with `r` expected, checking every member against `t` at NOW, and
/// returns Joined.
pub fn join(to: &mut Device, welcome: &str, r: &Roster, t: &Trust) -> Value {
    serde_json::from_str(&try_join(to, welcome, r, t, NOW).unwrap()).unwrap()
}

/// Processes the commit of a CommitOut with the lists it declares, checked against `t` at NOW,
/// and returns the Processed JSON of the merged commit.
pub fn apply(to: &mut Device, out: &Value, t: &Trust) -> Value {
    let processed = try_apply(to, out, t).unwrap();
    let processed: Value = serde_json::from_str(&processed).unwrap();
    assert_eq!(processed["kind"], "commit", "{processed}");
    processed
}

/// The same, returning the result as it comes.
pub fn try_apply(to: &mut Device, out: &Value, t: &Trust) -> Result<String, MlsError> {
    let (adds, removes) = declared(out);
    to.client.process(
        out["commit"].as_str().unwrap(),
        &adds,
        &removes,
        &t.dirs,
        &t.pins,
        NOW,
    )
}

/// The storage keys of a saved state, in the layout `MlsClient::save` writes: the magic, three
/// length-prefixed fields, a count, the length-prefixed key and value pairs, the digest.
pub fn stored_keys(state: &[u8]) -> Vec<Vec<u8>> {
    let body = &state[..state.len() - 32];
    let length = |at: usize| u32::from_be_bytes(body[at..at + 4].try_into().unwrap()) as usize;
    let mut at = 8;
    for _ in 0..3 {
        at += 4 + length(at);
    }
    let count = length(at);
    at += 4;
    let mut keys = Vec::new();
    for _ in 0..count {
        let n = length(at);
        keys.push(body[at + 4..at + 4 + n].to_vec());
        at += 4 + n;
        at += 4 + length(at);
    }
    assert_eq!(at, body.len());
    keys
}

/// Whether a saved state holds an own commit record (`SnOwnCommit`) for any group.
pub fn holds_own_commit_record(state: &[u8]) -> bool {
    stored_keys(state)
        .iter()
        .any(|k| k.starts_with(b"SnOwnCommit"))
}
