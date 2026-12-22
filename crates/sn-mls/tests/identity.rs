#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The identity key, the recovery key and its escrow, device certificates, rotations and pins
//! (DESIGN 4.10.2).

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::{
    MlsError, generate_identity, generate_signature_keypair, open_identity_escrow,
    recovery_key_generate, recovery_key_parse, seal_identity_escrow, sign_device_certificate,
    sign_rotation, signature_public_key, update_pins, verify_device_certificate, verify_rotation,
};

const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[test]
fn generate_identity_shape() {
    let identity: Value = serde_json::from_str(&generate_identity().unwrap()).unwrap();
    let obj = identity.as_object().unwrap();
    assert_eq!(obj.len(), 2);
    assert_eq!(unb64(identity["seed"].as_str().unwrap()).len(), 32);
    assert_eq!(unb64(identity["public"].as_str().unwrap()).len(), 32);
    let other: Value = serde_json::from_str(&generate_identity().unwrap()).unwrap();
    assert_ne!(identity["seed"], other["seed"]);
}

#[test]
fn recovery_key_format() {
    let text = recovery_key_generate();
    assert_eq!(text.len(), 52);
    assert!(text.chars().all(|c| CROCKFORD.contains(c)), "{text}");
    let key = recovery_key_parse(&text).unwrap();
    assert_ne!(key, recovery_key_parse(&recovery_key_generate()).unwrap());

    // Spaces, hyphens and lower case are ignored.
    let grouped: Vec<String> = text
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8(c.to_vec()).unwrap().to_lowercase())
        .collect();
    assert_eq!(recovery_key_parse(&grouped.join(" ")).unwrap(), key);
    assert_eq!(recovery_key_parse(&grouped.join("-")).unwrap(), key);
    assert_eq!(
        recovery_key_parse(&format!("  {}  ", grouped.join(" - "))).unwrap(),
        key
    );

    // Every 256 bit value round trips, and the encoding is the big-endian number in 52 digits.
    assert_eq!(recovery_key_parse(&"0".repeat(52)).unwrap(), [0u8; 32]);
    assert_eq!(
        recovery_key_parse(&format!("1{}", "Z".repeat(51))).unwrap(),
        [0xFFu8; 32]
    );
    assert!(
        recovery_key_parse(&format!("2{}", "0".repeat(51))).is_err(),
        "2^256 and above"
    );
    let mut one = [0u8; 32];
    one[31] = 1;
    assert_eq!(
        recovery_key_parse(&format!("{}1", "0".repeat(51))).unwrap(),
        one
    );

    // Look-alike letters I, L, O and U are refused, as is anything outside the alphabet.
    for bad in ['I', 'L', 'O', 'U', 'i', 'l', 'o', 'u', '!', '_', '.', 'é'] {
        let mut s: Vec<char> = text.chars().collect();
        s[10] = bad;
        let s: String = s.into_iter().collect();
        assert!(
            matches!(recovery_key_parse(&s), Err(MlsError::Input(_))),
            "{bad}"
        );
    }
    // Wrong lengths.
    assert!(recovery_key_parse(&text[..51]).is_err());
    assert!(recovery_key_parse(&format!("{text}0")).is_err());
    assert!(recovery_key_parse("").is_err());
}

#[test]
fn escrow_roundtrip() {
    let identity: Value = serde_json::from_str(&generate_identity().unwrap()).unwrap();
    let seed = unb64(identity["seed"].as_str().unwrap());
    let key = recovery_key_parse(&recovery_key_generate()).unwrap();
    let salt = [7u8; 16];
    let escrow = seal_identity_escrow(&seed, &key, &salt).unwrap();
    assert_eq!(escrow.len(), 48, "ciphertext then tag, nonce not stored");
    assert_eq!(open_identity_escrow(&escrow, &key, &salt).unwrap(), seed);
}

