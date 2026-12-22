#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The cost of `join` for a client that already holds 100 groups and 1,000 unused key packages:
//! a refused Welcome must be cheap to undo. A measurement, run in release:
//! `cargo test -p sn-mls --release --test join_cost -- --ignored --nocapture`.

mod common;

use common::*;
use std::time::Instant;

#[test]
#[ignore = "a measurement; run in release with --ignored --nocapture"]
fn join_cost_with_100_groups_and_1000_key_packages() {
    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);
    let dirs = [directory(&bob, &[&b])];
    let pins_json = pins(&[&bob]);
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    for _ in 0..100 {
        let group = a.client.create_group().unwrap();
        let out = add(&mut a, &group, &dirs, &pins_json, &mut [&mut b]);
        join(
            &mut b,
            out["welcome"].as_str().unwrap(),
            &roster(&a, &group),
            &both,
        );
    }
    let _ = b.client.new_key_packages(1000).unwrap();
    let state = b.client.save().unwrap().len();
    let mut joins = Vec::new();
    let mut refused = Vec::new();
    for _ in 0..20 {
        let group = a.client.create_group().unwrap();
        let out = add(&mut a, &group, &dirs, &pins_json, &mut [&mut b]);
        let welcome = unb64(out["welcome"].as_str().unwrap());
        let mut bad = welcome.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        let r = roster(&a, &group);
        let t = Instant::now();
        assert!(try_join(&mut b, &b64(&bad), &r, &both, NOW).is_err());
        refused.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        join(&mut b, &b64(&welcome), &r, &both);
        joins.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    joins.sort_by(f64::total_cmp);
    refused.sort_by(f64::total_cmp);
    println!(
        "saved state {} KiB; join p50 {:.3} ms max {:.3} ms; refused join p50 {:.3} ms max {:.3} ms",
        state / 1024,
        joins[10],
        joins[19],
        refused[10],
        refused[19]
    );
}
