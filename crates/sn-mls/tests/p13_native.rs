#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! PERFORMANCE P13 measured natively, as the reference for the browser runs:
//! `cargo test -p sn-mls --release --test p13_native -- --ignored --nocapture`.

mod common;
mod p13;

#[test]
#[ignore = "a measurement, run in release with --ignored --nocapture"]
fn p13_native() {
    let start = std::time::Instant::now();
    let clock = move || start.elapsed().as_secs_f64() * 1000.0;
    for samples in p13::run(&clock, 100) {
        println!("{}", samples.line());
    }
    for line in p13::max_group(&clock).lines() {
        println!("{line}");
    }
}