#[test]
fn escrow_refuses_wrong_secrets_and_tampering() {
    let seed = [42u8; 32];
    let key = recovery_key_parse(&recovery_key_generate()).unwrap();
    let salt = [1u8; 16];
    let escrow = seal_identity_escrow(&seed, &key, &salt).unwrap();

    let other_key = recovery_key_parse(&recovery_key_generate()).unwrap();
    assert!(matches!(
        open_identity_escrow(&escrow, &other_key, &salt),
        Err(MlsError::Crypto(_))
    ));
    assert!(open_identity_escrow(&escrow, &key, &[2u8; 16]).is_err());
    for byte in 0..48 {
        for bit in [0, 7] {
            let mut flipped = escrow.clone();
            flipped[byte] ^= 1 << bit;
            assert!(
                open_identity_escrow(&flipped, &key, &salt).is_err(),
                "{byte}:{bit}"
            );
        }
    }
    assert!(open_identity_escrow(&escrow[..47], &key, &salt).is_err());
    let mut longer = escrow.clone();
    longer.push(0);
    assert!(open_identity_escrow(&longer, &key, &salt).is_err());
    // Only a 32 byte seed is sealed.
    assert!(matches!(
        seal_identity_escrow(&[0u8; 31], &key, &salt),
        Err(MlsError::Input(_))
    ));
    assert!(matches!(
        seal_identity_escrow(&[0u8; 33], &key, &salt),
        Err(MlsError::Input(_))
    ));
    // A fresh salt under the same key gives an unrelated ciphertext.
    let other_salt = seal_identity_escrow(&seed, &key, &[9u8; 16]).unwrap();
    assert_ne!(other_salt, escrow);
}

struct Cert {
    identity: Vec<u8>,
    seed: Vec<u8>,
    key: Vec<u8>,
    issued: i64,
    expires: i64,
    cert: Vec<u8>,
}

fn cert() -> Cert {
    let u = user(1);
    let key = signature_public_key(&generate_signature_keypair().unwrap()).unwrap();
    let issued = NOW - DAY;
    let expires = NOW + 13 * DAY;
    let cert = sign_device_certificate(&u.seed, "1", "11", &key, issued, expires).unwrap();
    Cert {
        identity: u.public,
        seed: u.seed,
        key,
        issued,
        expires,
        cert,
    }
}

#[test]
fn certificate_roundtrip() {
    let c = cert();
    assert_eq!(c.cert.len(), 64);
    assert!(verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    // Each bound field changes the result.
    assert!(!verify_device_certificate(
        &c.identity,
        "2",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "12",
        &c.key,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued - 1,
        c.expires,
        &c.cert,
        NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires + 1,
        &c.cert,
        NOW
    ));
    // The signed bytes are exactly certificate_message of DESIGN 4.2.12, checked with the
    // Ed25519 implementation the server uses.
    let mut message = b"sn-device-cert-v2".to_vec();
    message.extend_from_slice(&1i64.to_be_bytes());
    message.extend_from_slice(&11i64.to_be_bytes());
    message.extend_from_slice(&c.key);
    message.extend_from_slice(&c.issued.to_be_bytes());
    message.extend_from_slice(&c.expires.to_be_bytes());
    let vk =
        ed25519_dalek::VerifyingKey::from_bytes(&c.identity.clone().try_into().unwrap()).unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&c.cert.clone().try_into().unwrap());
    vk.verify_strict(&message, &sig).unwrap();
}

#[test]
fn certificate_expiry_checked() {
    let c = cert();
    let ok = |now| {
        verify_device_certificate(
            &c.identity,
            "1",
            "11",
            &c.key,
            c.issued,
            c.expires,
            &c.cert,
            now,
        )
    };
    assert!(ok(c.issued));
    assert!(ok(c.expires));
    assert!(!ok(c.issued - 1), "not yet valid");
    assert!(!ok(c.expires + 1), "expired");
    assert!(!ok(i64::MIN));
    assert!(!ok(i64::MAX));

    // A validity of exactly 14 days verifies; one millisecond more does not, even when signed.
    let fourteen = c.issued + 14 * DAY;
    let signed = sign_device_certificate(&c.seed, "1", "11", &c.key, c.issued, fourteen).unwrap();
    assert!(verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        fourteen,
        &signed,
        NOW
    ));
    let over = forge(&c.seed, c.issued, fourteen + 1, &c.key);
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        fourteen + 1,
        &over,
        NOW
    ));
    // Signing refuses what verification would refuse.
    assert!(matches!(
        sign_device_certificate(&c.seed, "1", "11", &c.key, c.issued, fourteen + 1),
        Err(MlsError::Input(_))
    ));
    assert!(sign_device_certificate(&c.seed, "1", "11", &c.key, c.issued, c.issued - 1).is_err());
    // Extreme times never overflow.
    let extreme = forge(&c.seed, i64::MIN, i64::MAX, &c.key);
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        i64::MIN,
        i64::MAX,
        &extreme,
        0
    ));
    let backwards = forge(&c.seed, i64::MAX, i64::MIN, &c.key);
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        i64::MAX,
        i64::MIN,
        &backwards,
        0
    ));
}

