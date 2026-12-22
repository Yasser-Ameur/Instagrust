#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Every public entry point fed malformed, truncated and oversized input returns an error and
//! never panics; no secret appears in Debug output or in an error message.

mod common;

use common::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use sn_mls::{
    MlsClient, generate_signature_keypair, open_identity_escrow, recovery_key_parse,
    seal_identity_escrow, sign_device_certificate, sign_rotation, signature_public_key,
    update_pins, verify_device_certificate, verify_rotation,
};
use std::sync::OnceLock;

/// A group of two with a saved state, a welcome, a commit and an application message, built
/// once and reused as the seed of the mutations.
struct Fixture {
    saved: Vec<u8>,
    group: String,
    welcome: String,
    commit: String,
    message: String,
    key_packages: String,
    directories: String,
    pins: String,
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let alice = user(1);
        let bob = user(2);
        let mut a = device(&alice, 10);
        let mut b = device(&bob, 20);
        let group = a.client.create_group().unwrap();
        let pins_json = pins(&[&alice, &bob]);
        let key_packages = Value::Array(vec![b.key_package_entry()]).to_string();
        let directories = Value::Array(vec![directory(&bob, &[&b])]).to_string();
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
        let message = send(&mut a, &group, b"fixture");
        Fixture {
            saved: b.client.save().unwrap(),
            group,
            welcome: out["welcome"].as_str().unwrap().to_owned(),
            commit: out["commit"].as_str().unwrap().to_owned(),
            message,
            key_packages,
            directories,
            pins: pins_json,
        }
    })
}

/// A fresh client of the receiving side of the fixture.
fn receiver() -> MlsClient {
    MlsClient::load(&fixture().saved).unwrap()
}

/// Flips, truncates or extends bytes by the given recipe.
fn mutate(mut bytes: Vec<u8>, at: usize, xor: u8, cut: Option<usize>, extra: &[u8]) -> Vec<u8> {
    if !bytes.is_empty() {
        let i = at % bytes.len();
        bytes[i] ^= xor;
    }
    if let Some(cut) = cut {
        bytes.truncate(cut % (bytes.len() + 1));
    }
    bytes.extend_from_slice(extra);
    bytes
}

fn mutate_text(text: &str, at: usize, xor: u8, cut: Option<usize>, extra: &[u8]) -> String {
    String::from_utf8_lossy(&mutate(text.as_bytes().to_vec(), at, xor, cut, extra)).into_owned()
}

