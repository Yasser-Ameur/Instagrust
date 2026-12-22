//! `sn_media::video::parse_ffprobe_json` reads the output of ffprobe on an uploaded file.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = sn_media::video::parse_ffprobe_json(data);
});
