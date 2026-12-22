#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! What MLS gives against members who leave or arrive, replays, stale and future epochs,
//! strangers and misdirected welcomes, as far as THREAT-MODEL 7.1 claims it.

mod common;

use common::*;
use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde_json::{Value, json};
use sn_mls::MlsError;

struct Three {
    alice: User,
    bob: User,
    carol: User,
    a: Device,
    b: Device,
    c: Device,
    group: String,
}

fn three() -> Three {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let mut c = device(&carol, 30);
    let group = a.client.create_group().unwrap();
    let dirs = [directory(&bob, &[&b]), directory(&carol, &[&c])];
    let out = add(
        &mut a,
        &group,
        &dirs,
        &pins(&[&alice, &bob, &carol]),
        &mut [&mut b, &mut c],
    );
    let welcome = out["welcome"].as_str().unwrap();
    let all = trust(&[(&alice, &[&a]), (&bob, &[&b]), (&carol, &[&c])]);
    let r = roster(&a, &group);
    join(&mut b, welcome, &r, &all);
    join(&mut c, welcome, &r, &all);
    Three {
        alice,
        bob,
        carol,
        a,
        b,
        c,
        group,
    }
}

fn remove(adder: &mut Device, group: &str, gone: &Device) -> Value {
    let out: Value = serde_json::from_str(
        &adder
            .client
            .remove_devices(group, &json!([gone.dev()]).to_string())
            .unwrap(),
    )
    .unwrap();
    adder.client.merge_pending_commit(group).unwrap();
    out
}

/// After a commit removes a device, that device cannot read messages of the new epoch: the
/// removal is a post compromise boundary for it (THREAT-MODEL 7.1, 7.3 revoked device).
#[test]
fn removed_member_cannot_decrypt_later_epochs() {
    let mut t = three();
    let out = remove(&mut t.a, &t.group, &t.c);
    assert_eq!(out["welcome"], Value::Null);
    assert_eq!(out["removed"], json!([t.c.dev()]));
    let processed = apply(&mut t.b, &out, &Trust::none());
    assert_eq!(processed["epoch"], 2);
    assert_eq!(processed["removed"].as_array().unwrap().len(), 1);
    assert_eq!(processed["removed"][0]["device_id"], "30");
    assert_eq!(
        processed["removed"][0]["signature_key"],
        b64(&t.c.signature_key)
    );
    assert_eq!(processed["added"], json!([]));

    // The removed device processing its own removal does not give it the new epoch.
    let _ = try_apply(&mut t.c, &out, &Trust::none());
    let m = send(&mut t.a, &t.group, b"after removal");
    assert_eq!(receive(&mut t.b, &m), b"after removal");
    assert!(t.c.client.recv(&m).is_err());
    let members: Vec<Value> = serde_json::from_str(&t.b.client.members(&t.group).unwrap()).unwrap();
    assert_eq!(members.len(), 2);
}

/// A device added later cannot read what was sent before it joined.
#[test]
fn new_member_cannot_decrypt_earlier_messages() {
    let mut t = three();
    let before = send(&mut t.a, &t.group, b"before dave");
    assert_eq!(receive(&mut t.b, &before), b"before dave");
    let dave = user(4);
    let mut d = device(&dave, 40);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&dave, &[&d])],
        &pins(&[&t.alice, &dave]),
        &mut [&mut d],
    );
    let all = trust(&[
        (&t.alice, &[&t.a]),
        (&t.bob, &[&t.b]),
        (&t.carol, &[&t.c]),
        (&dave, &[&d]),
    ]);
    join(
        &mut d,
        out["welcome"].as_str().unwrap(),
        &roster(&t.a, &t.group),
        &all,
    );
    assert!(d.client.recv(&before).is_err());
    let after = send(&mut t.a, &t.group, b"after dave");
    assert_eq!(receive(&mut d, &after), b"after dave");
}

/// Forward secrecy across epochs: a message stays readable for max_past_epochs (2) epochs after
/// its own, then its keys are gone.
#[test]
fn old_epoch_keys_are_deleted() {
    let mut t = three();
    let stale = send(&mut t.a, &t.group, b"epoch one");
    let kept = send(&mut t.a, &t.group, b"epoch one again");
    for i in 0..3u64 {
        let user_i = user(50 + i);
        let mut d = device(&user_i, 500 + i);
        let out = add(
            &mut t.a,
            &t.group,
            &[directory(&user_i, &[&d])],
            &pins(&[&t.alice, &user_i]),
            &mut [&mut d],
        );
        apply(&mut t.b, &out, &trust(&[(&user_i, &[&d])]));
        if i == 1 {
            // Two epochs later the epoch 1 message still opens.
            assert_eq!(receive(&mut t.b, &kept), b"epoch one again");
        }
    }
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 4);
    assert!(t.b.client.recv(&stale).is_err());
}

