#![cfg(target_arch = "wasm32")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! PERFORMANCE P13 in a headless browser, through `npm --prefix web run bench:mls`.

mod common;
mod p13;

use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance)]
    fn now() -> f64;
    #[wasm_bindgen(thread_local_v2, js_namespace = navigator, js_name = userAgent)]
    static USER_AGENT: String;
    /// The page's console, which the drivers and the runner's output both read.
    #[wasm_bindgen(js_namespace = console)]
    fn log(line: &str);
}

#[wasm_bindgen_test]
fn p13_browser() {
    let agent = USER_AGENT.with(Clone::clone);
    log(&format!("P13 in {agent}"));
    for samples in p13::run(&now, 100) {
        log(&samples.line());
    }
    for line in p13::max_group(&now).lines() {
        log(&line);
    }
    stream_memory();
}

/// The module's linear memory, which only grows: what a tab holds for sn-mls.
fn wasm_memory_mib() -> f64 {
    (core::arch::wasm32::memory_size::<0>() * 65_536) as f64 / (1 << 20) as f64
}

/// 100 MiB through the chunked interface, then the same through the whole buffer functions, with
/// the linear memory after each.
fn stream_memory() {
    use sn_mls::stream::{CHUNK, StreamOpener, StreamSealer, open, random_key, seal};
    let before = wasm_memory_mib();
    let key = random_key();
    let mut sealer = StreamSealer::new(key);
    let mut opener = StreamOpener::new(key);
    let piece = vec![0x5au8; CHUNK];
    let start = now();
    let mut opened = 0;
    for _ in 0..(100 * 16) - 1 {
        let sealed = sealer.update(&piece).unwrap();
        opened += opener.update(&sealed).unwrap().len();
    }
    let sealed = sealer.finish(&piece).unwrap();
    opened += opener.update(&sealed).unwrap().len();
    opened += opener.finish(&[]).unwrap().len();
    assert_eq!(opened, 100 << 20);
    let chunked_ms = now() - start;
    let after_chunked = wasm_memory_mib();
    log(&format!(
        "stream 100 MiB chunked (seal and open): {chunked_ms:.0} ms, wasm memory {before:.1} -> {after_chunked:.1} MiB"
    ));
    let key = random_key();
    let plain = vec![0x5au8; 100 << 20];
    let start = now();
    let sealed = seal(&key, &plain);
    drop(plain);
    let back = open(&key, &sealed).unwrap();
    assert_eq!(back.len(), 100 << 20);
    drop((sealed, back));
    let whole_ms = now() - start;
    log(&format!(
        "stream 100 MiB whole buffers (seal and open): {whole_ms:.0} ms, wasm memory {after_chunked:.1} -> {:.1} MiB",
        wasm_memory_mib()
    ));
}
