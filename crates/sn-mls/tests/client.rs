#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! MlsClient: groups, adds, messages, saved state, key packages and the member checks of
//! DESIGN 4.10.2.

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::{MlsClient, MlsError};

/// Two users with one device each in a group created by the first.
fn pair() -> (User, User, Device, Device, String) {
    let alice = user(1001);
    let bob = user(2002);
    let mut a = device(&alice, 11);
    let mut b = device(&bob, 21);
    let group = a.client.create_group().unwrap();
    let pins_json = pins(&[&alice, &bob]);
    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins_json,
        &mut [&mut b],
    );
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    join(
        &mut b,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &group),
        &both,
    );
    (alice, bob, a, b, group)
}

#[test]
fn two_devices_roundtrip() {
    let (_alice, _bob, mut a, mut b, group) = pair();
    assert_eq!(a.client.epoch(&group).unwrap(), 1);
    assert_eq!(b.client.epoch(&group).unwrap(), 1);

    let m1 = send(&mut a, &group, b"hello bob");
    let out: Value = serde_json::from_str(&b.client.recv(&m1).unwrap()).unwrap();
    assert_eq!(out["kind"], "application");
    assert_eq!(out["sender"], a.dev());
    assert_eq!(unb64(out["plaintext"].as_str().unwrap()), b"hello bob");

    let m2 = send(&mut b, &group, b"hello alice");
    assert_eq!(receive(&mut a, &m2), b"hello alice");

    let members: Vec<Value> = serde_json::from_str(&a.client.members(&group).unwrap()).unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().any(|m| m["user_id"] == "2002"
        && m["device_id"] == "21"
        && unb64(m["signature_key"].as_str().unwrap()) == b.signature_key));
}

#[test]
fn three_members_group() {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let mut c = device(&carol, 30);
    let group = a.client.create_group().unwrap();
    let pins_json = pins(&[&alice, &bob, &carol]);
    let dirs = [directory(&bob, &[&b]), directory(&carol, &[&c])];

    let out = add(&mut a, &group, &dirs, &pins_json, &mut [&mut b, &mut c]);
    assert_eq!(
        out["epoch"], 0,
        "CommitOut carries the epoch before the commit"
    );
    assert_eq!(out["added"], json!([b.dev(), c.dev()]));
    assert_eq!(out["removed"], json!([]));
    let welcome = out["welcome"].as_str().unwrap();
    let all = trust(&[(&alice, &[&a]), (&bob, &[&b]), (&carol, &[&c])]);
    let r = roster(&a, &group);
    let joined_b = join(&mut b, welcome, &r, &all);
    let joined_c = join(&mut c, welcome, &r, &all);
    assert_eq!(joined_b["group_id"], group);
    assert_eq!(joined_b["epoch"], 1);
    assert_eq!(joined_b["members"].as_array().unwrap().len(), 3);
    assert_eq!(joined_c["members"], joined_b["members"]);

    let m = send(&mut c, &group, b"from carol");
    assert_eq!(receive(&mut a, &m), b"from carol");
    assert_eq!(receive(&mut b, &m), b"from carol");
    let m = send(&mut b, &group, b"from bob");
    assert_eq!(receive(&mut a, &m), b"from bob");
    assert_eq!(receive(&mut c, &m), b"from bob");
}

#[test]
fn out_of_order_within_tolerance() {
    let (_alice, _bob, mut a, mut b, group) = pair();
    // Generations 0 to 15, received newest first: each older one is at most 16 generations
    // behind the next expected generation (16), the tolerance of DESIGN 4.10.1.
    let messages: Vec<String> = (0..16)
        .map(|i| send(&mut a, &group, format!("m{i}").as_bytes()))
        .collect();
    for i in (0..16).rev() {
        assert_eq!(receive(&mut b, &messages[i]), format!("m{i}").as_bytes());
    }

    // Generations 16 to 33: after 33 the next expected is 34, so 16 and 17 are more than 16
    // behind and refused, 18 is exactly 16 behind and accepted.
    let late: Vec<String> = (0..18)
        .map(|i| send(&mut a, &group, format!("n{i}").as_bytes()))
        .collect();
    assert_eq!(receive(&mut b, &late[17]), b"n17");
    assert!(b.client.recv(&late[0]).is_err());
    assert!(b.client.recv(&late[1]).is_err());
    assert_eq!(receive(&mut b, &late[2]), b"n2");
    // The refusals left the state usable.
    let next = send(&mut a, &group, b"next");
    assert_eq!(receive(&mut b, &next), b"next");
}