#[test]
fn replayed_message_is_refused_and_state_survives() {
    let mut t = three();
    let m = send(&mut t.a, &t.group, b"once");
    assert_eq!(receive(&mut t.b, &m), b"once");
    for _ in 0..3 {
        assert!(t.b.client.recv(&m).is_err());
    }
    let next = send(&mut t.a, &t.group, b"twice");
    assert_eq!(receive(&mut t.b, &next), b"twice");
    let reply = send(&mut t.b, &t.group, b"reply");
    assert_eq!(receive(&mut t.a, &reply), b"reply");

    // A replayed commit is refused too and leaves the epoch alone.
    let dave = user(4);
    let mut d = device(&dave, 40);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&dave, &[&d])],
        &pins(&[&dave]),
        &mut [&mut d],
    );
    apply(&mut t.b, &out, &trust(&[(&dave, &[&d])]));
    assert!(t.b.client.recv(out["commit"].as_str().unwrap()).is_err());
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 2);
}

#[test]
fn future_epoch_message_is_refused_and_state_survives() {
    let mut t = three();
    let dave = user(4);
    let mut d = device(&dave, 40);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&dave, &[&d])],
        &pins(&[&dave]),
        &mut [&mut d],
    );
    let future = send(&mut t.a, &t.group, b"epoch two");
    assert!(t.b.client.recv(&future).is_err());
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 1);
    apply(&mut t.b, &out, &trust(&[(&dave, &[&d])]));
    assert_eq!(receive(&mut t.b, &future), b"epoch two");
}

/// A stranger who knows the group id builds its own group under that id and sends a commit at
/// the members' epoch. Members cannot decrypt it and their state does not move.
#[test]
fn commit_from_a_non_member_is_refused() {
    let mut t = three();
    let group_bytes = unb64(&t.group);
    let provider = OpenMlsRustCrypto::default();
    let cs = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
    let signer = SignatureKeyPair::new(cs.signature_algorithm()).unwrap();
    let credential = CredentialWithKey {
        credential: BasicCredential::new(b"1:10".to_vec()).into(),
        signature_key: signer.public().into(),
    };
    let config = MlsGroupCreateConfig::builder()
        .ciphersuite(cs)
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .build();
    let mut fake = MlsGroup::new_with_group_id(
        &provider,
        &signer,
        &config,
        GroupId::from_slice(&group_bytes),
        credential,
    )
    .unwrap();
    // Two adds bring the fake group to epoch 1, the members' epoch, before its third commit.
    let mut commit_bytes = Vec::new();
    for i in 0..3 {
        let other = SignatureKeyPair::new(cs.signature_algorithm()).unwrap();
        let cred = CredentialWithKey {
            credential: BasicCredential::new(format!("9:{i}").into_bytes()).into(),
            signature_key: other.public().into(),
        };
        let kp = KeyPackage::builder()
            .build(cs, &provider, &other, cred)
            .unwrap();
        let (commit, _, _) = fake
            .add_members(&provider, &signer, &[kp.key_package().clone()])
            .unwrap();
        fake.merge_pending_commit(&provider).unwrap();
        commit_bytes = commit.tls_serialize_detached().unwrap();
        if fake.epoch().as_u64() == 2 {
            break;
        }
    }
    let commit = b64(&commit_bytes);
    assert!(t.b.client.recv(&commit).is_err());
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 1);
    let m = send(&mut t.c, &t.group, b"still fine");
    assert_eq!(receive(&mut t.b, &m), b"still fine");
}

#[test]
fn welcome_for_another_device_is_refused() {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let mut c = device(&carol, 30);
    let group = a.client.create_group().unwrap();
    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins(&[&bob]),
        &mut [&mut b],
    );
    let welcome = out["welcome"].as_str().unwrap();
    let pair = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    let r = roster(&a, &group);
    assert!(try_join(&mut c, welcome, &r, &pair, NOW).is_err());
    assert!(matches!(
        c.client.epoch(&group),
        Err(MlsError::UnknownGroup)
    ));
    // Bob's own welcome still works afterwards.
    join(&mut b, welcome, &r, &pair);
    // And carol can still be added with a key package of her own.
    let out = add(
        &mut a,
        &group,
        &[directory(&carol, &[&c])],
        &pins(&[&carol]),
        &mut [&mut c],
    );
    apply(&mut b, &out, &trust(&[(&carol, &[&c])]));
    let all = trust(&[(&alice, &[&a]), (&bob, &[&b]), (&carol, &[&c])]);
    join(
        &mut c,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &group),
        &all,
    );
}

