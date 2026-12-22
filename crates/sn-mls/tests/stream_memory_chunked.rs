#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Memory of the chunked STREAM interface. This file holds only these tests, because peak memory
//! is per process; run one at a time.

use sn_mls::stream::{CHUNK, StreamOpener, StreamSealer, random_key};

/// Peak resident memory of this process in bytes, from the operating system.
fn peak_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
        let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kib * 1024)
    }
    #[cfg(windows)]
    {
        let pid = std::process::id();
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid}).PeakWorkingSet64"),
            ])
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()?.trim().parse().ok()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// A stream of `mib` MiB made chunk by chunk, sealed, opened and checked as it goes: the
/// process never holds more than a few chunks.
fn chunked_stream_stays_small(mib: usize) {
    const MIB: usize = 1 << 20;
    let Some(before) = peak_memory() else {
        println!("SKIPPED chunked stream memory: no peak memory reading here");
        return;
    };
    let key = random_key();
    let mut sealer = StreamSealer::new(key);
    let mut opener = StreamOpener::new(key);
    let piece = vec![0x5au8; CHUNK];
    let mut opened = 0usize;
    for _ in 0..(mib * MIB / CHUNK) - 1 {
        let sealed = sealer.update(&piece).unwrap();
        let plain = opener.update(&sealed).unwrap();
        assert!(plain.iter().step_by(509).all(|b| *b == 0x5a));
        opened += plain.len();
    }
    let sealed = sealer.finish(&piece).unwrap();
    opened += opener.update(&sealed).unwrap().len();
    opened += opener.finish(&[]).unwrap().len();
    assert_eq!(opened, mib * MIB);
    let grown = peak_memory().unwrap().saturating_sub(before) as usize;
    println!(
        "chunked stream {mib} MiB: peak grew by {} KiB",
        grown / 1024
    );
    assert!(grown < 4 * MIB, "peak grew by {} KiB", grown / 1024);
}

#[test]
fn chunked_stream_of_64_mib_stays_small() {
    chunked_stream_stays_small(64);
}

/// The same at 1 GiB, the archive and backup size DESIGN allows. About four minutes in a debug
/// build, so it runs on request:
/// `cargo test -p sn-mls --release --test stream_memory_chunked -- --ignored --nocapture`.
#[test]
#[ignore = "1 GiB of AES-GCM; run in release with --ignored"]
fn chunked_stream_of_1_gib_stays_small() {
    chunked_stream_stays_small(1024);
}
