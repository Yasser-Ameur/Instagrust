//! `sn_devices::parse_key_package_head` reads the key packages a client uploads.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = sn_devices::parse_key_package_head(data);
});
