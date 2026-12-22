//! `sn_chat::mls_header` reads the header of every stored envelope the server cannot decrypt:
//! any bytes must give a header or an error, never a panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = sn_chat::mls_header::parse(data);
    let _ = sn_chat::mls_header::wire_format(data);
});
