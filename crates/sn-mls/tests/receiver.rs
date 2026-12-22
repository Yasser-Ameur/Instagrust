#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! What a receiving device checks before it merges another member's commit (DESIGN 4.2.14,
//! 4.10.2): every leaf the commit adds is certified, and the committer's own leaf keeps its
//! credential and signature key. One call checks and merges, or refuses and changes nothing.

mod common;

use common::raw::{Raw, out_b64, uncertified_key_package};
use common::*;
use serde_json::{Value, json};
use sn_mls::MlsError;

/// A creator `a` and a member `c` (both sn-mls), a raw member `m` that stands for a modified
/// client, and a user `bob` with one certified device `bd` that is not in the group, at epoch 1.
struct Group {
    alice: User,
    mallory: User,
    bob: User,
    a: Device,
    m: Raw,
    c: Device,
    bd: Device,
    group: String,
}

fn group() -> Group {
    let alice = user(1);
    let mallory = user(2);
    let carol = user(3);
    let bob = user(4);
    let mut a = device(&alice, 10);
    let mut c = device(&carol, 30);
    let bd = device(&bob, 40);
    let (mut m, m_dir, m_kp) = Raw::new(&mallory, 20);
    let group = a.client.create_group().unwrap();
    let mut m_directory = directory(&mallory, &[]);
    m_directory["devices"] = json!([m_dir]);
    let c_kp = c.key_package_entry();
    let out: Value = serde_json::from_str(
        &a.client
            .add_devices(
                &group,
                &json!([m_kp, c_kp]).to_string(),
                &json!([m_directory, directory(&carol, &[&c])]).to_string(),
                &pins(&[&mallory, &carol]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&group).unwrap();
    let welcome = out["welcome"].as_str().unwrap();
    m.join(welcome);
    let all = trust_of(
        &[
            directory(&alice, &[&a]),
            m_directory,
            directory(&carol, &[&c]),
        ],
        &[&alice, &mallory, &carol],
    );
    join(&mut c, welcome, &roster(&a, &group), &all);
    Group {
        alice,
        mallory,
        bob,
        a,
        m,
        c,
        bd,
        group,
    }
}

fn strings(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

fn is_untrusted<T>(r: &Result<T, MlsError>) -> bool {
    matches!(r, Err(MlsError::Untrusted(_)))
}

fn members_of(d: &Device, group: &str) -> Value {
    serde_json::from_str(&d.client.members(group).unwrap()).unwrap()
}

/// Mallory commits an add of a key package labelled as Bob's device 40 under a key of her own.
fn forged_add(t: &mut Group, identity: &str) -> String {
    let (package, _, _) = uncertified_key_package(identity);
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let group = t.m.group.as_mut().unwrap();
    let (commit, _, _) = group.add_members(provider, signer, &[package]).unwrap();
    out_b64(&commit)
}

/// Carol reads `commit` declared as adding `adds`, with Bob's directory and pin, at `now`.
fn receive_add(
    t: &mut Group,
    commit: &str,
    adds: &[&str],
    dirs: &[Value],
    now: i64,
) -> Result<String, MlsError> {
    let known = trust_of(dirs, &[&t.bob]);
    t.c.client
        .process(commit, &strings(adds), &[], &known.dirs, &known.pins, now)
}

/// A member who forges a key package labelled "Bob:D" under her own key gets no leaf of Bob
/// into a receiver: the receiver refuses the commit, and its group never holds the leaf.
#[test]
fn forged_credential_add_refused() {
    let mut t = group();
    let commit = forged_add(&mut t, "4:40");
    // The declared list matches what the commit does, so only the leaf check can refuse it.
    let dirs = [directory(&t.bob, &[&t.bd])];
    let r = receive_add(&mut t, &commit, &["40"], &dirs, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    let members = members_of(&t.c, &t.group);
    assert!(
        !members.to_string().contains("\"40\""),
        "the forged leaf is in the group: {members}"
    );
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    // The group still works for the others.
    let m = send(&mut t.a, &t.group, b"still here");
    assert_eq!(receive(&mut t.c, &m), b"still here");
}

/// A leaf the directory lists under another key, a user nobody pinned and a missing directory
/// are refused: the first as Untrusted after the commit is read, the other two as Input before.
#[test]
fn uncertified_add_refused() {
    let mut t = group();
    let commit = forged_add(&mut t, "4:40");
    let listed = [directory(&t.bob, &[&t.bd])];
    let r = receive_add(&mut t, &commit, &["40"], &listed, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    let unlisted = [directory(&t.bob, &[])];
    let r = receive_add(&mut t, &commit, &["40"], &unlisted, NOW);
    assert!(matches!(r, Err(MlsError::Input(_))), "{r:?}");
    let dirs = json!(listed).to_string();
    let r =
        t.c.client
            .process(&commit, &strings(&["40"]), &[], &dirs, "{}", NOW);
    assert!(matches!(r, Err(MlsError::Input(_))), "{r:?}");
    let r = receive_add(&mut t, &commit, &["40"], &[], NOW);
    assert!(matches!(r, Err(MlsError::Input(_))), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
}

/// A device added honestly by Alice; returns her CommitOut.
fn honest_add(t: &mut Group) -> Value {
    let dirs = [directory(&t.bob, &[&t.bd])];
    add(
        &mut t.a,
        &t.group,
        &dirs,
        &pins(&[&t.bob]),
        &mut [&mut t.bd],
    )
}

#[test]
fn honest_add_passes_and_merges() {
    let mut t = group();
    let out = honest_add(&mut t);
    let dirs = [directory(&t.bob, &[&t.bd])];
    let processed: Value = serde_json::from_str(
        &receive_add(&mut t, out["commit"].as_str().unwrap(), &["40"], &dirs, NOW).unwrap(),
    )
    .unwrap();
    assert_eq!(processed["epoch"], 2);
    assert_eq!(
        processed["added"][0]["signature_key"],
        b64(&t.bd.signature_key)
    );
    assert!(members_of(&t.c, &t.group).to_string().contains("\"40\""));
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 2);
}

#[test]
fn expired_certificate_add_refused_by_receiver() {
    let mut t = group();
    let out = honest_add(&mut t);
    let dirs = [directory(&t.bob, &[&t.bd])];
    let commit = out["commit"].as_str().unwrap();
    let r = receive_add(&mut t, commit, &["40"], &dirs, NOW + 30 * DAY);
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
}

#[test]
fn rotation_due_add_refused_by_receiver() {
    let mut t = group();
    let out = honest_add(&mut t);
    let mut due = directory(&t.bob, &[&t.bd]);
    due["rotation_due"] = json!(true);
    let r = receive_add(
        &mut t,
        out["commit"].as_str().unwrap(),
        &["40"],
        &[due],
        NOW,
    );
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
}

/// A refused commit leaves the storage byte for byte as it was, the sender ratchet included: the
/// same commit then goes through with a directory under which it passes.
#[test]
fn refused_commit_leaves_storage_unchanged() {
    let mut t = group();
    let out = honest_add(&mut t);
    let commit = out["commit"].as_str().unwrap();
    let dirs = [directory(&t.bob, &[&t.bd])];
    let before = t.c.client.save().unwrap();
    let r = receive_add(&mut t, commit, &["40"], &dirs, NOW + 30 * DAY);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(
        t.c.client.save().unwrap() == before,
        "the refusal changed the stored state"
    );
    receive_add(&mut t, commit, &["40"], &dirs, NOW).unwrap();
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 2);
}

/// A declaration that names a device no directory holds is found before the message is read, so
/// the caller fetches the directory and calls again with the same commit.
#[test]
fn input_refusal_then_retry_succeeds() {
    let mut t = group();
    let out = honest_add(&mut t);
    let commit = out["commit"].as_str().unwrap();
    let before = t.c.client.save().unwrap();
    let r = receive_add(&mut t, commit, &["40"], &[], NOW);
    assert!(matches!(r, Err(MlsError::Input(_))), "{r:?}");
    assert!(t.c.client.save().unwrap() == before);
    let dirs = [directory(&t.bob, &[&t.bd])];
    receive_add(&mut t, commit, &["40"], &dirs, NOW).unwrap();
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 2);
}

/// A member whose commit moves her leaf to another user's credential is refused as Untrusted
/// before the commit is staged, and the group stays as it was.
#[test]
fn path_leaf_credential_change_refused() {
    let mut t = group();
    let commit = t.m.path_commit(Some("3:20"), false);
    let r = t.c.client.recv(&commit);
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    assert!(members_of(&t.c, &t.group).to_string().contains("\"2\""));
}

/// The same for a new signature key in the committer's leaf.
#[test]
fn path_leaf_signature_key_change_refused() {
    let mut t = group();
    let before = members_of(&t.c, &t.group);
    let commit = t.m.path_commit(None, true);
    let r = t.c.client.recv(&commit);
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    assert_eq!(members_of(&t.c, &t.group), before);
}

/// A path that changes neither is an ordinary self update of a modified client.
#[test]
fn path_commit_without_a_change_is_accepted() {
    let mut t = group();
    let commit = t.m.path_commit(None, false);
    t.c.client.recv(&commit).unwrap();
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 2);
}

/// A self update gives the committer's leaf a fresh HPKE key, as a member sees it.
#[test]
fn self_update_changes_leaf_encryption_key() {
    let mut t = group();
    let leaf = t.m.leaf_of("1:10");
    let key = |m: &mut Raw| {
        m.group()
            .members()
            .find(|member| member.index == leaf)
            .unwrap()
            .encryption_key
    };
    let before = key(&mut t.m);
    let out: Value = serde_json::from_str(&t.a.client.self_update(&t.group).unwrap()).unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    t.m.process(out["commit"].as_str().unwrap());
    let after = key(&mut t.m);
    assert_ne!(before, after);
    let _ = (&t.alice, &t.mallory);
}

/// A commit that only adds still refreshes the committer's leaf key: the path is forced.
#[test]
fn add_commit_changes_committer_leaf_key() {
    let mut t = group();
    let leaf = t.m.leaf_of("1:10");
    let key = |m: &mut Raw| {
        m.group()
            .members()
            .find(|member| member.index == leaf)
            .unwrap()
            .encryption_key
    };
    let before = key(&mut t.m);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&t.bob, &[&t.bd])],
        &pins(&[&t.bob]),
        &mut [&mut t.bd],
    );
    t.m.process(out["commit"].as_str().unwrap());
    assert_ne!(before, key(&mut t.m));
}
