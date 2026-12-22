//! The image path reads EXIF and every other chunk of an uploaded file before it re-encodes
//! it: any bytes in a file must end as a result or a refusal, never a panic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sn_media::worker::{ImageRequest, process_image};

fuzz_target!(|data: &[u8]| {
    let dir = std::env::temp_dir().join(format!("sn-fuzz-exif-{}", std::process::id()));
    let out = dir.join("out");
    if std::fs::create_dir_all(&out).is_err() {
        return;
    }
    let input = dir.join("input.bin");
    if std::fs::write(&input, data).is_err() {
        return;
    }
    let request = ImageRequest {
        input,
        out_dir: out,
        max_pixels: 16_000_000,
        max_input_bytes: 1 << 24,
        widths: vec![1080, 640, 320],
        jpeg_quality: 82,
        max_memory_bytes: 1 << 30,
    };
    let _ = process_image(&request);
});
