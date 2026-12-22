#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Re-adding a device, the self update, declared lists, the security code, and what
//! the client does after a revocation and an expiry (DESIGN 4.10.2, 4.10.4, 4.10.6).

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::{MlsClient, MlsError, sign_device_certificate, sign_rotation};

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

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn strings(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

fn is_untrusted<T: std::fmt::Debug>(r: Result<T, MlsError>) -> bool {
    matches!(r, Err(MlsError::Untrusted(_)))
}

/// A removed device reads nothing sent after the removal.
#[test]
fn remove_then_no_decrypt() {
    let mut t = three();
    let before = send(&mut t.a, &t.group, b"before");
    assert_eq!(receive(&mut t.c, &before), b"before");
    let out = json_of(
        &t.a.client
            .remove_devices(&t.group, &json!([t.c.dev()]).to_string())
            .unwrap(),
    );
    t.a.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.b, &out, &Trust::none());
    let _ = try_apply(&mut t.c, &out, &Trust::none());
    let after = send(&mut t.a, &t.group, b"after");
    assert_eq!(receive(&mut t.b, &after), b"after");
    assert!(t.c.client.recv(&after).is_err());
    let roster = json_of(&t.a.client.members(&t.group).unwrap());
    assert_eq!(roster.as_array().unwrap().len(), 2);
}

/// A device that lost its group state is removed and added again in one commit, joins from the
/// Welcome and reads what comes after; its old state reads nothing.
#[test]
fn readd_restores_decrypt() {
    let mut t = three();
    let stale = MlsClient::load(&t.b.client.save().unwrap()).unwrap();
    // The device loses its group state and keeps its signature key.
    t.b.client = MlsClient::create(&t.b.keypair, &t.b.user_id, &t.b.device_id).unwrap();
    let entry = t.b.key_package_entry();
    let package = entry["key_package"].as_str().unwrap();
    let dirs = json!([directory(&t.bob, &[&t.b])]).to_string();
    let out = json_of(
        &t.a.client
            .readd_device(
                &t.group,
                &t.b.dev().to_string(),
                package,
                &dirs,
                &pins(&[&t.alice, &t.bob]),
                NOW,
            )
            .unwrap(),
    );
    // One commit with the device in both lists, a welcome, the epoch before the commit.
    assert_eq!(out["epoch"], 1);
    assert_eq!(out["added"], json!([t.b.dev()]));
    assert_eq!(out["removed"], json!([t.b.dev()]));
    assert!(out["welcome"].is_string());
    assert_eq!(
        t.a.client.epoch(&t.group).unwrap(),
        1,
        "pending until merged"
    );
    t.a.client.merge_pending_commit(&t.group).unwrap();
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 2);

    // A third member reads the commit, declared with the device in both lists.
    let processed = apply(&mut t.c, &out, &trust(&[(&t.bob, &[&t.b])]));
    assert_eq!(processed["added"][0]["device_id"], "20");
    assert_eq!(processed["removed"][0]["device_id"], "20");

    let all = trust(&[(&t.alice, &[&t.a]), (&t.bob, &[&t.b]), (&t.carol, &[&t.c])]);
    let r = roster(&t.a, &t.group);
    let joined = join(&mut t.b, out["welcome"].as_str().unwrap(), &r, &all);
    assert_eq!(joined["epoch"], 2);
    assert_eq!(joined["members"].as_array().unwrap().len(), 3);
    let m = send(&mut t.a, &t.group, b"after the re-add");
    assert_eq!(receive(&mut t.b, &m), b"after the re-add");
    assert_eq!(receive(&mut t.c, &m), b"after the re-add");
    let m = send(&mut t.b, &t.group, b"from the returned device");
    assert_eq!(receive(&mut t.a, &m), b"from the returned device");

    // The state from before the re-add cannot read the new epoch.
    let mut stale = stale;
    let m = send(&mut t.a, &t.group, b"newer");
    assert!(stale.recv(&m).is_err());
}

