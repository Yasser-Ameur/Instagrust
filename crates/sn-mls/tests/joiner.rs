#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! What a joining device checks before it keeps a group (DESIGN 4.2.14, 4.10.2, 4.10.6): every
//! member leaf of the Welcome's tree, its own included, is certified under its user's pinned
//! identity key; a refused Welcome keeps nothing.

mod common;

use common::raw::{Raw, key_package, uncertified_key_package};
use common::*;
use serde_json::{Value, json};
use sn_mls::{MlsError, sign_device_certificate};

/// Alice's device `a` (sn-mls), Mallory's raw device `m` and Carol's device `c` in a group at
/// epoch 1; Carol has a second certified device `c2` outside it, and Bob a new device `bd` that
/// is about to be added.
struct Group {
    alice: User,
    mallory: User,
    carol: User,
    bob: User,
    a: Device,
    m: Raw,
    m_directory: Value,
    c: Device,
    c2: Device,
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
    let c2 = device(&carol, 31);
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
    let mut t = Group {
        alice,
        mallory,
        carol,
        bob,
        a,
        m,
        m_directory,
        c,
        c2,
        bd,
        group,
    };
    let all = everyone(&t);
    let r = roster(&t.a, &t.group);
    join(&mut t.c, welcome, &r, &all);
    t
}

/// Every user's directory with every device of it, and a pin for each user.
fn everyone(t: &Group) -> Trust {
    trust_of(
        &[
            directory(&t.alice, &[&t.a]),
            t.m_directory.clone(),
            directory(&t.carol, &[&t.c, &t.c2]),
            directory(&t.bob, &[&t.bd]),
        ],
        &[&t.alice, &t.mallory, &t.carol, &t.bob],
    )
}

/// A roster as the caller names it.
fn expect(group: &str, epoch: u64, ids: &[&str]) -> Roster {
    Roster {
        group: group.to_owned(),
        epoch,
        devices: ids.iter().map(|id| (*id).to_owned()).collect(),
        added: Vec::new(),
    }
}

/// The roster of Mallory's forged Welcome, as a server that lists what she declared shows it.
fn forged_roster(t: &Group) -> Roster {
    expect(&t.group, 2, &["10", "20", "30", "40", "31"])
}

fn is_untrusted(r: &Result<String, MlsError>) -> bool {
    matches!(r, Err(MlsError::Untrusted(_)))
}

/// Mallory commits Bob's real new device together with a key package labelled as Carol's second
/// device under a key of her own; returns the commit and the Welcome, her commit left pending.
fn forged_welcome(t: &mut Group) -> (String, String) {
    let real = key_package(t.bd.key_package_entry()["key_package"].as_str().unwrap());
    let (forged, _, _) = uncertified_key_package("3:31");
    t.m.commit_with(vec![real, forged], vec![])
}

/// Alice adds Bob's new device honestly; returns her CommitOut.
fn honest_add(t: &mut Group) -> Value {
    add(
        &mut t.a,
        &t.group,
        &[directory(&t.bob, &[&t.bd])],
        &pins(&[&t.bob]),
        &mut [&mut t.bd],
    )
}

