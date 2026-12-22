#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The chunked STREAM interface: the same bytes as the whole buffer functions, fed in any
//! pieces, holding at most about two chunks.

use sn_mls::MlsError;
use sn_mls::stream::{CHUNK, SALT, StreamOpener, StreamSealer, open, random_key, seal};

const TAG: usize = 16;

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Seals `plain` through the sealer in pieces of `piece` bytes.
fn seal_chunked(key: [u8; 32], plain: &[u8], piece: usize) -> Vec<u8> {
    let mut sealer = StreamSealer::new(key);
    let mut out = Vec::new();
    let mut pieces = plain.chunks(piece.max(1));
    let last = pieces.next_back().unwrap_or(&[]);
    for p in pieces {
        out.extend(sealer.update(p).unwrap());
    }
    out.extend(sealer.finish(last).unwrap());
    out
}

fn open_chunked(key: [u8; 32], sealed: &[u8], piece: usize) -> Result<Vec<u8>, MlsError> {
    let mut opener = StreamOpener::new(key);
    let mut out = Vec::new();
    for p in sealed.chunks(piece.max(1)) {
        out.extend(opener.update(p)?);
    }
    out.extend(opener.finish(&[])?);
    Ok(out)
}

#[test]
fn chunked_and_whole_buffer_interoperate() {
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK, 10 << 20] {
        let plain = pattern(len);
        for piece in [1000, CHUNK, CHUNK + TAG, 3 * CHUNK + 7] {
            if len > 4 * CHUNK && piece < CHUNK {
                continue;
            }
            let key = random_key();
            let chunked = seal_chunked(key, &plain, piece);
            assert_eq!(
                open(&key, &chunked).unwrap(),
                plain,
                "len {len} piece {piece}"
            );
            assert_eq!(
                open_chunked(key, &chunked, piece).unwrap(),
                plain,
                "len {len} piece {piece}"
            );
            let key = random_key();
            let whole = seal(&key, &plain);
            assert_eq!(whole.len(), chunked.len());
            assert_eq!(
                open_chunked(key, &whole, piece).unwrap(),
                plain,
                "len {len} piece {piece}"
            );
        }
    }
    // The same key and input give the same bytes in both forms: one stream, two interfaces.
    let key = random_key();
    let plain = pattern(2 * CHUNK + 3);
    let chunked = seal_chunked(key, &plain, 777);
    let mut opener = StreamOpener::new(key);
    let mut back = opener.update(&chunked).unwrap();
    back.extend(opener.finish(&[]).unwrap());
    assert_eq!(back, plain);
}

#[test]
fn chunked_opener_detects_tampering() {
    let key = random_key();
    let plain = pattern(3 * CHUNK + 100);
    let sealed = seal_chunked(key, &plain, CHUNK);
    let body = CHUNK + TAG;
    let (salt, c) = sealed.split_at(SALT);
    let fails = |bytes: &[u8]| open_chunked(key, bytes, 4096).is_err();
    let join = |parts: &[&[u8]]| {
        let mut out = salt.to_vec();
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    };
    // Truncation in the salt, at a boundary, inside a chunk, and the final chunk dropped.
    for len in [
        0,
        SALT - 1,
        SALT,
        SALT + TAG - 1,
        SALT + body,
        SALT + body + 1,
        SALT + 2 * body,
        SALT + 3 * body,
        sealed.len() - 1,
    ] {
        assert!(fails(&sealed[..len]), "truncated to {len}");
    }
    // The salt missing.
    assert!(fails(c));
    // Reordered chunks.
    assert!(fails(&join(&[
        &c[body..2 * body],
        &c[..body],
        &c[2 * body..]
    ])));
    // The final chunk duplicated.
    assert!(fails(&join(&[c, &c[3 * body..]])));
    // A flipped bit in the salt and in a chunk.
    for at in [3, SALT + body + 3] {
        let mut flipped = sealed.clone();
        flipped[at] ^= 1;
        assert!(fails(&flipped), "flip at {at}");
    }
}

/// A stream whose sealer never ran `finish` has no final chunk, and the opener says so.
#[test]
fn finish_never_called_is_detected() {
    let key = random_key();
    let mut sealer = StreamSealer::new(key);
    let mut partial = sealer.update(&pattern(3 * CHUNK + 5)).unwrap();
    drop(sealer);
    assert_eq!(
        partial.len(),
        SALT + 3 * (CHUNK + TAG),
        "only whole chunks leave before finish"
    );
    assert!(open_chunked(key, &partial, CHUNK).is_err());
    assert!(open(&key, &partial).is_err());
    partial.clear();
    // An opener refuses further use after a failure.
    let mut opener = StreamOpener::new(key);
    assert!(opener.update(&[0u8; SALT + 2 * (CHUNK + TAG)]).is_err());
    assert!(opener.update(&[0u8; 10]).is_err());
}