/// The member checks apply to a re-add as to an add, and its other refusals.
#[test]
fn readd_refuses_what_add_refuses() {
    let mut t = three();
    let entry = t.b.key_package_entry();
    let package = entry["key_package"].as_str().unwrap().to_owned();
    let dirs = json!([directory(&t.bob, &[&t.b])]).to_string();
    let pins_json = pins(&[&t.alice, &t.bob]);
    let b_dev = t.b.dev();
    let group = t.group.clone();
    let mut try_readd = |dev: Value, package: &str, dirs: &str, pins_json: &str| {
        t.a.client
            .readd_device(&group, &dev.to_string(), package, dirs, pins_json, NOW)
    };
    // A ghost: a certificate that is no signature.
    let mut ghost = directory(&t.bob, &[&t.b]);
    ghost["devices"][0]["certificate"] = json!(b64(&[0u8; 64]));
    assert!(is_untrusted(try_readd(
        b_dev.clone(),
        &package,
        &json!([ghost]).to_string(),
        &pins_json
    )));
    // A key package of another device than the one named.
    let mut other = t.c.key_package_entry();
    let wrong = other["key_package"].take();
    assert!(try_readd(b_dev.clone(), wrong.as_str().unwrap(), &dirs, &pins_json).is_err());
    // A rotation due.
    let mut due = directory(&t.bob, &[&t.b]);
    due["rotation_due"] = json!(true);
    assert!(is_untrusted(try_readd(
        b_dev.clone(),
        &package,
        &json!([due]).to_string(),
        &pins_json
    )));
    // A device that is not a member, and the device doing the commit itself.
    let stranger = json!({"user_id": "2", "device_id": "99"});
    assert!(try_readd(stranger, &package, &dirs, &pins_json).is_err());
    let me = json!({"user_id": "1", "device_id": "10"});
    assert!(try_readd(me, &package, &dirs, &pins_json).is_err());
    // Nothing was staged by the refusals: the honest re-add works.
    try_readd(b_dev, &package, &dirs, &pins_json).unwrap();
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 1);
}

/// A self update is a commit with no proposals: the epoch moves, the roster does not, and the
/// other members follow.
#[test]
fn self_update_changes_epoch() {
    let mut t = three();
    let roster = t.a.client.members(&t.group).unwrap();
    let out = json_of(&t.a.client.self_update(&t.group).unwrap());
    assert_eq!(out["welcome"], Value::Null);
    assert_eq!(out["epoch"], 1);
    assert_eq!(out["added"], json!([]));
    assert_eq!(out["removed"], json!([]));
    assert_eq!(
        t.a.client.epoch(&t.group).unwrap(),
        1,
        "pending until merged"
    );
    t.a.client.merge_pending_commit(&t.group).unwrap();
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 2);
    for member in [&mut t.b, &mut t.c] {
        let processed = apply(member, &out, &Trust::none());
        assert_eq!(processed["epoch"], 2);
        assert_eq!(processed["added"], json!([]));
        assert_eq!(processed["removed"], json!([]));
        assert_eq!(member.client.epoch(&t.group).unwrap(), 2);
        assert_eq!(member.client.members(&t.group).unwrap(), roster);
    }
    let m = send(&mut t.b, &t.group, b"after the update");
    assert_eq!(receive(&mut t.a, &m), b"after the update");
    // A refused commit leaves no pending commit behind.
    let again = json_of(&t.a.client.self_update(&t.group).unwrap());
    t.a.client.clear_pending_commit(&t.group).unwrap();
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 2);
    assert_eq!(again["epoch"], 2);
    assert!(t.a.client.self_update("AAAA").is_err());
}

/// Two members update at one epoch; the delivery service takes one. The loser processes the
/// winner's commit, drops its own, tries again, and all converge.
#[test]
fn concurrent_commit_loser_clears() {
    let mut t = three();
    let winner = json_of(&t.a.client.self_update(&t.group).unwrap());
    let loser = json_of(&t.b.client.self_update(&t.group).unwrap());
    assert_eq!(winner["epoch"], loser["epoch"]);
    t.a.client.merge_pending_commit(&t.group).unwrap();
    // The loser clears first here; `loser_processes_first` takes the other path.
    t.b.client.clear_pending_commit(&t.group).unwrap();
    apply(&mut t.b, &winner, &Trust::none());
    apply(&mut t.c, &winner, &Trust::none());
    let retry = json_of(&t.b.client.self_update(&t.group).unwrap());
    assert_eq!(retry["epoch"], 2);
    t.b.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.a, &retry, &Trust::none());
    apply(&mut t.c, &retry, &Trust::none());
    let epoch = t.a.client.epoch(&t.group).unwrap();
    assert_eq!(epoch, 3);
    for member in [&t.b, &t.c] {
        assert_eq!(member.client.epoch(&t.group).unwrap(), epoch);
    }
    let m = send(&mut t.c, &t.group, b"converged");
    assert_eq!(receive(&mut t.a, &m), b"converged");
    assert_eq!(receive(&mut t.b, &m), b"converged");
}

