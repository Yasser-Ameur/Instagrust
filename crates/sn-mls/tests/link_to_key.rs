#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The link archive sealed to the public key of the new device (DESIGN 4.10.9, Revision 65): what a photograph of the code and the stored record together open, and what the
//! context binds.

use serde_json::{Value, json};
use sn_mls::MlsError;
use sn_mls::archive::{
    LinkContext, LinkKeyContext, backup_key_from_recovery, new_backup_salt, new_link_keys,
    open_backup, open_link_with, seal_backup, seal_link_to, sign_link_key, verify_link_key,
};
use sn_mls::{
    generate_signature_keypair, recovery_key_generate, recovery_key_parse, signature_public_key,
};

const SEED: [u8; 32] = [0x5A; 32];

fn pins() -> String {
    json!({"2": {"identity_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "seq": 1}})
        .to_string()
}

fn lines() -> Vec<String> {
    vec![
        json!({"conversation_id": "7", "seq": 1, "body": {"text": "one"}}).to_string(),
        json!({"conversation_id": "7", "seq": 2, "body": {"text": "two"}}).to_string(),
    ]
}

fn ctx<'a>() -> LinkContext<'a> {
    LinkContext {
        target_device: "1001",
        source_device: "1002",
        origin: "https://app.example",
    }
}

#[test]
fn a_link_archive_opens_with_the_private_key_of_the_device_it_was_sealed_to() {
    let (private, public) = new_link_keys().unwrap();
    assert_eq!(public.len(), 32);
    let sealed = seal_link_to(&public, &ctx(), &SEED, 3, &pins(), &lines()).unwrap();
    let opened = open_link_with(&private, &ctx(), &sealed).unwrap();
    assert_eq!(opened.identity_seed, SEED.to_vec());
    assert_eq!(opened.identity_seq, 3);
    assert_eq!(opened.messages, lines());
    let again = seal_link_to(&public, &ctx(), &SEED, 3, &pins(), &lines()).unwrap();
    assert_ne!(sealed, again, "every seal draws its own content key");
}

/// The attack: the record and everything a photograph of the code holds, which is now the
/// public key, the device ids and the origin. None of it opens the archive.
#[test]
fn the_record_and_the_public_code_open_nothing() {
    let (_private, public) = new_link_keys().unwrap();
    let sealed = seal_link_to(&public, &ctx(), &SEED, 3, &pins(), &lines()).unwrap();
    // The public key is no private key, and neither is any other key a reader can name.
    assert!(open_link_with(&public, &ctx(), &sealed).is_err());
    assert!(open_link_with(&[0u8; 32], &ctx(), &sealed).is_err());
    let (other_private, _) = new_link_keys().unwrap();
    assert!(open_link_with(&other_private, &ctx(), &sealed).is_err());
    // The seed is nowhere in the bytes the server keeps.
    assert!(!sealed.windows(32).any(|w| w == SEED));
}

#[test]
fn a_tampered_link_archive_is_refused_wherever_it_is_changed() {
    let (private, public) = new_link_keys().unwrap();
    let sealed = seal_link_to(&public, &ctx(), &SEED, 3, &pins(), &lines()).unwrap();
    for at in [0, 1, 3, 20, 40, 60, 100, sealed.len() / 2, sealed.len() - 1] {
        let mut bad = sealed.clone();
        bad[at] ^= 1;
        assert!(open_link_with(&private, &ctx(), &bad).is_err(), "byte {at}");
    }
    assert!(open_link_with(&private, &ctx(), &sealed[..sealed.len() - 1]).is_err());
    assert!(open_link_with(&private, &ctx(), &sealed[..30]).is_err());
    assert!(open_link_with(&private, &ctx(), &[]).is_err());
}

#[test]
fn the_context_is_bound_to_both_device_ids_and_the_origin() {
    let (private, public) = new_link_keys().unwrap();
    let sealed = seal_link_to(&public, &ctx(), &SEED, 3, &pins(), &lines()).unwrap();
    let other_target = LinkContext {
        target_device: "1003",
        ..ctx()
    };
    let other_source = LinkContext {
        source_device: "1003",
        ..ctx()
    };
    let other_origin = LinkContext {
        origin: "https://evil.example",
        ..ctx()
    };
    for wrong in [other_target, other_source, other_origin] {
        assert!(open_link_with(&private, &wrong, &sealed).is_err());
    }
    // The fields do not run into each other: moving a character between two is a new context.
    let moved_a = LinkContext {
        target_device: "100",
        source_device: "11002",
        origin: "https://app.example",
    };
    assert!(open_link_with(&private, &moved_a, &sealed).is_err());
    assert!(open_link_with(&private, &ctx(), &sealed).is_ok());
}

#[test]
fn an_archive_of_the_old_symmetric_format_is_not_opened_as_one_sealed_to_a_key() {
    let (private, _) = new_link_keys().unwrap();
    let key = sn_mls::stream::random_key();
    let old = sn_mls::archive::seal_link(&key, &SEED, 3, &pins(), &lines()).unwrap();
    let err = open_link_with(&private, &ctx(), &old).unwrap_err();
    assert!(matches!(err, MlsError::Codec(_)), "{err:?}");
}

#[test]
fn a_bad_public_key_or_context_is_refused_before_anything_is_sealed() {
    let (_, public) = new_link_keys().unwrap();
    assert!(seal_link_to(&public[..31], &ctx(), &SEED, 3, &pins(), &lines()).is_err());
    let empty = LinkContext {
        origin: "",
        ..ctx()
    };
    assert!(seal_link_to(&public, &empty, &SEED, 3, &pins(), &lines()).is_err());
    let long = "9".repeat(300);
    let too_long = LinkContext {
        target_device: &long,
        ..ctx()
    };
    assert!(seal_link_to(&public, &too_long, &SEED, 3, &pins(), &lines()).is_err());
}

/// The key a backup device keeps is not the recovery key, differs from it, and a backup sealed
/// under it opens with the key derived again from the recovery key.
#[test]
fn a_backup_key_derived_from_the_recovery_key_seals_and_restores() {
    let recovery = recovery_key_parse(&recovery_key_generate()).unwrap();
    let kept = backup_key_from_recovery(&recovery);
    assert_ne!(kept, recovery);
    assert_eq!(kept, backup_key_from_recovery(&recovery));
    let other = recovery_key_parse(&recovery_key_generate()).unwrap();
    assert_ne!(kept, backup_key_from_recovery(&other));

    let salt = new_backup_salt().unwrap();
    let sealed = seal_backup(&kept, &salt, &pins(), &lines()).unwrap();
    // Restore: the person types the recovery key and the same key is derived.
    let opened = open_backup(&backup_key_from_recovery(&recovery), &salt, &sealed).unwrap();
    assert_eq!(opened.messages, lines());
    let pins_back: Value = serde_json::from_str(&opened.pins_json).unwrap();
    assert!(pins_back.get("2").is_some());
    // The recovery key itself is no backup key, and the backup holds neither key.
    assert!(open_backup(&recovery, &salt, &sealed).is_err());
    assert!(!sealed.windows(32).any(|w| w == kept || w == recovery));
}

fn key_ctx<'a>() -> LinkKeyContext<'a> {
    LinkKeyContext {
        device: "1001",
        origin: "https://app.example",
        expires_at_ms: 1_800_000_600_000,
    }
}

/// The public key in the code is signed by the device key the server lists for the
/// new device. The signature is checked under that key, and moves with neither the key it signs,
/// nor the device id, nor the origin.
#[test]
fn the_link_public_key_is_signed_by_the_device_key_and_checked_under_it() {
    let pair = generate_signature_keypair().unwrap();
    let device_key = signature_public_key(&pair).unwrap();
    let (_private, public) = new_link_keys().unwrap();
    let signature = sign_link_key(&pair, &key_ctx(), &public).unwrap();
    assert_eq!(signature.len(), 64);
    assert!(verify_link_key(
        &device_key,
        &key_ctx(),
        &public,
        &signature
    ));
    // Ed25519 is deterministic: the same signer, context and key give the same bytes.
    assert_eq!(
        signature,
        sign_link_key(&pair, &key_ctx(), &public).unwrap()
    );

    // Another public key, as an actor who altered the code would put there.
    let (_other_private, other_public) = new_link_keys().unwrap();
    assert!(!verify_link_key(
        &device_key,
        &key_ctx(),
        &other_public,
        &signature
    ));
    // Another device id, or another origin.
    let other_device = LinkKeyContext {
        device: "1002",
        ..key_ctx()
    };
    assert!(!verify_link_key(
        &device_key,
        &other_device,
        &public,
        &signature
    ));
    let other_origin = LinkKeyContext {
        origin: "https://evil.example",
        ..key_ctx()
    };
    assert!(!verify_link_key(
        &device_key,
        &other_origin,
        &public,
        &signature
    ));
    // Another expiry: the signature of one code serves no other.
    let other_expiry = LinkKeyContext {
        expires_at_ms: 1_800_000_600_001,
        ..key_ctx()
    };
    assert!(!verify_link_key(
        &device_key,
        &other_expiry,
        &public,
        &signature
    ));
    // Another device's key, such as the key the server lists for somebody else.
    let stranger = signature_public_key(&generate_signature_keypair().unwrap()).unwrap();
    assert!(!verify_link_key(&stranger, &key_ctx(), &public, &signature));
}

#[test]
fn a_link_key_signature_is_refused_when_it_is_changed_or_malformed() {
    let pair = generate_signature_keypair().unwrap();
    let device_key = signature_public_key(&pair).unwrap();
    let (_private, public) = new_link_keys().unwrap();
    let signature = sign_link_key(&pair, &key_ctx(), &public).unwrap();
    for at in [0, 1, 31, 32, 63] {
        let mut bad = signature.clone();
        bad[at] ^= 1;
        assert!(
            !verify_link_key(&device_key, &key_ctx(), &public, &bad),
            "byte {at}"
        );
    }
    for bad in [&signature[..63], &[][..], &[0u8; 64][..]] {
        assert!(!verify_link_key(&device_key, &key_ctx(), &public, bad));
    }
    // Keys of the wrong length are refused on both sides, and nothing panics.
    assert!(!verify_link_key(
        &device_key[..31],
        &key_ctx(),
        &public,
        &signature
    ));
    assert!(!verify_link_key(
        &device_key,
        &key_ctx(),
        &public[..31],
        &signature
    ));
    assert!(sign_link_key(&pair, &key_ctx(), &public[..31]).is_err());
    assert!(sign_link_key(&pair[..63], &key_ctx(), &public).is_err());
    // A key pair whose halves do not match is no signer.
    let mut crooked = pair.clone();
    crooked[40] ^= 1;
    assert!(sign_link_key(&crooked, &key_ctx(), &public).is_err());
    // An empty or over long context field is refused as the sealing context is.
    let empty = LinkKeyContext {
        device: "",
        ..key_ctx()
    };
    assert!(sign_link_key(&pair, &empty, &public).is_err());
    assert!(!verify_link_key(&device_key, &empty, &public, &signature));
}

/// The signature is no certificate: a link key signature does not verify as anything else the
/// device key signs, and the message is domain separated from the certificate and rotation ones.
#[test]
fn a_link_key_signature_is_not_a_certificate_a_rotation_or_an_mls_signature() {
    let pair = generate_signature_keypair().unwrap();
    let device_key = signature_public_key(&pair).unwrap();
    let (_private, public) = new_link_keys().unwrap();
    let signature = sign_link_key(&pair, &key_ctx(), &public).unwrap();
    let now = 1_800_000_000_000_i64;
    assert!(!sn_mls::verify_device_certificate(
        &device_key,
        "7",
        "1001",
        &public,
        now,
        now + 1000,
        &signature,
        now
    ));
    // The label is its own: not a certificate, a rotation or an MLS SignWithLabel message, which
    // all start with other bytes, so the device key (the MLS leaf key) signs this for nothing else.
    let message_start = b"sn link code v1";
    assert!(!message_start.starts_with(b"MLS 1.0"));
    assert!(!message_start.starts_with(b"sn-device-cert-v2"));
    assert!(!message_start.starts_with(b"sn-identity-rotation-v1"));
}