#[test]
fn save_load_roundtrip() {
    let (_alice, _bob, mut a, b, group) = pair();
    let saved = b.client.save().unwrap();
    drop(b);
    let mut b2 = MlsClient::load(&saved).unwrap();
    assert_eq!(b2.epoch(&group).unwrap(), 1);
    let m = send(&mut a, &group, b"after reload");
    let out: Value = serde_json::from_str(&b2.recv(&m).unwrap()).unwrap();
    assert_eq!(unb64(out["plaintext"].as_str().unwrap()), b"after reload");
    let reply: Value = serde_json::from_str(&b2.encrypt(&group, b"reply").unwrap()).unwrap();
    assert_eq!(
        receive(&mut a, reply["mls_message"].as_str().unwrap()),
        b"reply"
    );
    // The saved state holds the device's private keys, so it is a secret (DESIGN 4.10.9 stores it
    // encrypted); a fresh save of the loaded client loads again.
    let again = MlsClient::load(&b2.save().unwrap()).unwrap();
    assert_eq!(again.epoch(&group).unwrap(), 1);
}

#[test]
fn key_package_one_time() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let pins_json = pins(&[&alice, &bob]);
    let dirs = Value::Array(vec![directory(&bob, &[&b])]).to_string();
    let entry = b.key_package_entry();
    let packages = Value::Array(vec![entry]).to_string();

    let g1 = a.client.create_group().unwrap();
    let out1: Value = serde_json::from_str(
        &a.client
            .add_devices(&g1, &packages, &dirs, &pins_json, NOW)
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&g1).unwrap();
    let g2 = a.client.create_group().unwrap();
    let out2: Value = serde_json::from_str(
        &a.client
            .add_devices(&g2, &packages, &dirs, &pins_json, NOW)
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&g2).unwrap();

    // The first welcome consumes the key package's private key; the second cannot be opened.
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    join(
        &mut b,
        out1["welcome"].as_str().unwrap(),
        &roster(&a, &g1),
        &both,
    );
    let second = out2["welcome"].as_str().unwrap();
    let r2 = roster(&a, &g2);
    assert!(try_join(&mut b, second, &r2, &both, NOW).is_err());

    // A batch of fresh packages holds no duplicate.
    let batch: Vec<String> =
        serde_json::from_str(&b.client.new_key_packages(100).unwrap()).unwrap();
    assert_eq!(batch.len(), 100);
    let unique: std::collections::HashSet<&String> = batch.iter().collect();
    assert_eq!(unique.len(), 100);
}

#[test]
fn last_resort_key_package_serves_twice() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let pins_json = pins(&[&alice, &bob]);
    let dirs = Value::Array(vec![directory(&bob, &[&b])]).to_string();
    let last: String =
        serde_json::from_str(&b.client.new_last_resort_key_package().unwrap()).unwrap();
    let packages = json!([{ "user_id": "2", "device_id": "20", "key_package": last }]).to_string();
    for _ in 0..2 {
        let group = a.client.create_group().unwrap();
        let out: Value = serde_json::from_str(
            &a.client
                .add_devices(&group, &packages, &dirs, &pins_json, NOW)
                .unwrap(),
        )
        .unwrap();
        a.client.merge_pending_commit(&group).unwrap();
        let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
        join(
            &mut b,
            out["welcome"].as_str().unwrap(),
            &roster(&a, &group),
            &both,
        );
        let m = send(&mut a, &group, b"via last resort");
        assert_eq!(receive(&mut b, &m), b"via last resort");
    }
}