/// The loser of a race processes the winner's commit while its own is still pending: merging
/// the received commit drops the pending one, so the loser builds its next commit at once.
#[test]
fn loser_processes_first() {
    let mut t = three();
    let winner = json_of(&t.a.client.self_update(&t.group).unwrap());
    t.b.client.self_update(&t.group).unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.b, &winner, &Trust::none());
    apply(&mut t.c, &winner, &Trust::none());
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 2);
    // No clear_pending_commit: the merge dropped the lost commit.
    let retry = json_of(&t.b.client.self_update(&t.group).unwrap());
    assert_eq!(retry["epoch"], 2);
    t.b.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.a, &retry, &Trust::none());
    apply(&mut t.c, &retry, &Trust::none());
    let m = send(&mut t.b, &t.group, b"after the race");
    assert_eq!(receive(&mut t.a, &m), b"after the race");
    assert_eq!(receive(&mut t.c, &m), b"after the race");
}

/// After the winner's commit dropped the loser's pending one, the loser's merge is `State`, so
/// the caller learns its commit lost; clearing with nothing pending stays Ok, every time.
#[test]
fn merge_after_lost_race_is_state() {
    let mut t = three();
    let winner = json_of(&t.a.client.self_update(&t.group).unwrap());
    t.b.client.self_update(&t.group).unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    apply(&mut t.b, &winner, &Trust::none());
    let r = t.b.client.merge_pending_commit(&t.group);
    assert!(matches!(r, Err(MlsError::State(_))), "{r:?}");
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 2);
    t.b.client.clear_pending_commit(&t.group).unwrap();
    t.b.client.clear_pending_commit(&t.group).unwrap();
    let r = t.c.client.merge_pending_commit(&t.group);
    assert!(matches!(r, Err(MlsError::State(_))), "{r:?}");
    let m = send(&mut t.b, &t.group, b"still in step");
    assert_eq!(receive(&mut t.a, &m), b"still in step");
}

/// A received commit that fails the checks leaves this client's own pending commit as it was.
#[test]
fn refused_commit_keeps_own_pending_commit() {
    let mut t = three();
    let winner = json_of(&t.a.client.self_update(&t.group).unwrap());
    t.a.client.merge_pending_commit(&t.group).unwrap();
    t.b.client.self_update(&t.group).unwrap();
    // The declaration names a removal the commit does not make.
    let r = t.b.client.process(
        winner["commit"].as_str().unwrap(),
        &[],
        &strings(&["30"]),
        "[]",
        "{}",
        NOW,
    );
    assert!(is_untrusted(r));
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 1);
    // Still pending: another commit is refused, and the pending one merges.
    assert!(matches!(
        t.b.client.self_update(&t.group),
        Err(MlsError::State(_))
    ));
    t.b.client.merge_pending_commit(&t.group).unwrap();
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 2);
}

/// A commit whose real changes differ from what was declared is refused, and the refusal changes
/// nothing: the same commit with the declaration it matches is then applied.
#[test]
fn declared_mismatch_warns() {
    let mut t = three();
    let dave = user(4);
    let mut d = device(&dave, 40);
    let erin = user(5);
    let mut e = device(&erin, 50);
    let dirs = [directory(&dave, &[&d]), directory(&erin, &[&e])];
    let out = add(
        &mut t.a,
        &t.group,
        &dirs,
        &pins(&[&dave, &erin]),
        &mut [&mut d, &mut e],
    );
    let commit = out["commit"].as_str().unwrap();
    let known = trust_of(&dirs, &[&dave, &erin]);
    let mut try_with = |adds: &[&str], removes: &[&str]| {
        t.b.client.process(
            commit,
            &strings(adds),
            &strings(removes),
            &known.dirs,
            &known.pins,
            NOW,
        )
    };
    // Missing, extra, duplicated and misplaced declarations.
    assert!(is_untrusted(try_with(&["40"], &[])));
    assert!(is_untrusted(try_with(&["40", "50", "50"], &[])));
    assert!(is_untrusted(try_with(&[], &["40", "50"])));
    assert!(is_untrusted(try_with(&["40", "50"], &["30"])));
    assert!(is_untrusted(try_with(&[], &[])));
    // A declared add no directory lists, and a declaration that is no id, are Input and are
    // found before the message is read.
    assert!(matches!(
        try_with(&["40", "60"], &[]),
        Err(MlsError::Input(_))
    ));
    assert!(matches!(
        try_with(&["40", "05"], &[]),
        Err(MlsError::Input(_))
    ));
    assert!(matches!(
        try_with(&["x", "50"], &[]),
        Err(MlsError::Input(_))
    ));
    // Order does not matter.
    try_with(&["50", "40"], &[]).unwrap();
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 2);

    // A removal declared as an add, and a commit that removes more than it declares.
    let gone = json_of(
        &t.a.client
            .remove_devices(&t.group, &json!([t.c.dev(), d.dev()]).to_string())
            .unwrap(),
    );
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let commit = gone["commit"].as_str().unwrap();
    let mut removed = |adds: &[&str], removes: &[&str]| {
        t.b.client
            .process(commit, &strings(adds), &strings(removes), "[]", "{}", NOW)
    };
    assert!(matches!(
        removed(&["30", "40"], &[]),
        Err(MlsError::Input(_))
    ));
    assert!(is_untrusted(removed(&[], &["30"])));
    removed(&[], &["40", "30"]).unwrap();
    assert_eq!(t.b.client.epoch(&t.group).unwrap(), 3);
}