fn mutate_b64(text: &str, at: usize, xor: u8, cut: Option<usize>, extra: &[u8]) -> String {
    b64(&mutate(unb64(text), at, xor, cut, extra))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    #[test]
    fn identity_functions_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..200),
        text in ".{0,80}",
        a in any::<i64>(),
        b in any::<i64>(),
        c in any::<i64>(),
    ) {
        let _ = recovery_key_parse(&text);
        let _ = recovery_key_parse(&String::from_utf8_lossy(&bytes));
        let key = [1u8; 32];
        let salt = [2u8; 16];
        let _ = seal_identity_escrow(&bytes, &key, &salt);
        prop_assert!(open_identity_escrow(&bytes, &key, &salt).is_err());
        let _ = sign_device_certificate(&bytes, &text, &text, &bytes, a, b);
        let _ = sign_device_certificate(&[3u8; 32], "1", "2", &[4u8; 32], a, b);
        prop_assert!(!verify_device_certificate(&bytes, &text, &text, &bytes, a, b, &bytes, c));
        let _ = sign_rotation(&bytes, &text, a, &bytes);
        prop_assert!(!verify_rotation(&bytes, &text, a, &bytes, &bytes));
        let _ = signature_public_key(&bytes);
        let _ = MlsClient::create(&bytes, &text, &text);
    }

    #[test]
    fn update_pins_never_panics(
        at in any::<usize>(), xor in any::<u8>(), cut in proptest::option::of(any::<usize>()),
        extra in proptest::collection::vec(any::<u8>(), 0..8),
        text in ".{0,200}",
    ) {
        let f = fixture();
        let _ = update_pins(&text, &f.pins);
        let _ = update_pins(&f.directories, &text);
        let _ = update_pins(&mutate_text(&f.directories, at, xor, cut, &extra), &f.pins);
        let _ = update_pins(&f.directories, &mutate_text(&f.pins, at, xor, cut, &extra));
    }

    #[test]
    fn load_never_panics(
        at in any::<usize>(), xor in 1u8.., cut in proptest::option::of(any::<usize>()),
        extra in proptest::collection::vec(any::<u8>(), 0..8),
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        prop_assert!(MlsClient::load(&bytes).is_err());
        let mutated = mutate(fixture().saved.clone(), at, xor, cut, &extra);
        if let Ok(client) = MlsClient::load(&mutated) {
            // A flip inside a stored value may still parse; using the client must not panic.
            let _ = client.epoch(&fixture().group);
        }
    }

    #[test]
    fn client_entry_points_never_panic(
        at in any::<usize>(), xor in 1u8.., cut in proptest::option::of(any::<usize>()),
        extra in proptest::collection::vec(any::<u8>(), 0..8),
        text in ".{0,120}",
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        now in any::<i64>(),
        epoch in any::<u64>(),
    ) {
        let f = fixture();
        let mut c = receiver();
        prop_assert!(c.recv(&text).is_err());
        prop_assert!(c.recv(&b64(&bytes)).is_err());
        let _ = c.recv(&mutate_b64(&f.message, at, xor, cut, &extra));
        let _ = c.recv(&mutate_b64(&f.commit, at, xor, cut, &extra));
        let none: [String; 0] = [];
        let twenty = ["20".to_owned()];
        let refused = c.join(&text, &f.group, 1, &none, &twenty, "[]", "{}", now).is_err();
        prop_assert!(refused);
        let _ = c.join(&mutate_b64(&f.welcome, at, xor, cut, &extra), &f.group, 1, &none, &twenty, "[]", "{}", now);
        let _ = c.join(&f.welcome, &text, 1, &none, &twenty, &f.directories, &f.pins, now);
        let _ = c.join(&f.welcome, &f.group, 1, &none, &twenty, &text, &f.pins, now);
        let _ = c.join(&f.welcome, &f.group, epoch, &none, &twenty, &f.directories, &f.pins, now);
        let _ = c.join(&f.welcome, &f.group, 1, &none, &twenty, &f.directories, &text, now);
        let _ = c.members(&text);
        let _ = c.epoch(&text);
        let _ = c.encrypt(&text, &bytes);
        let _ = c.remove_devices(&f.group, &text);
        let _ = c.remove_devices(&text, r#"[{"user_id":"1","device_id":"10"}]"#);
        let _ = c.merge_pending_commit(&text);
        let _ = c.clear_pending_commit(&text);
        let _ = c.add_devices(&f.group, &text, &f.directories, &f.pins, now);
        let _ = c.add_devices(&f.group, &mutate_text(&f.key_packages, at, xor, cut, &extra), &f.directories, &f.pins, now);
        let _ = c.add_devices(&f.group, &f.key_packages, &mutate_text(&f.directories, at, xor, cut, &extra), &f.pins, now);
        let _ = c.add_devices(&f.group, &f.key_packages, &f.directories, &mutate_text(&f.pins, at, xor, cut, &extra), now);
        let _ = c.add_devices(&text, &f.key_packages, &f.directories, &f.pins, now);
        // The client still works after all of that.
        let _ = c.clear_pending_commit(&f.group);
        prop_assert!(c.encrypt(&f.group, b"still alive").is_ok());
    }

    #[test]
    fn stream_open_never_panics(
        bytes in proptest::collection::vec(any::<u8>(), 0..2000),
        ikm in proptest::collection::vec(any::<u8>(), 0..100),
        info in ".{0,40}",
    ) {
        let key = sn_mls::stream::derive_key(&ikm, &bytes, &info);
        prop_assert!(sn_mls::stream::open(&key, &bytes).is_err());
    }
}

/// Any changed byte of a saved state, in its header, a stored key, a stored value or the digest,
/// is refused by the digest before OpenMLS reads anything.
#[test]
fn corrupted_saved_state_is_refused() {
    let saved = &fixture().saved;
    for at in [
        0,
        9,
        20,
        80,
        saved.len() / 2,
        saved.len() - 40,
        saved.len() - 33,
        saved.len() - 1,
    ] {
        let mut bad = saved.clone();
        bad[at] ^= 0x04;
        match MlsClient::load(&bad) {
            Err(sn_mls::MlsError::Codec(m)) => assert!(m.contains("corrupted"), "{at}: {m}"),
            other => panic!("{at}: {other:?}"),
        }
    }
    assert!(MlsClient::load(&saved[..saved.len() - 1]).is_err());
    assert!(MlsClient::load(&saved[..31]).is_err());
}

