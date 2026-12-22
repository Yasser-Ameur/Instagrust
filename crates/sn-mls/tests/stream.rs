#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! STREAM encryption of attachments and archives (DESIGN 4.10.9).

use sn_mls::MlsError;
use sn_mls::stream::{CHUNK, SALT, derive_key, open, random_key, seal};

const TAG: usize = 16;

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn stream_roundtrip() {
    assert_ne!(random_key(), random_key());
    for len in [
        0,
        1,
        100,
        CHUNK - 1,
        CHUNK,
        CHUNK + 1,
        2 * CHUNK,
        3 * CHUNK + 17,
    ] {
        let key = random_key();
        let plain = pattern(len);
        let sealed = seal(&key, &plain);
        let chunks = len.div_ceil(CHUNK).max(1);
        assert_eq!(sealed.len(), SALT + len + chunks * TAG, "len {len}");
        assert_eq!(open(&key, &sealed).unwrap(), plain, "len {len}");
    }
}

#[test]
fn stream_empty_and_one_chunk() {
    let key = random_key();
    let empty = seal(&key, b"");
    assert_eq!(
        empty.len(),
        SALT + TAG,
        "the salt and one empty final chunk"
    );
    assert_eq!(open(&key, &empty).unwrap(), b"");
    let key = random_key();
    let one = seal(&key, &pattern(CHUNK));
    assert_eq!(
        one.len(),
        SALT + CHUNK + TAG,
        "exactly one chunk, no empty chunk after it"
    );
    assert_eq!(open(&key, &one).unwrap(), pattern(CHUNK));
}

/// The cipher a stream's chunks are sealed under: the caller's key with the stream's salt.
fn chunk_cipher(key: &[u8; 32], sealed: &[u8]) -> aes_gcm::Aes256Gcm {
    use aes_gcm::aead::KeyInit as _;
    let subkey = derive_key(key, &sealed[..SALT], "sn stream v1");
    aes_gcm::Aes256Gcm::new(&subkey.into())
}

/// Builds a stream from the salt of `sealed` and the given sealed chunks.
fn with_salt(sealed: &[u8], chunks: &[&[u8]]) -> Vec<u8> {
    let mut out = sealed[..SALT].to_vec();
    for c in chunks {
        out.extend_from_slice(c);
    }
    out
}

#[test]
fn stream_nonce_layout() {
    // The salt first, then chunk i sealed under derive_key(key, salt, "sn stream v1") with
    // nonce [0; 7] || u32_be(i) || [last] and empty associated data.
    use aes_gcm::aead::Aead as _;
    let key = random_key();
    let plain = pattern(2 * CHUNK + 5);
    let sealed = seal(&key, &plain);
    let cipher = chunk_cipher(&key, &sealed);
    let mut offset = SALT;
    for (i, len) in [CHUNK, CHUNK, 5].into_iter().enumerate() {
        let mut nonce = [0u8; 12];
        nonce[7..11].copy_from_slice(&(i as u32).to_be_bytes());
        nonce[11] = u8::from(i == 2);
        let buf = cipher
            .encrypt(&nonce.into(), &plain[i * CHUNK..i * CHUNK + len])
            .unwrap();
        assert_eq!(&sealed[offset..offset + len + TAG], &buf[..], "chunk {i}");
        offset += len + TAG;
    }
    assert_eq!(offset, sealed.len());
}

#[test]
fn stream_tamper() {
    let key = random_key();
    let plain = pattern(3 * CHUNK + 100);
    let sealed = seal(&key, &plain);
    let body = CHUNK + TAG;
    let c = &sealed[SALT..];

    // Any flipped bit, in the salt or a chunk.
    for at in [
        0,
        15,
        SALT,
        SALT + CHUNK,
        SALT + body,
        SALT + body + 5,
        sealed.len() - 1,
    ] {
        let mut bad = sealed.clone();
        bad[at] ^= 0x01;
        assert!(
            matches!(open(&key, &bad), Err(MlsError::Crypto(_))),
            "flip at {at}"
        );
    }
    // Wrong key.
    assert!(open(&random_key(), &sealed).is_err());
    // Truncation anywhere: in the salt, inside a chunk, at a chunk boundary, the final chunk
    // dropped.
    for len in [
        0,
        1,
        SALT - 1,
        SALT,
        SALT + TAG - 1,
        SALT + TAG,
        SALT + body - 1,
        SALT + body,
        SALT + 2 * body,
        SALT + 3 * body,
        sealed.len() - 1,
    ] {
        assert!(open(&key, &sealed[..len]).is_err(), "truncated to {len}");
    }
    // The salt missing.
    assert!(open(&key, c).is_err());
    // Reordered chunks.
    assert!(
        open(
            &key,
            &with_salt(&sealed, &[&c[body..2 * body], &c[..body], &c[2 * body..]])
        )
        .is_err()
    );
    // A chunk dropped from the middle.
    assert!(open(&key, &with_salt(&sealed, &[&c[..body], &c[2 * body..]])).is_err());
    // A chunk appended after the final one.
    assert!(open(&key, &with_salt(&sealed, &[c, &c[..body]])).is_err());
}