/// Signs certificate_message with ed25519-dalek directly, bypassing the signing checks.
fn forge(seed: &[u8], issued: i64, expires: i64, key: &[u8]) -> Vec<u8> {
    use ed25519_dalek::Signer as _;
    let mut message = b"sn-device-cert-v2".to_vec();
    message.extend_from_slice(&1i64.to_be_bytes());
    message.extend_from_slice(&11i64.to_be_bytes());
    message.extend_from_slice(key);
    message.extend_from_slice(&issued.to_be_bytes());
    message.extend_from_slice(&expires.to_be_bytes());
    let sk = ed25519_dalek::SigningKey::from_bytes(&seed.try_into().unwrap());
    sk.sign(&message).to_bytes().to_vec()
}

#[test]
fn certificate_attacks_verify_false() {
    let c = cert();
    let mallory = user(1);
    // Signed by another identity.
    let by_other =
        sign_device_certificate(&mallory.seed, "1", "11", &c.key, c.issued, c.expires).unwrap();
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &by_other,
        NOW
    ));
    // The device key swapped for another one under a valid certificate.
    let swapped = signature_public_key(&generate_signature_keypair().unwrap()).unwrap();
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &swapped,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    // Malformed keys and signatures.
    assert!(!verify_device_certificate(
        &c.identity[..31],
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key[..31],
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &c.cert[..63],
        NOW
    ));
    assert!(!verify_device_certificate(
        &[0u8; 32], "1", "11", &c.key, c.issued, c.expires, &c.cert, NOW
    ));
    assert!(!verify_device_certificate(
        &c.identity,
        "x",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &c.cert,
        NOW
    ));
    let mut flipped = c.cert.clone();
    flipped[5] ^= 1;
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &flipped,
        NOW
    ));
    // A non-canonical signature scalar (S + L) is refused by strict verification.
    let mut malleated = c.cert.clone();
    let l: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut carry = 0u16;
    for i in 0..32 {
        let sum = u16::from(malleated[32 + i]) + u16::from(l[i]) + carry;
        malleated[32 + i] = (sum & 0xff) as u8;
        carry = sum >> 8;
    }
    assert!(!verify_device_certificate(
        &c.identity,
        "1",
        "11",
        &c.key,
        c.issued,
        c.expires,
        &malleated,
        NOW
    ));
}

#[test]
fn rotation_roundtrip() {
    let old = user(1);
    let new = user(1);
    let signature = sign_rotation(&old.seed, "1", 2, &new.public).unwrap();
    assert_eq!(signature.len(), 64);
    assert!(verify_rotation(
        &old.public,
        "1",
        2,
        &new.public,
        &signature
    ));
    assert!(
        !verify_rotation(&old.public, "1", 3, &new.public, &signature),
        "wrong seq"
    );
    assert!(
        !verify_rotation(&old.public, "2", 2, &new.public, &signature),
        "wrong user"
    );
    assert!(
        !verify_rotation(&new.public, "1", 2, &new.public, &signature),
        "wrong old key"
    );
    let third = user(1);
    assert!(
        !verify_rotation(&old.public, "1", 2, &third.public, &signature),
        "other new key"
    );
    // Signed by the new key only.
    let by_new = sign_rotation(&new.seed, "1", 2, &new.public).unwrap();
    assert!(!verify_rotation(&old.public, "1", 2, &new.public, &by_new));
    // The signed bytes are exactly rotation_message of DESIGN 4.2.12.
    let mut message = b"sn-identity-rotation-v1".to_vec();
    message.extend_from_slice(&1i64.to_be_bytes());
    message.extend_from_slice(&2i64.to_be_bytes());
    message.extend_from_slice(&new.public);
    let vk =
        ed25519_dalek::VerifyingKey::from_bytes(&old.public.clone().try_into().unwrap()).unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&signature.clone().try_into().unwrap());
    vk.verify_strict(&message, &sig).unwrap();
}

fn dir(u: &User, seq: i64, prev: Option<&[u8]>, rotation: Option<&[u8]>, reset: bool) -> Value {
    json!({
        "user_id": u.id,
        "identity_key": b64(&u.public),
        "identity_seq": seq,
        "prev_identity_key": prev.map(b64),
        "rotation_signature": rotation.map(b64),
        "rotation_due": false,
        "identity_reset_at": if reset { json!("2027-01-01T00:00:00Z") } else { Value::Null },
        "devices": [],
    })
}

