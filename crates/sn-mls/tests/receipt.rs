#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! What `process` answers, so a device always knows where it stands (DESIGN 4.2.14): its own
//! messages coming back, its own eviction, and proposals.

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::MlsError;

/// Alice, Bob and Carol in one group at epoch 1, all sn-mls.
struct Three {
    alice: User,
    bob: User,
    carol: User,
    a: Device,
    b: Device,
    c: Device,
    group: String,
    welcome: String,
}

fn three() -> Three {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let mut c = device(&carol, 30);
    let group = a.client.create_group().unwrap();
    let dirs = json!([directory(&bob, &[&b]), directory(&carol, &[&c])]).to_string();
    // Carol's device joins through its last-resort key package, which stays after use, so the
    // Welcome can be replayed to it.
    let last: String =
        serde_json::from_str(&c.client.new_last_resort_key_package().unwrap()).unwrap();
    let packages = json!([
        b.key_package_entry(),
        { "user_id": "3", "device_id": "30", "key_package": last },
    ]);
    let out: Value = serde_json::from_str(
        &a.client
            .add_devices(
                &group,
                &packages.to_string(),
                &dirs,
                &pins(&[&bob, &carol]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&group).unwrap();
    let welcome = out["welcome"].as_str().unwrap().to_owned();
    let all = trust(&[(&alice, &[&a]), (&bob, &[&b]), (&carol, &[&c])]);
    let r = roster(&a, &group);
    join(&mut b, &welcome, &r, &all);
    join(&mut c, &welcome, &r, &all);
    Three {
        alice,
        bob,
        carol,
        a,
        b,
        c,
        group,
        welcome,
    }
}

fn kind(r: &Result<String, MlsError>) -> Value {
    let out: Value = serde_json::from_str(r.as_ref().unwrap()).unwrap();
    out["kind"].clone()
}

/// The delivery service sends a device its own application message and its own commit back:
/// `process` names them as its own, changes nothing, and the device goes on.
#[test]
fn own_echo_is_reported() {
    let mut t = three();
    let m = send(&mut t.a, &t.group, b"mine");
    let r = t.a.client.recv(&m);
    assert_eq!(kind(&r), "own", "{r:?}");
    let update: Value = serde_json::from_str(&t.a.client.self_update(&t.group).unwrap()).unwrap();
    let commit = update["commit"].as_str().unwrap();
    // Before the merge, and after it.
    let r = t.a.client.recv(commit);
    assert_eq!(kind(&r), "own", "{r:?}");
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let r = t.a.client.recv(commit);
    assert_eq!(kind(&r), "own", "{r:?}");
    let out: Value = serde_json::from_str(&r.unwrap()).unwrap();
    assert_eq!(out["group_id"], t.group);
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 2);
    apply(&mut t.b, &update, &Trust::none());
    let m = send(&mut t.a, &t.group, b"after the echo");
    assert_eq!(receive(&mut t.b, &m), b"after the echo");
}

/// A commit that removes this device: `process` answers `evicted`, the group is forgotten, and
/// the epoch it reached is kept, so the old Welcome cannot bring the group back.
#[test]
fn process_reports_own_eviction() {
    let mut t = three();
    let out: Value = serde_json::from_str(
        &t.a.client
            .remove_devices(&t.group, &json!([t.c.dev()]).to_string())
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let r = try_apply(&mut t.c, &out, &Trust::none());
    assert_eq!(kind(&r), "evicted", "{r:?}");
    let evicted: Value = serde_json::from_str(&r.unwrap()).unwrap();
    assert_eq!(evicted["group_id"], t.group);
    assert_eq!(evicted["epoch"], 2);
    assert!(matches!(
        t.c.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
    apply(&mut t.b, &out, &Trust::none());
    let all = trust(&[(&t.alice, &[&t.a]), (&t.bob, &[&t.b]), (&t.carol, &[&t.c])]);
    let old = Roster {
        group: t.group.clone(),
        epoch: 1,
        devices: vec!["10".into(), "20".into(), "30".into()],
        added: Vec::new(),
    };
    let r = try_join(&mut t.c, &t.welcome, &old, &all, NOW);
    assert!(matches!(r, Err(MlsError::Untrusted(_))), "{r:?}");
}

/// The delivery service may send an earlier own commit back after a later one: the last 8 own
/// commits of a group are recognised, so their echoes are `own`; an older one is not.
#[test]
fn echo_of_an_earlier_own_commit_is_own() {
    let mut t = three();
    let mut commits = Vec::new();
    for _ in 0..9 {
        let out = json_of(&t.a.client.self_update(&t.group).unwrap());
        t.a.client.merge_pending_commit(&t.group).unwrap();
        apply(&mut t.b, &out, &Trust::none());
        commits.push(out["commit"].as_str().unwrap().to_owned());
    }
    for commit in &commits[1..] {
        let r = t.a.client.recv(commit);
        assert_eq!(kind(&r), "own", "{r:?}");
    }
    let r = t.a.client.recv(&commits[0]);
    assert!(matches!(r, Err(MlsError::State(_))), "{r:?}");
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 10);
    let m = send(&mut t.a, &t.group, b"after the echoes");
    assert_eq!(receive(&mut t.b, &m), b"after the echoes");
}

/// An eviction drops the group's own commit records with its state.
#[test]
fn eviction_drops_own_commit_records() {
    let mut t = three();
    let out = json_of(&t.c.client.self_update(&t.group).unwrap());
    t.c.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.a, &out, &Trust::none());
    assert!(holds_own_commit_record(&t.c.client.save().unwrap()));
    let out: Value = serde_json::from_str(
        &t.a.client
            .remove_devices(&t.group, &json!([t.c.dev()]).to_string())
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let r = try_apply(&mut t.c, &out, &Trust::none());
    assert_eq!(kind(&r), "evicted", "{r:?}");
    assert!(!holds_own_commit_record(&t.c.client.save().unwrap()));
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The echo of an own application message reports the epoch the message was sent at, also
/// after the group moved on.
#[test]
fn own_echo_reports_the_message_epoch() {
    let mut t = three();
    let m = send(&mut t.a, &t.group, b"at epoch 1");
    let update = json_of(&t.a.client.self_update(&t.group).unwrap());
    t.a.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.b, &update, &Trust::none());
    let r = t.a.client.recv(&m);
    assert_eq!(kind(&r), "own", "{r:?}");
    assert_eq!(json_of(&r.unwrap())["epoch"], 1);
}