#[test]
fn stream_chunk_from_another_stream_is_refused() {
    use aes_gcm::aead::Aead as _;
    let key = random_key();
    let a = seal(&key, &pattern(2 * CHUNK + 1));
    let body = CHUNK + TAG;
    let ca = &a[SALT..];
    // A chunk of another stream, under the same key or another one, is under another salt.
    for other_key in [key, random_key()] {
        let c = seal(&other_key, &vec![9u8; 2 * CHUNK + 1]);
        let cc = &c[SALT..];
        let mixed = with_salt(&a, &[&ca[..body], &cc[body..2 * body], &ca[2 * body..]]);
        assert!(open(&key, &mixed).is_err());
    }
    // A chunk sealed under this stream's key at the right index but flagged last, put in the
    // middle, fails on the last flag.
    let cipher = chunk_cipher(&key, &a);
    let mut nonce = [0u8; 12];
    nonce[10] = 1;
    nonce[11] = 1;
    let final_at_one = cipher.encrypt(&nonce.into(), &pattern(CHUNK)[..]).unwrap();
    let moved = with_salt(&a, &[&ca[..body], &final_at_one, &ca[2 * body..]]);
    assert!(open(&key, &moved).is_err());
}

#[test]
fn derive_key_is_hkdf_sha256() {
    let ikm = [0x0bu8; 22];
    let salt: Vec<u8> = (0x00..=0x0c).collect();
    let okm = derive_key(&ikm, &salt, "sn history v1");
    let again = derive_key(&ikm, &salt, "sn history v1");
    assert_eq!(okm, again);
    assert_ne!(okm, derive_key(&ikm, &salt, "sn backup v1"));
    assert_ne!(okm, derive_key(&ikm, b"", "sn history v1"));
    // Known answer computed with the hkdf crate over the same inputs.
    let hk = hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), &ikm);
    let mut expected = [0u8; 32];
    hk.expand(b"sn history v1", &mut expected).unwrap();
    assert_eq!(okm, expected);
    // RFC 5869 test case 3 (empty salt and info), first 32 bytes.
    let okm = derive_key(&ikm, b"", "");
    assert_eq!(
        okm[..],
        [
            0x8d, 0xa4, 0xe7, 0x75, 0xa5, 0x63, 0xc1, 0x8f, 0x71, 0x5f, 0x80, 0x2a, 0x06, 0x3c,
            0x5a, 0x31, 0xb8, 0xa1, 0x1f, 0x5c, 0x5e, 0xe1, 0x87, 0x9e, 0xc3, 0x45, 0x4e, 0x5f,
            0x3c, 0x73, 0x8d, 0x2d
        ]
    );
}

/// Two streams sealed under one key (an archive uploaded again after a network error, under a
/// key derived the same way) share no keystream: each stream draws its own salt, so the xor of
/// the ciphertexts is not the xor of the plaintexts at any alignment.
#[test]
fn two_sealers_on_one_key_do_not_share_a_keystream() {
    let key = derive_key(b"link secret", b"", "sn history v1");
    let p1 = pattern(2 * CHUNK + 9);
    let p2: Vec<u8> = p1.iter().map(|b| b ^ 0x5a).collect();
    let c1 = seal(&key, &p1);
    let c2 = seal(&key, &p2);
    for offset in [0, 16] {
        let leaks = (0..1024).all(|i| c1[offset + i] ^ c2[offset + i] == p1[i] ^ p2[i]);
        assert!(!leaks, "c1 xor c2 equals p1 xor p2 at offset {offset}");
    }
    assert_ne!(c1[..16], c2[..16], "each stream starts with its own salt");
    assert_eq!(open(&key, &c1).unwrap(), p1);
    assert_eq!(open(&key, &c2).unwrap(), p2);
}
