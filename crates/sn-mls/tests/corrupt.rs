#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Every public entry point that decodes bytes from outside, fed every truncation, a flipped bit
//! at many places and random inputs, returns a value or an error and never panics. A panic
//! fails the test; a refusal that must hold (an authenticated format) is asserted.

mod common;

use common::*;
use serde_json::json;
use sn_mls::archive::{decode, new_backup_salt, open_backup, open_link, seal_backup, seal_link};
use sn_mls::stream::{StreamOpener, derive_key, open, random_key, seal};
use sn_mls::{
    MlsClient, open_identity_escrow, recovery_key_parse, signature_public_key, update_pins,
    verify_device_certificate, verify_rotation,
};

/// A small deterministic generator, so a failure repeats.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next().to_le_bytes()[0]).collect()
    }
}

/// Every truncation (at most 400, spread over the length), a bit flipped at up to 200 places,
/// and a few random strings of the same length.
fn variants(good: &[u8], rng: &mut Rng) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let step = (good.len() / 400).max(1);
    for cut in (0..good.len()).step_by(step) {
        out.push(good[..cut].to_vec());
    }
    let step = (good.len() / 200).max(1);
    for at in (0..good.len()).step_by(step) {
        let mut changed = good.to_vec();
        changed[at] ^= 1 << (rng.next() % 8);
        out.push(changed);
    }
    for _ in 0..8 {
        out.push(rng.bytes(good.len()));
    }
    out.push(Vec::new());
    out.push(vec![0xff; good.len()]);
    out.push([good, good].concat());
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn b64_variants(good: &str, rng: &mut Rng) -> Vec<String> {
    variants(&unb64(good), rng)
        .into_iter()
        .map(|v| b64(&v))
        .collect()
}