fn run_update(dirs: &[Value], pins_json: &str) -> Value {
    serde_json::from_str(&update_pins(&Value::Array(dirs.to_vec()).to_string(), pins_json).unwrap())
        .unwrap()
}

#[test]
fn update_pins_rules() {
    let old = user(7);
    let pins_json = pins(&[&old]);

    // Unchanged key: no change reported, pin kept.
    let out = run_update(&[dir(&old, 1, None, None, false)], &pins_json);
    assert_eq!(out["changed"], json!([]));
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&old.public), "seq": 1 })
    );

    // A valid rotation at seq + 1 replaces the pin without asking.
    let new = User {
        id: "7".into(),
        ..user(7)
    };
    let signature = sign_rotation(&old.seed, "7", 2, &new.public).unwrap();
    let out = run_update(
        &[dir(&new, 2, Some(&old.public), Some(&signature), false)],
        &pins_json,
    );
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&new.public), "seq": 2 })
    );
    assert_eq!(
        out["changed"],
        json!([{ "user_id": "7", "kind": "rotated" }])
    );

    // A reset is reported and the pin stays.
    let out = run_update(&[dir(&new, 2, None, None, true)], &pins_json);
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&old.public), "seq": 1 })
    );
    assert_eq!(out["changed"], json!([{ "user_id": "7", "kind": "reset" }]));

    // An unexplained change is reported and the pin stays.
    let out = run_update(&[dir(&new, 2, None, None, false)], &pins_json);
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&old.public), "seq": 1 })
    );
    assert_eq!(
        out["changed"],
        json!([{ "user_id": "7", "kind": "unexplained" }])
    );

    // A user seen for the first time is pinned as served (trust on first use).
    let first = user(8);
    let out = run_update(&[dir(&first, 1, None, None, false)], &pins_json);
    assert_eq!(
        out["pins"]["8"],
        json!({ "identity_key": b64(&first.public), "seq": 1 })
    );
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&old.public), "seq": 1 })
    );
    assert_eq!(out["changed"], json!([]));
}

#[test]
fn update_pins_refuses_bad_rotations() {
    let old = user(7);
    let new = User {
        id: "7".into(),
        ..user(7)
    };
    let pins_json = pins(&[&old]);
    let kept = json!({ "identity_key": b64(&old.public), "seq": 1 });
    let check = |d: Value| {
        let out = run_update(&[d], &pins_json);
        assert_eq!(out["pins"]["7"], kept, "{out}");
        assert_eq!(
            out["changed"],
            json!([{ "user_id": "7", "kind": "unexplained" }]),
            "{out}"
        );
    };
    let good = sign_rotation(&old.seed, "7", 2, &new.public).unwrap();
    // Wrong sequence: signed for 3, or the directory skips a rotation.
    let at3 = sign_rotation(&old.seed, "7", 3, &new.public).unwrap();
    check(dir(&new, 3, Some(&old.public), Some(&at3), false));
    check(dir(&new, 3, Some(&old.public), Some(&good), false));
    // A wrong previous key, even one that signed correctly.
    let other = user(7);
    let by_other = sign_rotation(&other.seed, "7", 2, &new.public).unwrap();
    check(dir(&new, 2, Some(&other.public), Some(&by_other), false));
    // Signed by the new key only, naming it as its own predecessor or the old key.
    let by_new = sign_rotation(&new.seed, "7", 2, &new.public).unwrap();
    check(dir(&new, 2, Some(&new.public), Some(&by_new), false));
    check(dir(&new, 2, Some(&old.public), Some(&by_new), false));
    // A seq that goes back or stays.
    check(dir(&new, 1, Some(&old.public), Some(&good), false));
    // Malformed signature bytes.
    check(dir(&new, 2, Some(&old.public), Some(&[0u8; 10]), false));
}