#[test]
fn the_same_key_package_twice_in_one_add_is_refused() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let entry = b.key_package_entry();
    let packages = Value::Array(vec![entry.clone(), entry]).to_string();
    let dirs = Value::Array(vec![directory(&bob, &[&b])]).to_string();
    assert!(
        a.client
            .add_devices(&group, &packages, &dirs, &pins(&[&bob]), NOW)
            .is_err()
    );
    assert_eq!(a.client.epoch(&group).unwrap(), 0);
}

#[test]
fn wrong_message_types_are_input_errors() {
    let mut t = three();
    let packages: Vec<String> =
        serde_json::from_str(&t.b.client.new_key_packages(1).unwrap()).unwrap();
    assert!(matches!(
        t.a.client.recv(&packages[0]),
        Err(MlsError::Input(_))
    ));
    assert!(matches!(
        t.a.client.join(
            &packages[0],
            &t.group,
            1,
            &[],
            &["10".to_owned()],
            "[]",
            "{}",
            NOW
        ),
        Err(MlsError::Input(_))
    ));
    let m = send(&mut t.a, &t.group, b"x");
    assert!(matches!(
        t.c.client
            .join(&m, &t.group, 1, &[], &["30".to_owned()], "[]", "{}", NOW),
        Err(MlsError::Input(_))
    ));
    let _ = (&t.bob, &t.carol);
}

/// Two members commit at the same epoch; the delivery service accepts the first. The loser
/// processes the winner's commit, drops its own pending commit, retries, and every member ends
/// at the same epoch with the same members.
#[test]
fn commit_race() {
    let mut t = three();
    let dave = user(4);
    let erin = user(5);
    let mut d = device(&dave, 40);
    let mut e = device(&erin, 50);
    let d_kp = Value::Array(vec![d.key_package_entry()]).to_string();
    let e_kp = Value::Array(vec![e.key_package_entry()]).to_string();
    let dirs = json!([directory(&dave, &[&d]), directory(&erin, &[&e])]).to_string();
    let pins_json = pins(&[&dave, &erin]);
    let winner: Value = serde_json::from_str(
        &t.a.client
            .add_devices(&t.group, &d_kp, &dirs, &pins_json, NOW)
            .unwrap(),
    )
    .unwrap();
    let loser: Value = serde_json::from_str(
        &t.b.client
            .add_devices(&t.group, &e_kp, &dirs, &pins_json, NOW)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(winner["epoch"], loser["epoch"]);
    // The server took the winner's commit.
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let with_dave = trust(&[(&dave, &[&d])]);
    apply(&mut t.b, &winner, &with_dave);
    t.b.client.clear_pending_commit(&t.group).unwrap();
    apply(&mut t.c, &winner, &with_dave);
    let with_d = trust(&[
        (&t.alice, &[&t.a]),
        (&t.bob, &[&t.b]),
        (&t.carol, &[&t.c]),
        (&dave, &[&d]),
    ]);
    let r = roster(&t.a, &t.group);
    join(&mut d, winner["welcome"].as_str().unwrap(), &r, &with_d);
    // The loser retries with a fresh key package of the same device.
    let e_kp = Value::Array(vec![e.key_package_entry()]).to_string();
    let retry: Value = serde_json::from_str(
        &t.b.client
            .add_devices(&t.group, &e_kp, &dirs, &pins_json, NOW)
            .unwrap(),
    )
    .unwrap();
    t.b.client.merge_pending_commit(&t.group).unwrap();
    let with_erin = trust(&[(&erin, &[&e])]);
    for member in [&mut t.a, &mut t.c, &mut d] {
        apply(member, &retry, &with_erin);
    }
    let with_e = trust(&[
        (&t.alice, &[&t.a]),
        (&t.bob, &[&t.b]),
        (&t.carol, &[&t.c]),
        (&dave, &[&d]),
        (&erin, &[&e]),
    ]);
    let r = roster(&t.a, &t.group);
    join(&mut e, retry["welcome"].as_str().unwrap(), &r, &with_e);
    let epoch = t.a.client.epoch(&t.group).unwrap();
    assert_eq!(epoch, 3);
    let roster = t.a.client.members(&t.group).unwrap();
    for member in [&t.b, &t.c, &d, &e] {
        assert_eq!(member.client.epoch(&t.group).unwrap(), epoch);
        assert_eq!(member.client.members(&t.group).unwrap(), roster);
    }
    let m = send(&mut e, &t.group, b"converged");
    for member in [&mut t.a, &mut t.b, &mut t.c, &mut d] {
        assert_eq!(receive(member, &m), b"converged");
    }
}
