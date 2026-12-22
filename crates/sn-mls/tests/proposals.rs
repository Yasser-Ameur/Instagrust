#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Proposals and commits from a member that does not run sn-mls: nothing a member proposes is
//! committed by an honest device, and a received commit shows every leaf it adds or removes.

mod common;

use common::raw::{Raw, out_b64, uncertified_key_package};
use common::*;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde_json::{Value, json};
use sn_mls::MlsError;

/// A creator `a` (sn-mls), a raw member `m` and an sn-mls member `c`, at epoch 1.
struct Group {
    alice: User,
    a: Device,
    m: Raw,
    c: Device,
    group: String,
}

fn group() -> Group {
    let alice = user(1);
    let mallory = user(2);
    let carol = user(3);
    let mut a = device(&alice, 10);
    let mut c = device(&carol, 30);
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
        a,
        m,
        c,
        group,
    }
}

fn proposal_is_refused(t: &mut Group, proposal: &MlsMessageOut) {
    let r = t.a.client.recv(&out_b64(proposal));
    assert!(matches!(r, Err(MlsError::NotAccepted(_))), "{r:?}");
    let r = t.c.client.recv(&out_b64(proposal));
    assert!(matches!(r, Err(MlsError::NotAccepted(_))), "{r:?}");
}

/// Adds then removes a certified device from `a` and checks that both commits change exactly
/// what was asked, as `c` sees them.
fn honest_commits_carry_only_their_own_proposals(t: &mut Group) {
    let dave = user(4);
    let mut d = device(&dave, 40);
    let out = add(
        &mut t.a,
        &t.group,
        &[directory(&dave, &[&d])],
        &pins(&[&dave]),
        &mut [&mut d],
    );
    assert_eq!(out["added"], json!([d.dev()]));
    assert_eq!(out["removed"], json!([]));
    let seen = apply(&mut t.c, &out, &trust(&[(&dave, &[&d])]));
    assert_eq!(seen["added"].as_array().unwrap().len(), 1, "{seen}");
    assert_eq!(seen["added"][0]["device_id"], "40");
    assert_eq!(seen["removed"], json!([]));
    let removal: Value = serde_json::from_str(
        &t.a.client
            .remove_devices(&t.group, &json!([d.dev()]).to_string())
            .unwrap(),
    )
    .unwrap();
    t.a.client.merge_pending_commit(&t.group).unwrap();
    assert_eq!(removal["added"], json!([]));
    assert_eq!(removal["removed"], json!([d.dev()]));
    let seen = apply(&mut t.c, &removal, &Trust::none());
    assert_eq!(seen["added"], json!([]), "{seen}");
    assert_eq!(seen["removed"].as_array().unwrap().len(), 1, "{seen}");
    assert_eq!(seen["removed"][0]["device_id"], "40");
}

#[test]
fn queued_proposal_is_not_committed() {
    let mut t = group();
    let (ghost, _, _) = uncertified_key_package("9:90");
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let (proposal, _) =
        t.m.group
            .as_mut()
            .unwrap()
            .propose_add_member(provider, signer, &ghost)
            .unwrap();
    proposal_is_refused(&mut t, &proposal);
    honest_commits_carry_only_their_own_proposals(&mut t);
}

#[test]
fn queued_group_context_extensions_proposal_is_not_committed() {
    let mut t = group();
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let (proposal, _) =
        t.m.group
            .as_mut()
            .unwrap()
            .propose_group_context_extensions(provider, Extensions::empty(), signer)
            .unwrap();
    proposal_is_refused(&mut t, &proposal);
    honest_commits_carry_only_their_own_proposals(&mut t);
}

