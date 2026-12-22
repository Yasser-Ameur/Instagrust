#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! THREAT-MODEL section 9 `max_group_build`: 64 users x 8 devices built in commits of at most 64
//! adds, every commit and Welcome under the 512 KiB caps of DESIGN 4.10.4.

mod common;
mod p13;

#[test]
fn max_group_build() {
    let start = std::time::Instant::now();
    let clock = move || start.elapsed().as_secs_f64() * 1000.0;
    let g = p13::max_group(&clock);
    for line in g.lines() {
        println!("{line}");
    }
    assert_eq!(g.leaves, 512);
    assert!(g.largest_commit < 512 * 1024, "{}", g.largest_commit);
    assert!(g.largest_welcome < 512 * 1024, "{}", g.largest_welcome);
}