#[test]
fn oversized_inputs_are_refused() {
    let f = fixture();
    let twenty = ["20".to_owned()];
    let mut c = receiver();
    let huge = "A".repeat(16 << 20);
    assert!(c.recv(&huge).is_err());
    assert!(
        c.join(&huge, &f.group, 1, &[], &twenty, "[]", "{}", NOW)
            .is_err()
    );
    assert!(
        c.join(&f.welcome, &f.group, 1, &[], &twenty, &huge, &f.pins, NOW)
            .is_err()
    );
    assert!(
        c.join(
            &f.welcome,
            &huge,
            1,
            &[],
            &twenty,
            &f.directories,
            &f.pins,
            NOW
        )
        .is_err()
    );
    assert!(update_pins(&huge, &f.pins).is_err());
    assert!(
        c.add_devices(&f.group, &huge, &f.directories, &f.pins, NOW)
            .is_err()
    );
    assert!(MlsClient::load(huge.as_bytes()).is_err());
    assert!(c.new_key_packages(u32::MAX).is_err());
    assert!(c.new_key_packages(1001).is_err());
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(update_pins(&deep, &f.pins).is_err());
    assert!(
        c.add_devices(&f.group, &deep, &f.directories, &f.pins, NOW)
            .is_err()
    );
    assert!(c.remove_devices(&f.group, &deep).is_err());
    // A key package list beyond the per commit cap of DESIGN 4.10.4 (64 adds).
    let entry: Value = serde_json::from_str::<Vec<Value>>(&f.key_packages).unwrap()[0].clone();
    let many = Value::Array(vec![entry; 65]).to_string();
    assert!(
        c.add_devices(&f.group, &many, &f.directories, &f.pins, NOW)
            .is_err()
    );
}

#[test]
fn no_secret_in_debug_or_errors() {
    let keypair = generate_signature_keypair().unwrap();
    let private = &keypair[..32];
    let client = MlsClient::create(&keypair, "1", "2").unwrap();
    let saved = client.save().unwrap();
    let shown = format!("{client:?}");
    assert!(
        shown.contains("\"1\"") && shown.contains("\"2\""),
        "{shown}"
    );
    assert!(!contains_secret(&shown, private), "{shown}");

    let seed = [0x11u8; 32];
    let key = [0x22u8; 32];
    let salt = [0x33u8; 16];
    let escrow = seal_identity_escrow(&seed, &key, &salt).unwrap();
    let errors = [
        format!(
            "{:?}",
            open_identity_escrow(&escrow, &[0x44u8; 32], &salt).unwrap_err()
        ),
        format!(
            "{}",
            open_identity_escrow(&escrow, &[0x44u8; 32], &salt).unwrap_err()
        ),
        format!(
            "{:?}",
            seal_identity_escrow(&seed[..31], &key, &salt).unwrap_err()
        ),
        format!("{:?}", MlsClient::create(&keypair, "x", "2").unwrap_err()),
        format!(
            "{:?}",
            MlsClient::load(&saved[..saved.len() - 1]).unwrap_err()
        ),
        format!(
            "{:?}",
            MlsClient::load(&mutate(saved.clone(), 40, 0xff, None, &[])).err()
        ),
        format!(
            "{:?}",
            sign_device_certificate(&seed, "1", "2", &[1u8; 31], 0, 1).unwrap_err()
        ),
        format!("{:?}", recovery_key_parse("IIII").unwrap_err()),
    ];
    for e in &errors {
        for secret in [&seed[..], &key[..], private] {
            assert!(!contains_secret(e, secret), "{e}");
        }
        assert!(
            !e.contains("IIII"),
            "a typed recovery key is not echoed: {e}"
        );
    }
}

/// Whether the text holds the bytes as raw, hex, base64 or a Debug list of numbers.
fn contains_secret(text: &str, secret: &[u8]) -> bool {
    let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let list = format!("{:?}", secret);
    let numbers = list.trim_start_matches('[').trim_end_matches(']');
    let half = &secret[..secret.len() / 2];
    text.contains(&hex)
        || text.contains(&hex[..16])
        || text.contains(&b64(secret))
        || text.contains(&b64(half)[..8])
        || text.contains(numbers)
        || text.contains(
            &format!("{:?}", &secret[..8])
                .trim_end_matches(']')
                .to_owned(),
        )
        || json!(text).to_string().contains(&hex)
}