/// Two parties compare 60 digits that come from the group's leaves and the certificates that
/// bind them to identity keys, not from what the caller lists.
#[test]
fn security_code_from_leaves() {
    let mut t = three();
    let dirs = json!([
        directory(&t.alice, &[&t.a]),
        directory(&t.bob, &[&t.b]),
        directory(&t.carol, &[&t.c])
    ])
    .to_string();
    let code =
        t.a.client
            .security_code(
                &t.group,
                "1",
                "2",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW,
            )
            .unwrap();
    // 60 digits in 12 groups of 5, the same from either side and in either order.
    let groups: Vec<&str> = code.split(' ').collect();
    assert_eq!(groups.len(), 12, "{code}");
    assert!(
        groups
            .iter()
            .all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit()))
    );
    assert_eq!(
        t.b.client
            .security_code(
                &t.group,
                "2",
                "1",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .unwrap(),
        code
    );
    assert_eq!(
        t.a.client
            .security_code(
                &t.group,
                "2",
                "1",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .unwrap(),
        code
    );
    let with_carol =
        t.a.client
            .security_code(
                &t.group,
                "1",
                "3",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW,
            )
            .unwrap();
    assert_ne!(with_carol, code);

    // The code is the SHA-256 of the labelled input, 12 groups of 5 bytes mod 100,000.
    let mut input = b"sn-code-v1".to_vec();
    input.extend_from_slice(&1i64.to_be_bytes());
    input.extend_from_slice(&t.alice.public);
    input.extend_from_slice(&2i64.to_be_bytes());
    input.extend_from_slice(&t.bob.public);
    let h = sha256(&input);
    let expected: Vec<String> = (0..12)
        .map(|i| {
            let n = h[2 * i..2 * i + 5]
                .iter()
                .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            format!("{:05}", n % 100_000)
        })
        .collect();
    assert_eq!(code, expected.join(" "));

    // A device the directory lists but the group does not hold changes nothing.
    let extra = device(&t.bob, 29);
    let dirs_extra = json!([
        directory(&t.alice, &[&t.a]),
        directory(&t.bob, &[&t.b, &extra]),
    ])
    .to_string();
    assert_eq!(
        t.a.client
            .security_code(
                &t.group,
                "1",
                "2",
                &dirs_extra,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .unwrap(),
        code
    );
    // Another certified device of Bob joining the group changes nothing either.
    let mut b2 = device(&t.bob, 22);
    let dirs_b2 = [
        directory(&t.bob, &[&t.b, &b2]),
        directory(&t.carol, &[&t.c]),
    ];
    let out = add(
        &mut t.a,
        &t.group,
        &dirs_b2,
        &pins(&[&t.bob]),
        &mut [&mut b2],
    );
    let all = trust(&[
        (&t.alice, &[&t.a]),
        (&t.bob, &[&t.b, &b2]),
        (&t.carol, &[&t.c]),
    ]);
    let r = roster(&t.a, &t.group);
    join(&mut b2, out["welcome"].as_str().unwrap(), &r, &all);
    let dirs_all = json!([
        directory(&t.alice, &[&t.a]),
        directory(&t.bob, &[&t.b, &b2]),
    ])
    .to_string();
    assert_eq!(
        t.a.client
            .security_code(
                &t.group,
                "1",
                "2",
                &dirs_all,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .unwrap(),
        code
    );

    // A leaf without a certificate the directory vouches for makes it fail: no listing of the
    // new device, a certificate that is no signature, a certificate for another key, an
    // identity key the certificate does not chain to, an expired certificate.
    let unlisted = json!([directory(&t.alice, &[&t.a]), directory(&t.bob, &[&t.b]),]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &unlisted,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    let mut ghost = directory(&t.bob, &[&t.b, &b2]);
    ghost["devices"][1]["certificate"] = json!(b64(&[7u8; 64]));
    let ghosted = json!([directory(&t.alice, &[&t.a]), ghost]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &ghosted,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    let mut swapped = directory(&t.bob, &[&t.b, &b2]);
    swapped["devices"][1]["signature_key"] = json!(b64(&t.c.signature_key));
    let swapped = json!([directory(&t.alice, &[&t.a]), swapped]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &swapped,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    let mallory = user(2);
    let mut forged = directory(&t.bob, &[&t.b, &b2]);
    forged["identity_key"] = json!(b64(&mallory.public));
    let forged = json!([directory(&t.alice, &[&t.a]), forged]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &forged,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &dirs_all,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW + 30 * DAY
    )));
    // A missing directory, a user with no leaf, two names for one user, a bad id.
    let only_alice = json!([directory(&t.alice, &[&t.a])]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "2",
        &only_alice,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    let nobody = user(9);
    let with_nobody = json!([directory(&t.alice, &[&t.a]), directory(&nobody, &[])]).to_string();
    assert!(is_untrusted(t.a.client.security_code(
        &t.group,
        "1",
        "9",
        &with_nobody,
        &pins(&[&t.alice, &t.bob, &t.carol]),
        NOW
    )));
    assert!(
        t.a.client
            .security_code(
                &t.group,
                "1",
                "1",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .is_err()
    );
    assert!(
        t.a.client
            .security_code(
                &t.group,
                "x",
                "2",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .is_err()
    );
    assert!(
        t.a.client
            .security_code(
                "AAAA",
                "1",
                "2",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW
            )
            .is_err()
    );
}

/// The code of two users who both hold the honest directories and pins is one and the same from
/// either device, in either order.
#[test]
fn security_code_matches_both_sides() {
    let t = three();
    let dirs = json!([
        directory(&t.alice, &[&t.a]),
        directory(&t.bob, &[&t.b]),
        directory(&t.carol, &[&t.c])
    ])
    .to_string();
    let a_pins = pins(&[&t.alice, &t.bob]);
    let b_pins = pins(&[&t.alice, &t.bob]);
    let from_a =
        t.a.client
            .security_code(&t.group, "1", "2", &dirs, &a_pins, NOW);
    let from_b =
        t.b.client
            .security_code(&t.group, "2", "1", &dirs, &b_pins, NOW);
    assert_eq!(from_a.unwrap(), from_b.unwrap());
}

/// The peer's identity key is its pin, never what the directory says: no pin, another pin and a
/// directory the server forged (certificates and all) are refused.
#[test]
fn security_code_needs_pin_for_peer() {
    let t = three();
    let honest = json!([directory(&t.alice, &[&t.a]), directory(&t.bob, &[&t.b])]).to_string();
    let code = |dirs: &str, pins_json: &str| {
        t.a.client
            .security_code(&t.group, "1", "2", dirs, pins_json, NOW)
    };
    code(&honest, &pins(&[&t.alice, &t.bob])).unwrap();
    // No pin for Bob, and a pin for someone else only.
    assert!(is_untrusted(code(&honest, "{}")));
    assert!(is_untrusted(code(&honest, &pins(&[&t.alice, &t.carol]))));
    // A pin that is not Bob's key, with the honest directory.
    let mallory = user(2);
    assert!(is_untrusted(code(&honest, &pins(&[&t.alice, &mallory]))));
    // The server shows Bob an identity key of its own that certifies Bob's real device key: the
    // directory is consistent, the pin is not, and no code comes out.
    let mut shown = device(&mallory, 20);
    shown.signature_key = t.b.signature_key.clone();
    shown.certificate = sign_device_certificate(
        &mallory.seed,
        "2",
        "20",
        &t.b.signature_key,
        t.b.issued_at_ms,
        t.b.expires_at_ms,
    )
    .unwrap();
    let forged = json!([directory(&t.alice, &[&t.a]), directory(&mallory, &[&shown])]).to_string();
    assert!(is_untrusted(code(&forged, &pins(&[&t.alice, &t.bob]))));
    // A pin outside the Pins shape is no pin.
    assert!(code(&honest, r#"{"2":{"identity_key":"AA==","seq":1}}"#).is_err());
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// A changed identity key blocks the add, is reported, and changes the security code once the
/// user confirmed it.
#[test]
fn identity_change_warns() {
    let mut t = three();
    let pins_json = pins(&[&t.alice, &t.bob, &t.carol]);
    let dirs = json!([directory(&t.alice, &[&t.a]), directory(&t.bob, &[&t.b])]).to_string();
    let before =
        t.a.client
            .security_code(
                &t.group,
                "1",
                "2",
                &dirs,
                &pins(&[&t.alice, &t.bob, &t.carol]),
                NOW,
            )
            .unwrap();

    // The server shows another key for Bob that certifies the same device key, once labelled a
    // reset and once not.
    let intruder = user(2);
    let mut shown_device = device(&intruder, 20);
    shown_device.signature_key = t.b.signature_key.clone();
    shown_device.certificate = sign_device_certificate(
        &intruder.seed,
        "2",
        "20",
        &t.b.signature_key,
        t.b.issued_at_ms,
        t.b.expires_at_ms,
    )
    .unwrap();
    let mut fresh = device(&t.bob, 21);
    let packages = json!([fresh.key_package_entry()]).to_string();
    for reset in [true, false] {
        let mut shown = directory(&intruder, &[&shown_device]);
        if reset {
            shown["identity_reset_at"] = json!("2026-12-01T00:00:00Z");
        }
        let updated =
            json_of(&sn_mls::update_pins(&json!([shown]).to_string(), &pins_json).unwrap());
        assert_eq!(
            updated["changed"][0]["kind"],
            if reset { "reset" } else { "unexplained" }
        );
        // The pin stays, so an add of Bob's device is refused.
        assert_eq!(updated["pins"], json_of(&pins_json));
        let r = t.a.client.add_devices(
            &t.group,
            &packages,
            &json!([shown]).to_string(),
            &updated["pins"].to_string(),
            NOW,
        );
        assert!(is_untrusted(r));
        // Until the user confirms the new key, the pin stays and the code is refused; once the
        // user confirmed it (the pin moves), the code over the substituted key is another code.
        let shown_dirs = json!([directory(&t.alice, &[&t.a]), shown]).to_string();
        let kept = pins(&[&t.alice, &t.bob, &t.carol]);
        let r =
            t.a.client
                .security_code(&t.group, "1", "2", &shown_dirs, &kept, NOW);
        assert!(is_untrusted(r));
        let mut confirmed = json_of(&kept);
        confirmed["2"]["identity_key"] = json!(b64(&intruder.public));
        let after =
            t.a.client
                .security_code(&t.group, "1", "2", &shown_dirs, &confirmed.to_string(), NOW)
                .unwrap();
        assert_ne!(after, before);
    }
}

/// A device inserted by the server (no certificate) or certified by another identity key is
/// refused by add_devices.
#[test]
fn ghost_device_refused() {
    let alice = user(1);
    let bob = user(2);
    let mallory = user(3);
    let mut a = device(&alice, 10);
    let mut ghost = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let pins_json = pins(&[&alice, &bob]);
    let packages = json!([ghost.key_package_entry()]).to_string();
    let attempt = |a: &mut Device, dir: Value| {
        a.client.add_devices(
            &group,
            &packages,
            &json!([dir]).to_string(),
            &pins_json,
            NOW,
        )
    };
    for cert in [vec![], vec![0u8; 64], vec![0u8; 63]] {
        let mut dir = directory(&bob, &[&ghost]);
        dir["devices"][0]["certificate"] = json!(b64(&cert));
        assert!(is_untrusted(attempt(&mut a, dir)));
    }
    let foreign = sign_device_certificate(
        &mallory.seed,
        "2",
        "20",
        &ghost.signature_key,
        ghost.issued_at_ms,
        ghost.expires_at_ms,
    )
    .unwrap();
    let mut dir = directory(&bob, &[&ghost]);
    dir["devices"][0]["certificate"] = json!(b64(&foreign));
    assert!(is_untrusted(attempt(&mut a, dir)));
    assert_eq!(a.client.epoch(&group).unwrap(), 0);
}

/// After a rotation, certificates under the old key are refused by add_devices, and the
/// recertified device is accepted once the pin has moved with the signed rotation.
#[test]
fn revocation_rotates_identity() {
    let alice = user(1);
    let mut bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let old_dir = directory(&bob, &[&b]);
    let pins_old = pins(&[&alice, &bob]);

    // Revocation sets rotation_due, and an add is refused while it is.
    let mut due = old_dir.clone();
    due["rotation_due"] = json!(true);
    let packages = json!([b.key_package_entry()]).to_string();
    assert!(is_untrusted(a.client.add_devices(
        &group,
        &packages,
        &json!([due]).to_string(),
        &pins_old,
        NOW
    )));

    // Bob's remaining device rotates: a new identity, the old key's signature over the
    // hand-over, and a fresh certificate for the device.
    let new = user(2);
    let signature = sign_rotation(&bob.seed, "2", 2, &new.public).unwrap();
    bob = User { seq: 2, ..new };
    b.certificate = sign_device_certificate(
        &bob.seed,
        "2",
        "20",
        &b.signature_key,
        b.issued_at_ms,
        b.expires_at_ms,
    )
    .unwrap();
    let mut new_dir = directory(&bob, &[&b]);
    new_dir["prev_identity_key"] = json!(b64(&unb64(old_dir["identity_key"].as_str().unwrap())));
    new_dir["rotation_signature"] = json!(b64(&signature));

    // The signed rotation moves the pin and is listed as rotated.
    let updated = json_of(&sn_mls::update_pins(&json!([new_dir]).to_string(), &pins_old).unwrap());
    assert_eq!(updated["changed"][0]["kind"], "rotated");
    let pins_new = updated["pins"].to_string();

    // The old certificate under the new key, and the new key under the old pin, are refused.
    let mut stale = new_dir.clone();
    stale["devices"][0]["certificate"] = old_dir["devices"][0]["certificate"].clone();
    assert!(is_untrusted(a.client.add_devices(
        &group,
        &packages,
        &json!([stale]).to_string(),
        &pins_new,
        NOW
    )));
    assert!(is_untrusted(a.client.add_devices(
        &group,
        &packages,
        &json!([new_dir]).to_string(),
        &pins_old,
        NOW
    )));
    // The old key presented against the new pin is refused too.
    assert!(is_untrusted(a.client.add_devices(
        &group,
        &packages,
        &json!([old_dir]).to_string(),
        &pins_new,
        NOW
    )));
    // The recertified device under the moved pin is accepted.
    let out = a
        .client
        .add_devices(
            &group,
            &packages,
            &json!([new_dir]).to_string(),
            &pins_new,
            NOW,
        )
        .unwrap();
    assert!(json_of(&out)["welcome"].is_string());
}

/// An expired certificate is refused by add_devices and readd_device; one not yet valid is too;
/// a certificate at the edges of its window is accepted.
#[test]
fn certificate_expiry_enforced() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let pins_json = pins(&[&alice, &bob]);
    let dirs = json!([directory(&bob, &[&b])]).to_string();
    let packages = json!([b.key_package_entry()]).to_string();
    let at = |a: &mut Device, now: i64| {
        let r = a
            .client
            .add_devices(&group, &packages, &dirs, &pins_json, now);
        if r.is_ok() {
            a.client.clear_pending_commit(&group).unwrap();
        }
        r
    };
    assert!(is_untrusted(at(&mut a, b.expires_at_ms + 1)));
    assert!(is_untrusted(at(&mut a, b.issued_at_ms - 1)));
    at(&mut a, b.expires_at_ms).unwrap();
    at(&mut a, b.issued_at_ms).unwrap();
    // A window over 14 days is never signed, and a certificate claiming one does not verify.
    assert!(
        sign_device_certificate(&bob.seed, "2", "20", &b.signature_key, 0, 14 * DAY + 1).is_err()
    );
    let mut long = directory(&bob, &[&b]);
    long["devices"][0]["expires_at_ms"] = json!(b.issued_at_ms + 15 * DAY);
    assert!(is_untrusted(a.client.add_devices(
        &group,
        &packages,
        &json!([long]).to_string(),
        &pins_json,
        NOW
    )));
}

/// A device cannot re-add itself, and the refusal leaves nothing pending.
#[test]
fn readd_refuses_the_committer_itself() {
    let mut t = three();
    let package = t.a.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let dirs = json!([directory(&t.alice, &[&t.a])]).to_string();
    let r = t.a.client.readd_device(
        &t.group,
        &t.a.dev().to_string(),
        &package,
        &dirs,
        &pins(&[&t.alice]),
        NOW,
    );
    assert!(matches!(r, Err(MlsError::Input(_))), "{r:?}");
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 1);
}

/// The re-add checks the certificate at the caller's clock.
#[test]
fn readd_checks_the_certificate_time() {
    let mut t = three();
    let package = t.b.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let dirs = json!([directory(&t.bob, &[&t.b])]).to_string();
    let mut readd = |now: i64| {
        t.a.client.readd_device(
            &t.group,
            &t.b.dev().to_string(),
            &package,
            &dirs,
            &pins(&[&t.alice, &t.bob]),
            now,
        )
    };
    assert!(is_untrusted(readd(NOW + 30 * DAY)));
    assert!(is_untrusted(readd(NOW - 2 * DAY)));
    readd(NOW).unwrap();
}

/// The code needs the leaf's key to be the key the directory lists, even when the listed key
/// has a valid certificate; and one user shown with two identity keys is refused.
#[test]
fn security_code_checks_leaf_key_and_one_identity() {
    let t = three();
    let pinned = pins(&[&t.alice, &t.bob]);
    let code = |dirs: &Value| {
        t.a.client
            .security_code(&t.group, "1", "2", &dirs.to_string(), &pinned, NOW)
    };
    let honest = json!([directory(&t.alice, &[&t.a]), directory(&t.bob, &[&t.b])]);
    code(&honest).unwrap();
    // Bob's device listed under another key, which Bob's identity did certify.
    let other = device(&t.bob, 20);
    let mut listed = directory(&t.bob, &[&t.b]);
    listed["devices"] = json!([other.directory_entry()]);
    assert!(is_untrusted(code(&json!([
        directory(&t.alice, &[&t.a]),
        listed
    ]))));
    // Two directories for Bob with two identity keys, the honest one first.
    let mallory = user(2);
    let two = json!([
        directory(&t.alice, &[&t.a]),
        directory(&t.bob, &[&t.b]),
        directory(&mallory, &[])
    ]);
    assert!(is_untrusted(code(&two)));
    // The same for the client's own user.
    let two_own = json!([
        directory(&t.alice, &[&t.a]),
        directory(&user(1), &[]),
        directory(&t.bob, &[&t.b])
    ]);
    assert!(is_untrusted(code(&two_own)));
}

/// A commit built while another is pending would replace it: all four calls say State until
/// the first is merged or cleared.
#[test]
fn second_commit_while_pending_refused() {
    let mut t = three();
    let dave = user(4);
    let mut d = device(&dave, 40);
    let add_entry = json!([d.key_package_entry()]).to_string();
    let dirs = json!([directory(&dave, &[&d]), directory(&t.bob, &[&t.b])]).to_string();
    let all_pins = pins(&[&t.alice, &t.bob, &dave]);
    let readd_package = t.b.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    t.a.client.self_update(&t.group).unwrap();
    let state = |r: Result<String, MlsError>| matches!(r, Err(MlsError::State(_)));
    assert!(state(t.a.client.self_update(&t.group)));
    assert!(state(
        t.a.client
            .remove_devices(&t.group, &json!([t.c.dev()]).to_string())
    ));
    assert!(state(
        t.a.client
            .add_devices(&t.group, &add_entry, &dirs, &all_pins, NOW)
    ));
    assert!(state(t.a.client.readd_device(
        &t.group,
        &t.b.dev().to_string(),
        &readd_package,
        &dirs,
        &all_pins,
        NOW
    )));
    t.a.client.clear_pending_commit(&t.group).unwrap();
    t.a.client.self_update(&t.group).unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    t.a.client.self_update(&t.group).unwrap();
}

/// The calling client's own user needs a pin like any other.
#[test]
fn security_code_needs_pin_for_self() {
    let t = three();
    let dirs = json!([directory(&t.alice, &[&t.a]), directory(&t.bob, &[&t.b])]).to_string();
    let code = |pins_json: &str| {
        t.a.client
            .security_code(&t.group, "1", "2", &dirs, pins_json, NOW)
    };
    code(&pins(&[&t.alice, &t.bob])).unwrap();
    assert!(is_untrusted(code(&pins(&[&t.bob]))));
    assert!(is_untrusted(code("{}")));
    assert!(is_untrusted(code(&pins(&[&user(1), &t.bob]))));
}

/// Directories forged for the own user, or for both, under another identity key with
/// certificates that verify under it, give no code while the pins hold the real keys.
#[test]
fn security_code_ignores_forged_directory_for_self() {
    let t = three();
    let real = pins(&[&t.alice, &t.bob]);
    let forged_for = |user_id: &str, who: &Device| {
        let forger = user(user_id.parse().unwrap());
        let mut shown = device(&forger, who.device_id.parse().unwrap());
        shown.signature_key = who.signature_key.clone();
        shown.certificate = sign_device_certificate(
            &forger.seed,
            user_id,
            &who.device_id,
            &who.signature_key,
            who.issued_at_ms,
            who.expires_at_ms,
        )
        .unwrap();
        directory(&forger, &[&shown])
    };
    let code = |dirs: Value| {
        t.a.client
            .security_code(&t.group, "1", "2", &dirs.to_string(), &real, NOW)
    };
    let alice_forged = forged_for("1", &t.a);
    let bob_forged = forged_for("2", &t.b);
    assert!(is_untrusted(code(json!([
        alice_forged,
        directory(&t.bob, &[&t.b])
    ]))));
    assert!(is_untrusted(code(json!([alice_forged, bob_forged]))));
}