#[test]
fn update_pins_malformed_input_is_an_error() {
    let old = user(7);
    let pins_json = pins(&[&old]);
    for bad in ["", "{", "{}", "[{}]", "[1]", r#"[{"user_id":"7"}]"#] {
        assert!(update_pins(bad, &pins_json).is_err(), "{bad}");
    }
    let mut d = dir(&old, 1, None, None, false);
    d["identity_key"] = json!("not base64!");
    assert!(update_pins(&json!([d]).to_string(), &pins_json).is_err());
    let mut d = dir(&old, 1, None, None, false);
    d["identity_key"] = json!(b64(&[1u8; 31]));
    assert!(update_pins(&json!([d]).to_string(), &pins_json).is_err());
    for bad in [
        "",
        "[]",
        r#"{"7":{"identity_key":"AA==","seq":1}}"#,
        r#"{"7":1}"#,
    ] {
        assert!(
            update_pins(&json!([dir(&old, 1, None, None, false)]).to_string(), bad).is_err(),
            "{bad}"
        );
    }
}

/// Two different keys served for one user at one seq in one call, both with a valid rotation
/// signature from the pinned key (the honest device and a revoked one that kept the old seed):
/// neither is accepted silently and the pin stays.
#[test]
fn update_pins_two_keys_at_one_seq_are_unexplained() {
    let old = user(7);
    let honest = user(7);
    let revoked = user(7);
    let pins_json = pins(&[&old]);
    let sig_h = sign_rotation(&old.seed, "7", 2, &honest.public).unwrap();
    let sig_r = sign_rotation(&old.seed, "7", 2, &revoked.public).unwrap();
    let out = run_update(
        &[
            dir(&honest, 2, Some(&old.public), Some(&sig_h), false),
            dir(&revoked, 2, Some(&old.public), Some(&sig_r), false),
        ],
        &pins_json,
    );
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&old.public), "seq": 1 })
    );
    assert_eq!(
        out["changed"],
        json!([{ "user_id": "7", "kind": "unexplained" }])
    );
    // The same key twice is one entry.
    let out = run_update(
        &[
            dir(&honest, 2, Some(&old.public), Some(&sig_h), false),
            dir(&honest, 2, Some(&old.public), Some(&sig_h), false),
        ],
        &pins_json,
    );
    assert_eq!(out["pins"]["7"]["seq"], 2);
    // A user seen for the first time with two keys is not pinned.
    let out = run_update(
        &[
            dir(&honest, 1, None, None, false),
            dir(&revoked, 1, None, None, false),
        ],
        &pins(&[]),
    );
    assert!(out["pins"].get("7").is_none(), "{out}");
    assert_eq!(
        out["changed"],
        json!([{ "user_id": "7", "kind": "unexplained" }])
    );
}

/// The server cannot move a pin's seq without a signature: the same key served at another
/// seq changes nothing, so a genuine rotation signed at pinned seq + 1 is still recognised.
#[test]
fn update_pins_same_key_other_seq_changes_nothing() {
    let u = user(7);
    let pins_json = pins(&[&u]);
    let out = run_update(&[dir(&u, 5, None, None, false)], &pins_json);
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&u.public), "seq": 1 })
    );
    assert_eq!(out["changed"], json!([]));
    let after = out["pins"].to_string();
    // The input: then a genuine rotation signed at seq 2 is a rotation.
    let next = user(7);
    let sig = sign_rotation(&u.seed, "7", 2, &next.public).unwrap();
    let out = run_update(&[dir(&next, 2, Some(&u.public), Some(&sig), false)], &after);
    assert_eq!(
        out["changed"],
        json!([{ "user_id": "7", "kind": "rotated" }])
    );
    assert_eq!(
        out["pins"]["7"],
        json!({ "identity_key": b64(&next.public), "seq": 2 })
    );
}

/// A first seen identity whose seq is not in 1 ..= 2^32 is refused.
#[test]
fn update_pins_refuses_implausible_seq() {
    let u = user(7);
    for seq in [0i64, -1, (1i64 << 32) + 1, i64::MAX] {
        let r = update_pins(&json!([dir(&u, seq, None, None, false)]).to_string(), "{}");
        assert!(matches!(r, Err(MlsError::Untrusted(_))), "{seq}: {r:?}");
    }
    let out = run_update(&[dir(&u, 1i64 << 32, None, None, false)], "{}");
    assert_eq!(out["pins"]["7"]["seq"], 1i64 << 32);
    // The same bound holds for a known key's seq.
    let r = update_pins(
        &json!([dir(&u, (1i64 << 32) + 1, None, None, false)]).to_string(),
        &pins(&[&u]),
    );
    assert!(matches!(r, Err(MlsError::Untrusted(_))), "{r:?}");
}