#[test]
fn add_devices_rejects_uncertified() {
    let alice = user(1);
    let bob = user(2);
    let mallory = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let pins_json = pins(&[&alice, &bob]);
    let group = a.client.create_group().unwrap();
    let entry = b.key_package_entry();
    let packages = Value::Array(vec![entry.clone()]).to_string();

    let attempt = |a: &mut Device, dir: Value, packages: &str, pins_json: &str| {
        a.client.add_devices(
            &group,
            packages,
            &Value::Array(vec![dir]).to_string(),
            pins_json,
            NOW,
        )
    };

    // A ghost device: listed by the server with no valid certificate.
    let mut dir = directory(&bob, &[&b]);
    dir["devices"][0]["certificate"] = json!(b64(&[0u8; 64]));
    assert!(matches!(
        attempt(&mut a, dir, &packages, &pins_json),
        Err(MlsError::Untrusted(_))
    ));

    // The server substitutes another identity key and a certificate it signed for the real
    // device key: everything verifies except the pin.
    let forged = sn_mls::sign_device_certificate(
        &mallory.seed,
        "2",
        "20",
        &b.signature_key,
        b.issued_at_ms,
        b.expires_at_ms,
    )
    .unwrap();
    let mut dir = directory(&bob, &[&b]);
    dir["identity_key"] = json!(b64(&mallory.public));
    dir["devices"][0]["certificate"] = json!(b64(&forged));
    assert!(matches!(
        attempt(&mut a, dir, &packages, &pins_json),
        Err(MlsError::Untrusted(_))
    ));

    // The device is missing from the directory.
    let dir = directory(&bob, &[]);
    assert!(matches!(
        attempt(&mut a, dir, &packages, &pins_json),
        Err(MlsError::Untrusted(_))
    ));

    // No pin for the user.
    let dir = directory(&bob, &[&b]);
    assert!(matches!(
        attempt(&mut a, dir, &packages, &pins(&[&alice])),
        Err(MlsError::Untrusted(_))
    ));

    // The certificate is valid but expired at now_ms.
    let dir = directory(&bob, &[&b]);
    let r = a.client.add_devices(
        &group,
        &packages,
        &Value::Array(vec![dir]).to_string(),
        &pins_json,
        NOW + 14 * DAY,
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))));

    // A client with the right credential "2:20" but another signature key than the certified
    // one: everything verifies except the leaf key.
    let impostor_keys = sn_mls::generate_signature_keypair().unwrap();
    let mut impostor = MlsClient::create(&impostor_keys, "2", "20").unwrap();
    let impostor_package: Vec<String> =
        serde_json::from_str(&impostor.new_key_packages(1).unwrap()).unwrap();
    let wrong = json!({ "user_id": "2", "device_id": "20", "key_package": impostor_package[0] });
    let dir = directory(&bob, &[&b]);
    let r = attempt(
        &mut a,
        dir,
        &Value::Array(vec![wrong]).to_string(),
        &pins_json,
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))));

    // The credential names another device id than the entry claims, under a valid certificate
    // for that id over the same key: everything verifies except the credential.
    let mut renamed = entry.clone();
    renamed["device_id"] = json!("22");
    let mut b22 = b.directory_entry();
    b22["id"] = json!("22");
    let cert22 = sn_mls::sign_device_certificate(
        &bob.seed,
        "2",
        "22",
        &b.signature_key,
        b.issued_at_ms,
        b.expires_at_ms,
    )
    .unwrap();
    b22["certificate"] = json!(b64(&cert22));
    let mut dir = directory(&bob, &[&b]);
    dir["devices"] = json!([b22]);
    let r = attempt(
        &mut a,
        dir,
        &Value::Array(vec![renamed]).to_string(),
        &pins_json,
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))));

    // Nothing was committed by the refused attempts; the honest add still works.
    assert_eq!(a.client.epoch(&group).unwrap(), 0);
    let dir = directory(&bob, &[&b]);
    attempt(&mut a, dir, &packages, &pins_json).unwrap();
}

#[test]
fn add_devices_rejects_rotation_due() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let packages = Value::Array(vec![b.key_package_entry()]).to_string();
    let mut dir = directory(&bob, &[&b]);
    dir["rotation_due"] = json!(true);
    let r = a.client.add_devices(
        &group,
        &packages,
        &Value::Array(vec![dir]).to_string(),
        &pins(&[&alice, &bob]),
        NOW,
    );
    match r {
        Err(MlsError::Untrusted(reason)) => assert!(reason.contains("rotation"), "{reason}"),
        other => panic!("expected Untrusted, got {other:?}"),
    }
}