#[test]
fn queued_remove_proposal_is_not_committed() {
    let mut t = group();
    let carol_leaf = t.m.leaf_of("3:30");
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let (proposal, _) =
        t.m.group
            .as_mut()
            .unwrap()
            .propose_remove_member(provider, signer, carol_leaf)
            .unwrap();
    proposal_is_refused(&mut t, &proposal);
    honest_commits_carry_only_their_own_proposals(&mut t);
    // Carol is still a member and still reads.
    let msg = send(&mut t.a, &t.group, b"still here");
    assert_eq!(receive(&mut t.c, &msg), b"still here");
}

/// A member's commit that adds an uncertified device is refused by the receiver, which checks
/// the leaf against the directory of its user, and the group stays at its epoch.
#[test]
fn received_commit_with_an_uncertified_add_is_refused() {
    let mut t = group();
    let (ghost, _, _) = uncertified_key_package("9:90");
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let group = t.m.group.as_mut().unwrap();
    let (commit, _, _) = group.add_members(provider, signer, &[ghost]).unwrap();
    group.merge_pending_commit(provider).unwrap();
    let ninth = user(9);
    let listed = device(&ninth, 90);
    let known = trust(&[(&ninth, &[&listed])]);
    let r = t.a.client.process(
        &out_b64(&commit),
        &["90".to_owned()],
        &[],
        &known.dirs,
        &known.pins,
        NOW,
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))), "{r:?}");
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 1);
}

/// A commit carrying a proposal kind sn-mls never uses is refused before it is applied, and
/// the group stays usable.
#[test]
fn received_commit_with_a_group_context_extensions_proposal_is_refused() {
    let mut t = group();
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let group = t.m.group.as_mut().unwrap();
    let (commit, _, _) = group
        .update_group_context_extensions(provider, Extensions::empty(), signer)
        .unwrap();
    group.clear_pending_commit(provider.storage()).unwrap();
    let r = t.a.client.recv(&out_b64(&commit));
    assert!(matches!(r, Err(MlsError::Untrusted(_))), "{r:?}");
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 1);
    let msg = send(&mut t.c, &t.group, b"after");
    assert_eq!(receive(&mut t.a, &msg), b"after");
}

/// A real non-member commit: an outsider given the group's GroupInfo by a member makes an
/// external commit. sn-mls groups refuse it (ciphertext only on the wire, and ExternalInit is not
/// an accepted proposal kind).
#[test]
fn external_commit_is_refused() {
    let mut t = group();
    let provider = &t.m.provider;
    let signer = &t.m.signer;
    let info =
        t.m.group
            .as_mut()
            .unwrap()
            .export_group_info(provider.crypto(), signer, true)
            .unwrap();
    let bytes = info.tls_serialize_detached().unwrap();
    let MlsMessageBodyIn::GroupInfo(info) = MlsMessageIn::tls_deserialize_exact(bytes.as_slice())
        .unwrap()
        .extract()
    else {
        panic!("not a group info");
    };
    let outsider = OpenMlsRustCrypto::default();
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let outsider_signer = openmls_basic_credential::SignatureKeyPair::from_raw(
        common::raw::SUITE.signature_algorithm(),
        pair[..32].to_vec(),
        pair[32..].to_vec(),
    );
    let credential = CredentialWithKey {
        credential: BasicCredential::new(b"7:70".to_vec()).into(),
        signature_key: outsider_signer.public().into(),
    };
    let (_group, bundle) = MlsGroup::external_commit_builder()
        .build_group(&outsider, info, credential)
        .unwrap()
        .load_psks(outsider.storage())
        .unwrap()
        .build(outsider.rand(), outsider.crypto(), &outsider_signer, |_| {
            true
        })
        .unwrap()
        .finalize(&outsider)
        .unwrap();
    let commit = out_b64(&bundle.into_commit());
    assert!(t.a.client.recv(&commit).is_err());
    assert_eq!(t.a.client.epoch(&t.group).unwrap(), 1);
    let msg = send(&mut t.c, &t.group, b"after");
    assert_eq!(receive(&mut t.a, &msg), b"after");
    let _ = &t.alice;
}