#[test]
fn corrupted_message_errors_not_panics() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let pins_json = pins(&[&alice, &bob]);
    let dirs = json!([directory(&bob, &[&b])]).to_string();
    let entry = b.key_package_entry();
    let package = entry["key_package"].as_str().unwrap().to_owned();
    let packages = json!([entry]).to_string();
    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins_json,
        &mut [&mut b],
    );
    let welcome = out["welcome"].as_str().unwrap().to_owned();
    let commit = out["commit"].as_str().unwrap().to_owned();
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    let r = roster(&a, &group);
    let twenty = ["20".to_owned()];
    join(&mut b, &welcome, &r, &both);
    let message = send(&mut a, &group, b"corrupt me");
    let saved = b.client.save().unwrap();

    // The saved state: the digest refuses every change and every cut.
    for v in variants(&saved, &mut rng) {
        if v != saved {
            assert!(MlsClient::load(&v).is_err());
        }
    }
    // Messages and welcomes: an error or a harmless success, then the client still works.
    let inputs = [&welcome, &commit, &message];
    for good in inputs {
        for v in b64_variants(good, &mut rng) {
            let mut client = MlsClient::load(&saved).unwrap();
            let _ = client.join(
                &v, &r.group, r.epoch, &r.devices, &twenty, &both.dirs, &both.pins, NOW,
            );
            let _ = client.recv(&v);
            assert!(
                client.encrypt(&group, b"alive").is_ok(),
                "the client survives"
            );
        }
        for v in variants(good.as_bytes(), &mut rng) {
            let mut client = MlsClient::load(&saved).unwrap();
            let _ = client.recv(&text(&v));
            let _ = client.join(
                &text(&v),
                &r.group,
                r.epoch,
                &r.devices,
                &twenty,
                &both.dirs,
                &both.pins,
                NOW,
            );
        }
    }
    // Key packages, directories, pins and devices, as the JSON the web side passes in.
    let bytes_of = |s: &str| s.as_bytes().to_vec();
    for v in variants(&bytes_of(&packages), &mut rng) {
        let _ = a
            .client
            .add_devices(&group, &text(&v), &dirs, &pins_json, NOW);
        a.clear_if_pending(&group);
    }
    for v in variants(&bytes_of(&dirs), &mut rng) {
        let v = text(&v);
        let _ = a.client.add_devices(&group, &packages, &v, &pins_json, NOW);
        a.clear_if_pending(&group);
        let _ = a
            .client
            .readd_device(&group, &b.dev().to_string(), &package, &v, &pins_json, NOW);
        a.clear_if_pending(&group);
        let _ = a
            .client
            .security_code(&group, "1", "2", &v, &pins_json, NOW);
        let _ = update_pins(&v, &pins_json);
    }
    for v in variants(&bytes_of(&pins_json), &mut rng) {
        let v = text(&v);
        let _ = a.client.add_devices(&group, &packages, &dirs, &v, NOW);
        a.clear_if_pending(&group);
        let _ = a
            .client
            .readd_device(&group, &b.dev().to_string(), &package, &dirs, &v, NOW);
        a.clear_if_pending(&group);
        let _ = update_pins(&dirs, &v);
        let _ = a.client.security_code(&group, "1", "2", &dirs, &v, NOW);
        let _ = seal_backup(&[1u8; 32], &[2u8; 16], &v, &[]);
    }
    for v in b64_variants(&package, &mut rng) {
        let _ = a
            .client
            .readd_device(&group, &b.dev().to_string(), &v, &dirs, &pins_json, NOW);
        a.clear_if_pending(&group);
    }
    for v in variants(&bytes_of(&b.dev().to_string()), &mut rng) {
        let _ = a
            .client
            .readd_device(&group, &text(&v), &package, &dirs, &pins_json, NOW);
        a.clear_if_pending(&group);
        let _ = a.client.remove_devices(&group, &text(&v));
        a.clear_if_pending(&group);
    }
    for v in variants(group.as_bytes(), &mut rng) {
        let v = text(&v);
        let _ = a.client.self_update(&v);
        let _ = a.client.security_code(&v, "1", "2", &dirs, &pins_json, NOW);
        let _ = a.client.members(&v);
        let _ = a.client.epoch(&v);
    }
    // The commit's declaration: lists, directories and pins.
    let mut client = MlsClient::load(&saved).unwrap();
    for v in ["", "-1", "0", "01", "9999999999999999999", "x", " 1", "1 "] {
        let declared = [v.to_owned()];
        let r = client.process(&commit, &declared, &declared, &dirs, &pins_json, NOW);
        assert!(matches!(r, Err(sn_mls::MlsError::Input(_))), "{v:?}: {r:?}");
    }
    for v in variants(&bytes_of(&dirs), &mut rng) {
        let _ = client.process(&commit, &["20".to_owned()], &[], &text(&v), &pins_json, NOW);
        let _ = client.join(
            &welcome,
            &r.group,
            r.epoch,
            &r.devices,
            &twenty,
            &text(&v),
            &both.pins,
            NOW,
        );
    }
    for v in variants(&bytes_of(&pins_json), &mut rng) {
        let _ = client.process(&commit, &["20".to_owned()], &[], &dirs, &text(&v), NOW);
        let _ = client.join(
            &welcome,
            &r.group,
            r.epoch,
            &r.devices,
            &twenty,
            &both.dirs,
            &text(&v),
            NOW,
        );
    }
    assert!(client.encrypt(&group, b"alive").is_ok());

    // Archives, escrow and streams: authenticated, so every change is refused.
    let link = random_key();
    let sealed = seal_link(&link, &alice.seed, 1, &pins_json, &[message_line()]).unwrap();
    for v in variants(&sealed, &mut rng) {
        if v != sealed {
            assert!(open_link(&link, &v).is_err());
        }
    }
    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let backup = seal_backup(&recovery, &salt, &pins_json, &[message_line()]).unwrap();
    for v in variants(&backup, &mut rng) {
        if v != backup {
            assert!(open_backup(&recovery, &salt, &v).is_err());
        }
    }
    let plain = open(&derive_key(&link, b"", "sn history v1"), &sealed).unwrap();
    for v in variants(&plain, &mut rng) {
        if v != plain {
            // A plaintext that still decodes is the whole point of the end line: it never
            // panics, and a changed one rarely decodes at all.
            let _ = decode(&v);
        }
    }
    let key = random_key();
    let stream = seal(&key, b"a stream of bytes, long enough to have a tag");
    for v in variants(&stream, &mut rng) {
        if v != stream {
            assert!(open(&key, &v).is_err());
            let mut opener = StreamOpener::new(key);
            let _ = opener.update(&v);
            assert!(opener.finish(&[]).is_err());
        }
    }
    let escrow = sn_mls::seal_identity_escrow(&alice.seed, &recovery, &[3u8; 16]).unwrap();
    for v in variants(&escrow, &mut rng) {
        if v != escrow {
            assert!(open_identity_escrow(&v, &recovery, &[3u8; 16]).is_err());
        }
    }
    // Keys, certificates and rotations come in as raw bytes and answer false or an error.
    for v in variants(&alice.seed, &mut rng) {
        let _ = signature_public_key(&v);
        let _ = MlsClient::create(&v, "1", "10");
        assert!(!verify_device_certificate(&v, "1", "10", &v, 0, 1, &v, 0));
        assert!(!verify_rotation(&v, "1", 2, &v, &v));
        let _ = recovery_key_parse(&text(&v));
    }
}

fn message_line() -> String {
    json!({"conversation_id": "7", "seq": 1, "body": {"t": "text"}}).to_string()
}

trait ClearPending {
    fn clear_if_pending(&mut self, group: &str);
}

impl ClearPending for Device {
    /// A call that succeeded leaves a pending commit; drop it so the next call starts clean.
    fn clear_if_pending(&mut self, group: &str) {
        let _ = self.client.clear_pending_commit(group);
    }
}