#[test]
fn credential_identity_format() {
    let (_alice, _bob, a, b, group) = pair();
    let members: Vec<Value> = serde_json::from_str(&b.client.members(&group).unwrap()).unwrap();
    let mut ids: Vec<String> = members
        .iter()
        .map(|m| {
            format!(
                "{}:{}",
                m["user_id"].as_str().unwrap(),
                m["device_id"].as_str().unwrap()
            )
        })
        .collect();
    ids.sort();
    assert_eq!(ids, ["1001:11", "2002:21"]);
    drop(a);

    // Ids must be ASCII decimal without sign, leading zero or separator.
    let keypair = sn_mls::generate_signature_keypair().unwrap();
    for (user_id, device_id) in [
        ("", "1"),
        ("1", ""),
        ("01", "1"),
        ("1", "+1"),
        ("-1", "1"),
        ("1:2", "3"),
        ("1", "2 "),
        ("0", "1"),
        ("99999999999999999999", "1"),
        ("١", "1"),
    ] {
        assert!(
            matches!(
                MlsClient::create(&keypair, user_id, device_id),
                Err(MlsError::Input(_))
            ),
            "{user_id:?} {device_id:?}"
        );
    }
    MlsClient::create(&keypair, "9223372036854775807", "1").unwrap();
}

/// The newer state forgets keys it used; a saved state taken earlier still holds them. sn-mls
/// cannot tell an older saved state from the latest one, so this is the documented limit: the
/// local store must keep only the latest save (DESIGN 4.10.9).
#[test]
fn rolled_back_state_is_not_detected() {
    let (_alice, _bob, mut a, mut b, group) = pair();
    let old = b.client.save().unwrap();
    let m = send(&mut a, &group, b"once");
    assert_eq!(receive(&mut b, &m), b"once");
    assert!(
        b.client.recv(&m).is_err(),
        "the live state refuses the replay"
    );
    let mut rolled_back = MlsClient::load(&old).unwrap();
    let out: Value = serde_json::from_str(&rolled_back.recv(&m).unwrap()).unwrap();
    assert_eq!(unb64(out["plaintext"].as_str().unwrap()), b"once");
}

#[test]
fn unknown_group_is_reported() {
    let (_alice, _bob, mut a, _b, group) = pair();
    let m = send(&mut a, &group, b"x");
    let mut stranger = device(&user(9), 90);
    assert!(matches!(
        stranger.client.recv(&m),
        Err(MlsError::UnknownGroup)
    ));
    assert!(matches!(
        stranger.client.epoch(&group),
        Err(MlsError::UnknownGroup)
    ));
    assert!(matches!(
        stranger.client.encrypt(&group, b"x"),
        Err(MlsError::UnknownGroup)
    ));
}

/// A Welcome with any single flipped bit is refused without spending the key package: the
/// genuine Welcome still joins afterwards.
#[test]
fn tampered_welcome_keeps_the_key_package() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins(&[&bob]),
        &mut [&mut b],
    );
    let welcome = unb64(out["welcome"].as_str().unwrap());
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    let r = roster(&a, &group);
    let bits = welcome.len() * 8;
    for i in 0..300 {
        let bit = (i * 7919) % bits;
        let mut bad = welcome.clone();
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(
            try_join(&mut b, &b64(&bad), &r, &both, NOW).is_err(),
            "flip of bit {bit} joined"
        );
    }
    join(&mut b, out["welcome"].as_str().unwrap(), &r, &both);
    let m = send(&mut a, &group, b"after 300 bad welcomes");
    assert_eq!(receive(&mut b, &m), b"after 300 bad welcomes");
}

/// An error repeats at most 64 bytes of any input it names.
#[test]
fn errors_echo_at_most_64_bytes() {
    let alice = user(1);
    let mut a = device(&alice, 10);
    let group = a.client.create_group().unwrap();
    let long = "7".repeat(1 << 20);
    let entry = json!({ "user_id": "2", "device_id": long, "key_package": "AAAA" });
    let packages = Value::Array(vec![entry.clone(), entry]).to_string();
    let e = a
        .client
        .add_devices(&group, &packages, "[]", "{}", NOW)
        .unwrap_err();
    assert!(e.to_string().len() < 200, "{} bytes", e.to_string().len());
}
