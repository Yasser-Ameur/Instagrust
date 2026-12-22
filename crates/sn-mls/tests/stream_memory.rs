#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Memory of STREAM encryption for a large attachment.

use sn_mls::stream::{open, random_key, seal};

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

/// seal and open work chunk by chunk into one preallocated output: for a 100 MiB stream the
/// process never holds more than the input and the output, plus a few MiB. This file holds
/// only this test, because peak memory is per process.
#[test]
fn stream_memory_is_bounded() {
    const MIB: usize = 1 << 20;
    let len = 100 * MIB;
    let key = random_key();
    let Some(before) = peak_memory() else {
        println!("SKIPPED stream_memory_is_bounded: no peak memory reading on this platform");
        return;
    };
    let plain = vec![0x5au8; len];
    let sealed = seal(&key, &plain);
    drop(plain);
    let opened = open(&key, &sealed).unwrap();
    assert_eq!(opened.len(), len);
    assert!(opened.iter().step_by(4093).all(|b| *b == 0x5a));
    drop(opened);
    let after = peak_memory().unwrap();
    let grown = after.saturating_sub(before) as usize;
    println!("stream 100 MiB: peak grew by {} MiB", grown / MIB);
    // Input plus output is 200 MiB; a copy of the whole stream would add 100 MiB.
    assert!(
        grown < len * 2 + 24 * MIB,
        "peak grew by {} MiB",
        grown / MIB
    );
}
