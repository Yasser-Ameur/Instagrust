#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The escrow made with a salt drawn inside the crate (IdentityUpload's escrow and escrow_salt).

mod common;

use common::unb64;
use serde_json::Value;
use sn_mls::{
    new_identity_escrow, open_identity_escrow, recovery_key_generate, recovery_key_parse,
};

#[test]
fn new_identity_escrow_draws_its_salt() {
    let seed = [9u8; 32];
    let key = recovery_key_parse(&recovery_key_generate()).unwrap();
    let first: Value = serde_json::from_str(&new_identity_escrow(&seed, &key).unwrap()).unwrap();
    let second: Value = serde_json::from_str(&new_identity_escrow(&seed, &key).unwrap()).unwrap();
    assert_eq!(first.as_object().unwrap().len(), 2);
    let salt: [u8; 16] = unb64(first["escrow_salt"].as_str().unwrap())
        .try_into()
        .unwrap();
    let escrow = unb64(first["escrow"].as_str().unwrap());
    assert_eq!(escrow.len(), 48);
    assert_eq!(open_identity_escrow(&escrow, &key, &salt).unwrap(), seed);
    assert_ne!(first["escrow_salt"], second["escrow_salt"]);
    assert_ne!(first["escrow"], second["escrow"]);
    assert!(new_identity_escrow(&seed[..31], &key).is_err());
}