/// The reported attack: the joining device is handed a tree holding a forged leaf next to its
/// own, and refuses the Welcome.
#[test]
fn join_refuses_forged_leaf() {
    let mut t = group();
    let (_, welcome) = forged_welcome(&mut t);
    let all = everyone(&t);
    let forged = forged_roster(&t);
    let r = try_join(&mut t.bd, &welcome, &forged, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(matches!(
        t.bd.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
}

#[test]
fn join_refuses_expired_certificate() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let ro = roster(&t.a, &t.group);
    let r = try_join(&mut t.bd, welcome, &ro, &all, NOW + 30 * DAY);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(matches!(
        t.bd.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
    // The refusal kept the key package: the same Welcome joins at the right time.
    try_join(&mut t.bd, welcome, &ro, &all, NOW).unwrap();
}

/// A member whose user is not pinned, a member with no directory, and the joiner's own user
/// unpinned are each refused.
#[test]
fn join_refuses_unpinned_member() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let ro = roster(&t.a, &t.group);
    let dirs: Vec<Value> = serde_json::from_str(&all.dirs).unwrap();
    for (dirs, users) in [
        (dirs.clone(), vec![&t.alice, &t.carol, &t.bob]),
        (dirs.clone(), vec![&t.alice, &t.mallory, &t.carol]),
        (
            vec![dirs[0].clone(), dirs[2].clone(), dirs[3].clone()],
            vec![&t.alice, &t.mallory, &t.carol, &t.bob],
        ),
    ] {
        let partial = trust_of(&dirs, &users);
        let r = try_join(&mut t.bd, welcome, &ro, &partial, NOW);
        assert!(is_untrusted(&r), "{r:?}");
    }
    try_join(&mut t.bd, welcome, &ro, &all, NOW).unwrap();
}

/// An honest roster passes, and Joined names every member with its signature key.
#[test]
fn join_honest_roster_passes() {
    let mut t = group();
    let out = honest_add(&mut t);
    let all = everyone(&t);
    let joined = join(
        &mut t.bd,
        out["welcome"].as_str().unwrap(),
        &roster(&t.a, &t.group),
        &all,
    );
    assert_eq!(joined["epoch"], 2);
    let roster: Value = serde_json::from_str(&t.a.client.members(&t.group).unwrap()).unwrap();
    assert_eq!(joined["members"], roster);
    assert_eq!(roster.as_array().unwrap().len(), 4);
    let m = send(&mut t.a, &t.group, b"welcome bob");
    assert_eq!(receive(&mut t.bd, &m), b"welcome bob");
}

/// A refused Welcome keeps nothing: no group, the key package unspent, and a later honest
/// Welcome for the same group id joins.
#[test]
fn refused_join_keeps_nothing() {
    let mut t = group();
    let (_, welcome) = forged_welcome(&mut t);
    let before = t.bd.client.save().unwrap();
    let all = everyone(&t);
    let forged = forged_roster(&t);
    assert!(is_untrusted(&try_join(
        &mut t.bd, &welcome, &forged, &all, NOW
    )));
    assert!(matches!(
        t.bd.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
    assert!(
        t.bd.client.save().unwrap() == before,
        "the refused join changed the stored state"
    );
    // Mallory drops the forged commit and adds Bob's device alone, from a fresh key package.
    t.m.clear();
    let entry = t.bd.key_package_entry();
    let real = key_package(entry["key_package"].as_str().unwrap());
    let (commit, welcome) = t.m.commit_with(vec![real], vec![]);
    t.m.merge();
    let honest = expect(&t.group, 2, &["10", "20", "30", "40"]);
    let joined = join(&mut t.bd, &welcome, &honest, &all);
    assert_eq!(joined["group_id"], t.group);
    assert_eq!(joined["epoch"], 2);
    let bob = trust(&[(&t.bob, &[&t.bd])]);
    let processed =
        t.a.client
            .process(&commit, &["40".to_owned()], &[], &bob.dirs, &bob.pins, NOW)
            .unwrap();
    assert!(processed.contains("\"epoch\":2"), "{processed}");
    let m = send(&mut t.a, &t.group, b"after the honest welcome");
    assert_eq!(receive(&mut t.bd, &m), b"after the honest welcome");
}

/// Alice, Bob and Carol in group `g`, and Alice and Carol alone in group `g2`.
struct Two {
    alice: User,
    bob: User,
    carol: User,
    a: Device,
    b: Device,
    c: Device,
    g: String,
    g2: String,
}

fn two_groups() -> Two {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let mut c = device(&carol, 30);
    let g = a.client.create_group().unwrap();
    let dirs = [directory(&bob, &[&b]), directory(&carol, &[&c])];
    let out = add(
        &mut a,
        &g,
        &dirs,
        &pins(&[&bob, &carol]),
        &mut [&mut b, &mut c],
    );
    let all = trust(&[(&alice, &[&a]), (&bob, &[&b]), (&carol, &[&c])]);
    let r = roster(&a, &g);
    join(&mut b, out["welcome"].as_str().unwrap(), &r, &all);
    join(&mut c, out["welcome"].as_str().unwrap(), &r, &all);
    let g2 = a.client.create_group().unwrap();
    let out = add(
        &mut a,
        &g2,
        &[directory(&carol, &[&c])],
        &pins(&[&carol]),
        &mut [&mut c],
    );
    join(
        &mut c,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &g2),
        &all,
    );
    Two {
        alice,
        bob,
        carol,
        a,
        b,
        c,
        g,
        g2,
    }
}

/// Carol and Alice still talk in the other group.
fn other_group_works(t: &mut Two) {
    let m = send(&mut t.a, &t.g2, b"in the other group");
    assert_eq!(receive(&mut t.c, &m), b"in the other group");
    let m = send(&mut t.c, &t.g2, b"carol in the other group");
    assert_eq!(receive(&mut t.a, &m), b"carol in the other group");
}

/// Carol refuses a commit, so her copy of `g` stalls an epoch behind; Alice re-adds her device
/// with a key package from the same client, and the Welcome replaces the stale copy.
#[test]
fn rejoin_after_refused_commit_same_client() {
    let mut t = two_groups();
    let dave = user(4);
    let mut d = device(&dave, 40);
    let out = add(
        &mut t.a,
        &t.g,
        &[directory(&dave, &[&d])],
        &pins(&[&dave]),
        &mut [&mut d],
    );
    let with_dave = trust(&[(&dave, &[&d])]);
    apply(&mut t.b, &out, &with_dave);
    // Carol's clock says Dave's certificate expired: she refuses and stays at epoch 1.
    let (adds, removes) = declared(&out);
    let commit = out["commit"].as_str().unwrap();
    let r = t.c.client.process(
        commit,
        &adds,
        &removes,
        &with_dave.dirs,
        &with_dave.pins,
        NOW + 30 * DAY,
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.g).unwrap(), 1);

    let package = t.c.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let readd: Value = serde_json::from_str(
        &t.a.client
            .readd_device(
                &t.g,
                &t.c.dev().to_string(),
                &package,
                &json!([directory(&t.carol, &[&t.c])]).to_string(),
                &pins(&[&t.carol]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.g).unwrap();
    apply(&mut t.b, &readd, &trust(&[(&t.carol, &[&t.c])]));
    // Carol joins at the clock that refused the commit. Every other member's certificate has
    // expired by then; they are members already, so that is tolerated. Her own leaf is checked
    // strictly, against the renewed certificate her directory shows.
    recertify(&t.carol, &mut t.c, NOW + 20 * DAY, NOW + 33 * DAY);
    let all = trust(&[
        (&t.alice, &[&t.a]),
        (&t.bob, &[&t.b]),
        (&t.carol, &[&t.c]),
        (&dave, &[&d]),
    ]);
    let r = roster(&t.a, &t.g);
    let joined: Value = serde_json::from_str(
        &try_join(
            &mut t.c,
            readd["welcome"].as_str().unwrap(),
            &r,
            &all,
            NOW + 30 * DAY,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(joined["epoch"], 3);
    assert_eq!(t.c.client.epoch(&t.g).unwrap(), 3);
    let m = send(&mut t.a, &t.g, b"after the rejoin");
    assert_eq!(receive(&mut t.c, &m), b"after the rejoin");
    let m = send(&mut t.c, &t.g, b"carol is back");
    assert_eq!(receive(&mut t.b, &m), b"carol is back");
    other_group_works(&mut t);
    // The replaced group survives a save and a load.
    let mut reloaded = sn_mls::MlsClient::load(&t.c.client.save().unwrap()).unwrap();
    assert_eq!(reloaded.epoch(&t.g).unwrap(), 3);
    let m = send(&mut t.a, &t.g, b"after the reload");
    let out: Value = serde_json::from_str(&reloaded.recv(&m).unwrap()).unwrap();
    assert_eq!(
        unb64(out["plaintext"].as_str().unwrap()),
        b"after the reload"
    );
}

/// A hostile Welcome for a group the device holds is refused and leaves that group untouched.
#[test]
fn hostile_welcome_does_not_replace_group() {
    let mut t = group();
    let before = t.c.client.save().unwrap();
    // Mallory re-adds Carol's device and slips in a forged leaf for Carol's second device.
    let entry = t.c.key_package_entry();
    let fresh = key_package(entry["key_package"].as_str().unwrap());
    let (forged, _, _) = uncertified_key_package("3:31");
    let carol_leaf = t.m.leaf_of("3:30");
    let (_, welcome) = t.m.commit_with(vec![fresh, forged], vec![carol_leaf]);
    let all = everyone(&t);
    let after_draw = t.c.client.save().unwrap();
    let hostile = expect(&t.group, 2, &["10", "20", "30", "31"]);
    let r = try_join(&mut t.c, &welcome, &hostile, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(t.c.client.save().unwrap() == after_draw);
    assert!(
        before != after_draw,
        "drawing the key package changed the state"
    );
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    let m = send(&mut t.a, &t.group, b"still the old group");
    assert_eq!(receive(&mut t.c, &m), b"still the old group");
}

/// forget_group removes one group's state and nothing else.
#[test]
fn forget_group_keeps_other_groups() {
    let mut t = two_groups();
    t.c.client.forget_group(&t.g).unwrap();
    assert!(matches!(
        t.c.client.epoch(&t.g),
        Err(MlsError::UnknownGroup)
    ));
    let m = send(&mut t.a, &t.g, b"gone");
    assert!(matches!(t.c.client.recv(&m), Err(MlsError::UnknownGroup)));
    other_group_works(&mut t);
    let reloaded = sn_mls::MlsClient::load(&t.c.client.save().unwrap()).unwrap();
    assert!(matches!(reloaded.epoch(&t.g), Err(MlsError::UnknownGroup)));
    assert_eq!(reloaded.epoch(&t.g2).unwrap(), 1);
    assert!(matches!(
        t.c.client.forget_group(&t.g),
        Err(MlsError::UnknownGroup)
    ));
    // Bob's copy of the same group is his own and is untouched.
    let m = send(&mut t.a, &t.g, b"bob still reads");
    assert_eq!(receive(&mut t.b, &m), b"bob still reads");
}

/// Bob's device `v` joined Alice's group `g` with Carol's device `x` through its last-resort key
/// package, which stays after use, so the Welcome `w1` (epoch 1) can be replayed to it.
struct Replay {
    bob: User,
    a: Device,
    v: Device,
    x: Device,
    g: String,
    w1: String,
    r1: Roster,
    all: Trust,
}

fn last_resort_join() -> Replay {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut v = device(&bob, 20);
    let mut x = device(&carol, 30);
    let last: String =
        serde_json::from_str(&v.client.new_last_resort_key_package().unwrap()).unwrap();
    let packages = json!([
        { "user_id": "2", "device_id": "20", "key_package": last },
        x.key_package_entry(),
    ]);
    let g = a.client.create_group().unwrap();
    let out: Value = serde_json::from_str(
        &a.client
            .add_devices(
                &g,
                &packages.to_string(),
                &json!([directory(&bob, &[&v]), directory(&carol, &[&x])]).to_string(),
                &pins(&[&bob, &carol]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&g).unwrap();
    let w1 = out["welcome"].as_str().unwrap().to_owned();
    let r1 = roster(&a, &g);
    let all = trust(&[(&alice, &[&a]), (&bob, &[&v]), (&carol, &[&x])]);
    join(&mut v, &w1, &r1, &all);
    join(&mut x, &w1, &r1, &all);
    Replay {
        bob,
        a,
        v,
        x,
        g,
        w1,
        r1,
        all,
    }
}

/// Alice and `v` still talk in `g` at the epoch `v` holds.
fn still_talks(t: &mut Replay, epoch: u64) {
    assert_eq!(t.v.client.epoch(&t.g).unwrap(), epoch);
    let m = send(&mut t.a, &t.g, b"still the current group");
    assert_eq!(receive(&mut t.v, &m), b"still the current group");
}

/// The reported sequence: Carol's device is removed (her user stays certified), then the server
/// replays the epoch 1 Welcome with its old roster. The device keeps its epoch 2 group.
#[test]
fn replayed_old_welcome_does_not_replace_group() {
    let mut t = last_resort_join();
    let x = t.x.dev();
    let out: Value = serde_json::from_str(
        &t.a.client
            .remove_devices(&t.g, &json!([x]).to_string())
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.g).unwrap();
    apply(&mut t.v, &out, &Trust::none());
    assert_eq!(t.v.client.epoch(&t.g).unwrap(), 2);
    let r = try_join(&mut t.v, &t.w1, &t.r1, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    still_talks(&mut t, 2);
}

/// A Welcome at the epoch the device holds is no newer, and is refused.
#[test]
fn welcome_at_equal_epoch_refused() {
    let mut t = last_resort_join();
    let r = try_join(&mut t.v, &t.w1, &t.r1, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    still_talks(&mut t, 1);
}

/// Mallory builds a group of her own under the real group's id, holding only her device and
/// Carol's, at a later epoch. The server names the real roster, so the Welcome is refused.
#[test]
fn welcome_for_fake_group_same_id_refused() {
    let mut t = group();
    let mut fake = t.m.fake_group(&t.group);
    for _ in 0..3 {
        fake.commit_with(vec![], vec![]);
        fake.merge();
    }
    let entry = t.c.key_package_entry();
    let package = key_package(entry["key_package"].as_str().unwrap());
    let (_, welcome) = fake.commit_with(vec![package], vec![]);
    let all = everyone(&t);
    let honest = roster(&t.a, &t.group);
    let r = try_join(&mut t.c, &welcome, &honest, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    let m = send(&mut t.a, &t.group, b"the real group");
    assert_eq!(receive(&mut t.c, &m), b"the real group");
}

/// A Welcome for another group than the one the caller expects is refused, held or not.
#[test]
fn welcome_with_wrong_group_id_refused() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let real = roster(&t.a, &t.group);
    let other = t.a.client.create_group().unwrap();
    let wrong = Roster {
        group: other,
        epoch: real.epoch,
        devices: real.devices.clone(),
        added: Vec::new(),
    };
    let r = try_join(&mut t.bd, welcome, &wrong, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(matches!(
        t.bd.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
    try_join(&mut t.bd, welcome, &real, &all, NOW).unwrap();
}

/// The highest epoch held outlives forget_group, and a save and load: the old Welcome stays
/// refused, and a newer one joins.
#[test]
fn forget_then_old_welcome_refused() {
    let mut t = last_resort_join();
    t.v.client.forget_group(&t.g).unwrap();
    t.v.client = sn_mls::MlsClient::load(&t.v.client.save().unwrap()).unwrap();
    let r = try_join(&mut t.v, &t.w1, &t.r1, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    assert!(matches!(
        t.v.client.epoch(&t.g),
        Err(MlsError::UnknownGroup)
    ));
    let readd = readd(&mut t);
    join(&mut t.v, &readd, &roster(&t.a, &t.g), &t.all);
    still_talks(&mut t, 2);
}

/// Alice re-adds `v` with a fresh key package of the same client; returns the Welcome.
fn readd(t: &mut Replay) -> String {
    let package = t.v.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let out: Value = serde_json::from_str(
        &t.a.client
            .readd_device(
                &t.g,
                &t.v.dev().to_string(),
                &package,
                &json!([directory(&t.bob, &[&t.v])]).to_string(),
                &pins(&[&t.bob]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.g).unwrap();
    apply(&mut t.x, &out, &trust(&[(&t.bob, &[&t.v])]));
    out["welcome"].as_str().unwrap().to_owned()
}

/// A Welcome at a newer epoch replaces the held copy, and the device reads and sends there.
#[test]
fn rejoin_at_newer_epoch_replaces() {
    let mut t = last_resort_join();
    let welcome = readd(&mut t);
    let joined = join(&mut t.v, &welcome, &roster(&t.a, &t.g), &t.all);
    assert_eq!(joined["epoch"], 2);
    still_talks(&mut t, 2);
    let m = send(&mut t.v, &t.g, b"v is back");
    assert_eq!(receive(&mut t.x, &m), b"v is back");
}

/// Bob's device `late`, added by Alice at NOW; returns the Welcome and the roster Alice sees.
fn late_add(t: &mut Group) -> (Device, String, Roster) {
    let mut late = device(&t.bob, 41);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&t.bob, &[&late])],
        &pins(&[&t.bob]),
        &mut [&mut late],
    );
    let r = roster(&t.a, &t.group);
    (late, out["welcome"].as_str().unwrap().to_owned(), r)
}

/// Every user's directory, Bob's listing `late`.
fn with_late(t: &Group, late: &Device) -> Vec<Value> {
    vec![
        directory(&t.alice, &[&t.a]),
        t.m_directory.clone(),
        directory(&t.carol, &[&t.c, &t.c2]),
        directory(&t.bob, &[late]),
    ]
}

fn all_users(t: &Group) -> [&User; 4] {
    [&t.alice, &t.mallory, &t.carol, &t.bob]
}

/// At NOW + 30 days every existing member's certificate has expired; the joiner's own is valid.
/// The members tolerate that among themselves, and so does the joiner.
#[test]
fn join_tolerates_expired_existing_member() {
    let mut t = group();
    let (mut late, welcome, r) = late_add(&mut t);
    // The joiner's certificate was renewed; nobody else's was.
    recertify(&t.bob, &mut late, NOW + 20 * DAY, NOW + 33 * DAY);
    let dirs = with_late(&t, &late);
    let all = trust_of(&dirs, &all_users(&t));
    try_join(&mut late, &welcome, &r, &all, NOW + 30 * DAY).unwrap();
    let m = send(&mut t.a, &t.group, b"to the late device");
    assert_eq!(receive(&mut late, &m), b"to the late device");
}

/// An existing member whose user has a rotation due is tolerated too.
#[test]
fn join_tolerates_rotation_due_existing_member() {
    let mut t = group();
    let (mut late, welcome, r) = late_add(&mut t);
    let mut dirs = with_late(&t, &late);
    dirs[0]["rotation_due"] = json!(true);
    let all = trust_of(&dirs, &all_users(&t));
    try_join(&mut late, &welcome, &r, &all, NOW).unwrap();
}

/// An existing member whose certificate does not verify, whose leaf key is not the certified
/// one, or whose user's directory shows another key than the pin, is still refused.
#[test]
fn join_refuses_existing_member_with_bad_signature() {
    let mut t = group();
    let (mut late, welcome, r) = late_add(&mut t);
    let base = with_late(&t, &late);
    let mut bad_signature = base.clone();
    let cert = bad_signature[2]["devices"][0]["certificate"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut bytes = unb64(&cert);
    bytes[0] ^= 1;
    bad_signature[2]["devices"][0]["certificate"] = json!(b64(&bytes));
    let mut wrong_key = base.clone();
    wrong_key[2]["devices"][0]["signature_key"] = json!(b64(&t.c2.signature_key));
    let mut no_certificate = base.clone();
    no_certificate[2]["devices"] = json!([t.c2.directory_entry()]);
    let mut other_identity = base.clone();
    other_identity[0]["identity_key"] = json!(b64(&t.carol.public));
    for dirs in [bad_signature, wrong_key, no_certificate, other_identity] {
        let all = trust_of(&dirs, &all_users(&t));
        let refused = try_join(&mut late, &welcome, &r, &all, NOW);
        assert!(is_untrusted(&refused), "{refused:?}");
    }
    try_join(
        &mut late,
        &welcome,
        &r,
        &trust_of(&base, &all_users(&t)),
        NOW,
    )
    .unwrap();
}

/// The joiner's own leaf keeps every check: an expired certificate of its own, or its own
/// user's rotation due, is refused.
#[test]
fn join_own_leaf_stays_strict() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let r = roster(&t.a, &t.group);
    let mut dirs = vec![
        directory(&t.alice, &[&t.a]),
        t.m_directory.clone(),
        directory(&t.carol, &[&t.c, &t.c2]),
        directory(&t.bob, &[&t.bd]),
    ];
    let users = [&t.alice, &t.mallory, &t.carol, &t.bob];
    let expired = try_join(
        &mut t.bd,
        welcome,
        &r,
        &trust_of(&dirs, &users),
        NOW + 30 * DAY,
    );
    assert!(is_untrusted(&expired), "{expired:?}");
    dirs[3]["rotation_due"] = json!(true);
    let due = try_join(&mut t.bd, welcome, &r, &trust_of(&dirs, &users), NOW);
    assert!(is_untrusted(&due), "{due:?}");
}

/// A commit's added leaves keep every check: an expired certificate of an added device is
/// refused by the receiver.
#[test]
fn process_still_refuses_expired_added_leaf() {
    let mut t = group();
    let out = honest_add(&mut t);
    let (adds, removes) = declared(&out);
    let bob = trust(&[(&t.bob, &[&t.bd])]);
    let r = t.c.client.process(
        out["commit"].as_str().unwrap(),
        &adds,
        &removes,
        &bob.dirs,
        &bob.pins,
        NOW + 30 * DAY,
    );
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
}

/// `real`'s directory as a server that swapped the identity key would serve it: the identity key
/// is `forger`'s and every certificate is signed by `forger` over `real`'s user id, the same
/// device id, key and validity. Only the pin tells it apart.
fn impostor_directory(real: &User, forger: &User, devices: &[&Device]) -> Value {
    let mut dir = directory(real, devices);
    dir["identity_key"] = json!(b64(&forger.public));
    dir["devices"] = devices
        .iter()
        .map(|d| {
            let mut entry = d.directory_entry();
            let certificate = sign_device_certificate(
                &forger.seed,
                &real.id,
                &d.device_id,
                &d.signature_key,
                d.issued_at_ms,
                d.expires_at_ms,
            )
            .unwrap();
            entry["certificate"] = json!(b64(&certificate));
            entry
        })
        .collect();
    dir
}

/// The receiver of a commit refuses an added device whose directory is signed under another
/// identity key than the pinned one, though the certificate verifies under the directory's key.
#[test]
fn process_refuses_directory_key_not_pinned() {
    let mut t = group();
    let out = honest_add(&mut t);
    let swapped = trust_of(
        &[impostor_directory(&t.bob, &t.mallory, &[&t.bd])],
        &[&t.bob],
    );
    let r = try_apply(&mut t.c, &out, &swapped);
    assert!(is_untrusted(&r), "{r:?}");
    assert_eq!(t.c.client.epoch(&t.group).unwrap(), 1);
    apply(&mut t.c, &out, &trust(&[(&t.bob, &[&t.bd])]));
}

/// A joining device refuses the Welcome when an existing member's directory, or its own user's,
/// is signed under another identity key than the pinned one.
#[test]
fn join_refuses_directory_key_not_pinned() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let r = roster(&t.a, &t.group);
    let base = vec![
        directory(&t.alice, &[&t.a]),
        t.m_directory.clone(),
        directory(&t.carol, &[&t.c, &t.c2]),
        directory(&t.bob, &[&t.bd]),
    ];
    let users = [&t.alice, &t.mallory, &t.carol, &t.bob];
    let mut existing = base.clone();
    existing[0] = impostor_directory(&t.alice, &t.mallory, &[&t.a]);
    let mut own = base.clone();
    own[3] = impostor_directory(&t.bob, &t.mallory, &[&t.bd]);
    for dirs in [existing, own] {
        let refused = try_join(&mut t.bd, welcome, &r, &trust_of(&dirs, &users), NOW);
        assert!(is_untrusted(&refused), "{refused:?}");
    }
    try_join(&mut t.bd, welcome, &r, &trust_of(&base, &users), NOW).unwrap();
}

/// One Welcome, two members of the same user: Carol's new device `c2` joins next to her device
/// `c`. Her rotation due refuses the join, since `c2`'s own leaf is an added one; Alice's
/// rotation due is tolerated, since `a` is a member already.
#[test]
fn join_rotation_due_refused_for_added_leaf_only() {
    let mut t = group();
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&t.carol, &[&t.c, &t.c2])],
        &pins(&[&t.carol]),
        &mut [&mut t.c2],
    );
    let welcome = out["welcome"].as_str().unwrap();
    let r = roster(&t.a, &t.group);
    let base = vec![
        directory(&t.alice, &[&t.a]),
        t.m_directory.clone(),
        directory(&t.carol, &[&t.c, &t.c2]),
    ];
    let users = [&t.alice, &t.mallory, &t.carol];
    let mut carol_due = base.clone();
    carol_due[2]["rotation_due"] = json!(true);
    let refused = try_join(&mut t.c2, welcome, &r, &trust_of(&carol_due, &users), NOW);
    assert!(is_untrusted(&refused), "{refused:?}");
    let mut alice_due = base;
    alice_due[0]["rotation_due"] = json!(true);
    try_join(&mut t.c2, welcome, &r, &trust_of(&alice_due, &users), NOW).unwrap();
}

/// A Welcome that replaces a held group leaves no storage record of the old epochs: the device
/// that held epochs 1 and 2 (the second from a commit of its own) and the same device restored
/// from before its first join end with the same storage keys once both joined the epoch 3
/// Welcome. Both open it with the one last-resort key package, which stays after use.
#[test]
fn replacement_keeps_no_record_of_the_old_group() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut v = device(&bob, 20);
    let last: String =
        serde_json::from_str(&v.client.new_last_resort_key_package().unwrap()).unwrap();
    let before_any_join = v.client.save().unwrap();
    let g = a.client.create_group().unwrap();
    let dirs = json!([directory(&bob, &[&v])]).to_string();
    let entry = json!([{ "user_id": "2", "device_id": "20", "key_package": last }]);
    let out: Value = serde_json::from_str(
        &a.client
            .add_devices(&g, &entry.to_string(), &dirs, &pins(&[&bob]), NOW)
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&g).unwrap();
    let both = trust(&[(&alice, &[&a]), (&bob, &[&v])]);
    join(
        &mut v,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &g),
        &both,
    );
    // Epoch 1 leaves message secrets on both sides.
    let m = send(&mut a, &g, b"epoch 1");
    assert_eq!(receive(&mut v, &m), b"epoch 1");
    let m = send(&mut v, &g, b"epoch 1 back");
    assert_eq!(receive(&mut a, &m), b"epoch 1 back");
    // A commit of v's own leaves an own commit record in the old group.
    let update: Value = serde_json::from_str(&v.client.self_update(&g).unwrap()).unwrap();
    v.client.merge_pending_commit(&g).unwrap();
    apply(&mut a, &update, &Trust::none());
    let out: Value = serde_json::from_str(
        &a.client
            .readd_device(&g, &v.dev().to_string(), &last, &dirs, &pins(&[&bob]), NOW)
            .unwrap(),
    )
    .unwrap();
    a.client.merge_pending_commit(&g).unwrap();
    let welcome = out["welcome"].as_str().unwrap();
    let r = roster(&a, &g);
    assert_eq!(join(&mut v, welcome, &r, &both)["epoch"], 3);
    let mut fresh = sn_mls::MlsClient::load(&before_any_join).unwrap();
    fresh
        .join(
            welcome,
            &r.group,
            r.epoch,
            &r.devices,
            &["20".to_owned()],
            &both.dirs,
            &both.pins,
            NOW,
        )
        .unwrap();
    assert_eq!(
        stored_keys(&v.client.save().unwrap()),
        stored_keys(&fresh.save().unwrap())
    );
    let m = send(&mut a, &g, b"epoch 2");
    assert_eq!(receive(&mut v, &m), b"epoch 2");
}

/// Mallory forks the real group in a second client of her own: the real group id, the real
/// roster (her device, Alice's, Carol's and Bob's new one, from fresh key packages), advanced
/// `extra` epochs before the add. The Welcome's epoch is `extra + 1`.
fn forked_welcome(t: &mut Group, extra: usize) -> String {
    let mut fork = t.m.fake_group(&t.group);
    for _ in 0..extra {
        fork.commit_with(vec![], vec![]);
        fork.merge();
    }
    let packages = [&mut t.a, &mut t.c, &mut t.bd]
        .into_iter()
        .map(|d| key_package(d.key_package_entry()["key_package"].as_str().unwrap()))
        .collect();
    let (_, welcome) = fork.commit_with(packages, vec![]);
    welcome
}

/// A fork advanced past the real epoch, with the real roster, is refused: its epoch is not the
/// one the server's view names, and the record is not raised, so the honest Welcome joins.
#[test]
fn welcome_with_inflated_epoch_refused() {
    let mut t = group();
    let out = honest_add(&mut t);
    let fork = forked_welcome(&mut t, 5);
    let all = everyone(&t);
    let real = roster(&t.a, &t.group);
    let r = try_join(&mut t.bd, &fork, &real, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    let joined = join(&mut t.bd, out["welcome"].as_str().unwrap(), &real, &all);
    assert_eq!(joined["epoch"], 2);
}

/// A fork at the real epoch with the real roster joins: nothing in MLS tells it apart. It is
/// recoverable: the device cannot read the real group's traffic (`State`), and a re-add at a
/// later real epoch, above the record the fork left, replaces it.
#[test]
fn forked_welcome_at_expected_epoch_is_recoverable() {
    let mut t = group();
    honest_add(&mut t);
    let fork = forked_welcome(&mut t, 1);
    let all = everyone(&t);
    let real = roster(&t.a, &t.group);
    assert_eq!(join(&mut t.bd, &fork, &real, &all)["epoch"], 2);
    let m = send(&mut t.a, &t.group, b"the real group");
    let r = t.bd.client.recv(&m);
    assert!(matches!(r, Err(MlsError::State(_))), "{r:?}");
    let package = t.bd.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let out: Value = serde_json::from_str(
        &t.a.client
            .readd_device(
                &t.group,
                &t.bd.dev().to_string(),
                &package,
                &json!([directory(&t.bob, &[&t.bd])]).to_string(),
                &pins(&[&t.bob]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    let again = roster(&t.a, &t.group);
    let joined = join(&mut t.bd, out["welcome"].as_str().unwrap(), &again, &all);
    assert_eq!(joined["epoch"], 3);
    let m = send(&mut t.a, &t.group, b"back in the real group");
    assert_eq!(receive(&mut t.bd, &m), b"back in the real group");
}

/// The expected epoch must be the Welcome's: 0, the epoch before, the epoch after and the
/// largest u64 are each refused, the refusal changes nothing, and the right epoch joins.
#[test]
fn welcome_epoch_must_equal_expected() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let real = roster(&t.a, &t.group);
    let before = t.bd.client.save().unwrap();
    for epoch in [0, 1, 3, u64::MAX] {
        let wrong = Roster {
            group: real.group.clone(),
            epoch,
            devices: real.devices.clone(),
            added: Vec::new(),
        };
        let r = try_join(&mut t.bd, welcome, &wrong, &all, NOW);
        assert!(is_untrusted(&r), "{epoch}: {r:?}");
        assert!(t.bd.client.save().unwrap() == before, "{epoch}");
    }
    assert_eq!(join(&mut t.bd, welcome, &real, &all)["epoch"], 2);
}

/// One commit adds Bob's device `bd` and Carol's second device `c2`. At NOW + 30 days `c2`'s
/// certificate has expired and `bd`'s, renewed, has not. The server's view names both as added
/// by the commit, so `bd` checks `c2` as an added leaf and refuses the Welcome.
#[test]
fn join_strict_for_leaves_added_by_the_same_commit() {
    let mut t = group();
    let out = add(
        &mut t.a,
        &t.group,
        &[
            directory(&t.bob, &[&t.bd]),
            directory(&t.carol, &[&t.c, &t.c2]),
        ],
        &pins(&[&t.bob, &t.carol]),
        &mut [&mut t.bd, &mut t.c2],
    );
    recertify(&t.bob, &mut t.bd, NOW + 20 * DAY, NOW + 33 * DAY);
    let all = everyone(&t);
    let mut r = roster(&t.a, &t.group);
    r.added = vec!["40".into(), "31".into()];
    let refused = try_join(
        &mut t.bd,
        out["welcome"].as_str().unwrap(),
        &r,
        &all,
        NOW + 30 * DAY,
    );
    assert!(is_untrusted(&refused), "{refused:?}");
    assert!(matches!(
        t.bd.client.epoch(&t.group),
        Err(MlsError::UnknownGroup)
    ));
}

/// `added_devices` must hold the joining device and be among `expected_devices`; empty, without
/// the joiner, or naming a device outside the roster is `Input`, and changes nothing.
#[test]
fn join_added_devices_must_name_the_joiner_within_the_roster() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let r = roster(&t.a, &t.group);
    let before = t.bd.client.save().unwrap();
    let cases: [&[&str]; 4] = [&[], &["30"], &["40", "31"], &["40", "40"]];
    for added in cases {
        let added: Vec<String> = added.iter().map(|id| (*id).to_owned()).collect();
        let res = t.bd.client.join(
            welcome, &r.group, r.epoch, &r.devices, &added, &all.dirs, &all.pins, NOW,
        );
        assert!(matches!(res, Err(MlsError::Input(_))), "{added:?}: {res:?}");
        assert!(t.bd.client.save().unwrap() == before);
    }
    join(&mut t.bd, welcome, &r, &all);
}

/// Alice builds a re-add of `v` at epoch 2 and clears it, keeping its Welcome (the server could
/// replay it), then commits twice, which `v` processes: `v` holds epoch 3 while it joined at
/// epoch 1. Returns the Welcome and the roster it was made with.
fn held_past_join(t: &mut Replay) -> (String, Roster) {
    let package = t.v.key_package_entry()["key_package"]
        .as_str()
        .unwrap()
        .to_owned();
    let out: Value = serde_json::from_str(
        &t.a.client
            .readd_device(
                &t.g,
                &t.v.dev().to_string(),
                &package,
                &json!([directory(&t.bob, &[&t.v])]).to_string(),
                &pins(&[&t.bob]),
                NOW,
            )
            .unwrap(),
    )
    .unwrap();
    t.a.client.clear_pending_commit(&t.g).unwrap();
    let mut old = roster(&t.a, &t.g);
    old.epoch = 2;
    for _ in 0..2 {
        let update: Value = serde_json::from_str(&t.a.client.self_update(&t.g).unwrap()).unwrap();
        t.a.client.merge_pending_commit(&t.g).unwrap();
        apply(&mut t.v, &update, &Trust::none());
    }
    assert_eq!(t.v.client.epoch(&t.g).unwrap(), 3);
    (out["welcome"].as_str().unwrap().to_owned(), old)
}

/// The record follows the epochs the device reached by commits, not only the one it joined at:
/// after `forget_group` at epoch 3, a Welcome at epoch 2 is refused, before and after a reload.
#[test]
fn record_follows_commits_then_forget() {
    let mut t = last_resort_join();
    let (w2, old) = held_past_join(&mut t);
    t.v.client.forget_group(&t.g).unwrap();
    let r = try_join(&mut t.v, &w2, &old, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    t.v.client = sn_mls::MlsClient::load(&t.v.client.save().unwrap()).unwrap();
    let r = try_join(&mut t.v, &w2, &old, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
}

/// The same through an eviction at epoch 4.
#[test]
fn record_follows_commits_then_eviction() {
    let mut t = last_resort_join();
    let (w2, old) = held_past_join(&mut t);
    let out: Value = serde_json::from_str(
        &t.a.client
            .remove_devices(&t.g, &json!([t.v.dev()]).to_string())
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.g).unwrap();
    let evicted: Value =
        serde_json::from_str(&try_apply(&mut t.v, &out, &Trust::none()).unwrap()).unwrap();
    assert_eq!(evicted["kind"], "evicted");
    assert_eq!(evicted["epoch"], 4);
    let r = try_join(&mut t.v, &w2, &old, &t.all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
}

/// The roster is compared as a multiset: a view that lists a device twice, a duplicate the
/// tree does not hold, is refused, and the honest view then joins.
#[test]
fn roster_with_a_duplicate_refused() {
    let mut t = group();
    let out = honest_add(&mut t);
    let welcome = out["welcome"].as_str().unwrap();
    let all = everyone(&t);
    let doubled = expect(&t.group, 2, &["10", "20", "30", "40", "40"]);
    let r = try_join(&mut t.bd, welcome, &doubled, &all, NOW);
    assert!(is_untrusted(&r), "{r:?}");
    join(&mut t.bd, welcome, &roster(&t.a, &t.group), &all);
}
