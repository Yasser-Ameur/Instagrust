#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Saved states changed after the digest and given a recomputed digest, as someone who can
//! write the local store could make them: every one is refused with an error or loads and
//! works, and none makes the client panic (a trap in WebAssembly), except the one debug-only
//! assertion inside OpenMLS named below.

mod common;

use common::*;
use sha2::{Digest as _, Sha256};
use sn_mls::MlsClient;

#[test]
fn crafted_states_with_a_valid_digest() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let group = a.client.create_group().unwrap();
    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins(&[&bob]),
        &mut [&mut b],
    );
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    join(
        &mut b,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &group),
        &both,
    );
    let message = send(&mut a, &group, b"probe");
    let saved = b.client.save().unwrap();
    let body_len = saved.len() - 32;
    let cases: usize = std::env::var("SN_MLS_CRAFTED_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    // Where each panic happened, to name it in the failure.
    let places = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    let seen = places.clone();
    std::panic::set_hook(Box::new(move |info| {
        let place = info
            .location()
            .map(|l| {
                format!(
                    "{}:{}: {}",
                    l.file(),
                    l.line(),
                    info.payload_as_str().unwrap_or("")
                )
            })
            .unwrap_or_default();
        if let Ok(mut set) = seen.lock() {
            set.insert(place);
        }
    }));
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let (mut panics, mut refused, mut loaded) = (0, 0, 0);
    for _ in 0..cases {
        let mut body = saved[..body_len].to_vec();
        // A JSON-preserving change is the dangerous kind: swap one digit for another.
        let at = (next() as usize) % body.len();
        let old = body[at];
        body[at] = if old.is_ascii_digit() {
            b'0' + ((old - b'0' + 1 + (next() % 9) as u8) % 10)
        } else {
            old ^ (1 << (next() % 8))
        };
        let digest = Sha256::digest(&body);
        body.extend_from_slice(&digest);
        let group = group.clone();
        let message = message.clone();
        let r = std::panic::catch_unwind(move || match MlsClient::load(&body) {
            Err(_) => false,
            Ok(mut c) => {
                let _ = c.epoch(&group);
                let _ = c.members(&group);
                let _ = c.recv(&message);
                let _ = c.encrypt(&group, b"x");
                true
            }
        });
        match r {
            Err(_) => panics += 1,
            Ok(false) => refused += 1,
            Ok(true) => loaded += 1,
        }
    }
    let _ = std::panic::take_hook();
    println!(
        "crafted states: {cases}, refused at load {refused}, loaded {loaded}, panicked {panics}"
    );
    // One panic stays reachable in debug builds only (about 1 in 1,000 states once the client
    // is driven after load; release builds never): a stored tree that decodes to size 0
    // trips `debug_assert!(size > 0)` in openmls-0.9.2/src/binary_tree/array_representation/
    // treemath.rs:317, beyond the storage boundary. Release builds, which ship to browsers, do
    // not compile that assertion.
    let places = places.lock().unwrap();
    let unexpected: Vec<&String> = places
        .iter()
        .filter(|p| !(cfg!(debug_assertions) && p.contains("treemath.rs:317")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "{panics} of {cases} crafted states panicked, at {unexpected:?}"
    );
}
