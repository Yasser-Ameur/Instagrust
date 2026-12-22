#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! `worker::process_image` in process, on the fixtures of `fixtures/images` (DESIGN 4.9.3).

mod common;

use std::time::{Duration, Instant};

use common::{image_fixture, image_request, job_with_input, jpeg_markers};
use image::{GenericImageView, ImageDecoder};
use sn_media::worker::{FailCode, ImageResult, process_image};

fn process(
    label: &str,
    fixture: &str,
) -> (Result<ImageResult, (FailCode, String)>, std::path::PathBuf) {
    let (input, out) = job_with_input(label, &image_fixture(fixture));
    (process_image(&image_request(&input, &out)), out)
}

fn code(result: Result<ImageResult, (FailCode, String)>) -> FailCode {
    match result {
        Ok(r) => panic!("expected a failure, got {r:?}"),
        Err((code, _)) => code,
    }
}

#[test]
fn process_image_widths() {
    let (result, out) = process("widths", "landscape.jpg");
    let result = result.unwrap();
    assert_eq!((result.width, result.height), (1200, 800));
    let shape: Vec<_> = result
        .outputs
        .iter()
        .map(|o| (o.name.as_str(), o.file.as_str(), o.width, o.height))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("img_1080", "img_1080.jpg", 1080, 720),
            ("img_640", "img_640.jpg", 640, 427),
            ("img_320", "img_320.jpg", 320, 213),
        ]
    );
    for o in &result.outputs {
        let path = out.join(&o.file);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), o.byte_size);
        let decoded = image::open(&path).unwrap();
        assert_eq!(decoded.dimensions(), (o.width, o.height));
    }
}

#[test]
fn no_upscale() {
    let (result, out) = process("no-upscale", "small.png");
    let result = result.unwrap();
    assert_eq!((result.width, result.height), (160, 120));
    assert_eq!(result.outputs.len(), 3, "one rendition per requested width");
    for o in &result.outputs {
        assert_eq!((o.width, o.height), (160, 120), "{} was upscaled", o.name);
        assert_eq!(
            image::open(out.join(&o.file)).unwrap().dimensions(),
            (160, 120)
        );
    }
}

#[test]
fn exif_stripped() {
    let source = std::fs::read(image_fixture("orient6_gps.jpg")).unwrap();
    assert!(
        jpeg_markers(&source)
            .iter()
            .any(|(m, p)| *m == 0xE1 && p.starts_with(b"Exif\0\0")),
        "the fixture carries Exif"
    );
    let (result, out) = process("exif", "orient6_gps.jpg");
    for o in result.unwrap().outputs {
        let bytes = std::fs::read(out.join(&o.file)).unwrap();
        let markers = jpeg_markers(&bytes);
        assert!(
            !markers.iter().any(|(m, _)| *m == 0xE1),
            "{} keeps an APP1 segment",
            o.file
        );
        assert!(!find(&bytes, b"Exif"), "{} keeps Exif bytes", o.file);
    }
}

/// No metadata of the upload survives: every rendition is a fresh encode whose only application
/// segment is the encoder's own JFIF header, with no Exif, GPS, ICC profile, comment or embedded
/// Exif thumbnail.
#[test]
fn every_output_is_reencoded() {
    let (result, out) = process("reencoded", "orient6_gps.jpg");
    for o in result.unwrap().outputs {
        let bytes = std::fs::read(out.join(&o.file)).unwrap();
        let markers: Vec<u8> = jpeg_markers(&bytes).iter().map(|(m, _)| *m).collect();
        for m in &markers {
            let foreign = (0xE1..=0xEF).contains(m) || *m == 0xFE;
            assert!(!foreign, "{} carries marker {m:#04x}", o.file);
        }
        for needle in [&b"ICC_PROFILE"[..], b"fixture comment", b"Lavc", b"Exif"] {
            assert!(
                !find(&bytes, needle),
                "{} keeps {:?}",
                o.file,
                String::from_utf8_lossy(needle)
            );
        }
        // An embedded Exif thumbnail would add a second start of image marker.
        assert_eq!(
            count(&bytes, &[0xFF, 0xD8]),
            1,
            "{} holds a second image",
            o.file
        );
    }
}

#[test]
fn orientation_applied() {
    // The fixture is stored 64 x 32, red on the left, with orientation 6: shown rotated 90 degrees
    // clockwise, 32 x 64 with red on top.
    let (result, out) = process("orientation", "orient6_gps.jpg");
    let result = result.unwrap();
    assert_eq!((result.width, result.height), (32, 64));
    for o in &result.outputs {
        assert_eq!((o.width, o.height), (32, 64));
        let img = image::open(out.join(&o.file)).unwrap().to_rgb8();
        let top = img.get_pixel(16, 4);
        let bottom = img.get_pixel(16, 60);
        assert!(top[0] > 200 && top[2] < 60, "top is not red: {top:?}");
        assert!(
            bottom[2] > 200 && bottom[0] < 60,
            "bottom is not blue: {bottom:?}"
        );
    }
}

/// Evidence for the question of DESIGN 4.9.3: `image` 0.25.10 reads the Exif orientation through
/// `ImageDecoder::orientation` but does not apply it when decoding, so the worker must call
/// `DynamicImage::apply_orientation` itself.
#[test]
fn image_decode_alone_does_not_apply_orientation() {
    let decoded = image::open(image_fixture("orient6_gps.jpg")).unwrap();
    assert_eq!(
        decoded.dimensions(),
        (64, 32),
        "decode left the stored orientation"
    );
    let bytes = std::fs::read(image_fixture("orient6_gps.jpg")).unwrap();
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(
        decoder.orientation().unwrap(),
        image::metadata::Orientation::Rotate90
    );
}

#[test]
fn too_many_pixels_before_decode() {
    for fixture in ["bomb.png", "bomb.jpg", "bomb_64mp.png"] {
        let started = Instant::now();
        let (result, _) = process("bomb", fixture);
        assert_eq!(code(result), FailCode::TooManyPixels, "{fixture}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{fixture} took {:?}",
            started.elapsed()
        );
    }
}

/// The cap is enforced from the header, before the decoder allocates pixels. The 64 megapixel
/// fixture's 192 MB of pixels fit `image`'s own 512 MiB allocation limit, so with the cap lifted
/// the decoder runs and fails on the missing data; with the cap in place the same bytes fail
/// with `too_many_pixels` and a detail naming the header's dimensions, and the decoder never runs.
#[test]
fn pixel_cap_checked_from_header_before_decode() {
    let (input, out) = job_with_input("cap", &image_fixture("bomb_64mp.png"));
    let mut req = image_request(&input, &out);
    let (code, detail) = process_image(&req).unwrap_err();
    assert_eq!(code, FailCode::TooManyPixels);
    assert!(detail.contains("8000x8000"), "{detail}");

    req.max_pixels = u64::MAX;
    let (code, detail) = process_image(&req).unwrap_err();
    assert_eq!(
        code,
        FailCode::Corrupt,
        "with the cap lifted the decoder runs: {detail}"
    );
}

#[test]
fn unsupported_format() {
    for fixture in ["wrong_magic.jpg", "tiny.gif", "animated.webp"] {
        let (result, _) = process("unsupported", fixture);
        assert_eq!(code(result), FailCode::UnsupportedFormat, "{fixture}");
    }
}

#[test]
fn still_webp_processed() {
    let (result, _) = process("webp", "still.webp");
    let result = result.unwrap();
    assert_eq!((result.width, result.height), (64, 48));
    assert_eq!(result.outputs.len(), 3);
}

#[test]
fn truncated_jpeg_corrupt() {
    let (result, _) = process("truncated", "truncated.jpg");
    assert_eq!(code(result), FailCode::Corrupt);
}

#[test]
fn bad_crc_png_corrupt() {
    let (result, _) = process("crc", "bad_crc.png");
    assert_eq!(code(result), FailCode::Corrupt);
}

#[test]
fn input_over_max_bytes_too_large() {
    let (input, out) = job_with_input("too-large", &image_fixture("landscape.jpg"));
    let mut req = image_request(&input, &out);
    req.max_input_bytes = 1000;
    assert_eq!(code(process_image(&req)), FailCode::TooLarge);
}

#[test]
fn thumbhash_present() {
    let (result, _) = process("thumbhash", "landscape.jpg");
    let result = result.unwrap();
    assert!(!result.thumbhash.is_empty());
    let (w, h, _) = thumbhash::thumb_hash_to_rgba(&result.thumbhash).unwrap();
    let ratio = w as f32 / h as f32;
    assert!(
        (ratio - 1.5).abs() < 0.2,
        "thumbhash aspect {w}x{h} does not match 1200x800"
    );
}

fn find(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// JPEG has no alpha: transparent pixels are flattened onto white, never onto the colour they
/// happen to store (black here).
#[test]
fn alpha_flattened_onto_white() {
    let (result, out) = process("alpha", "alpha.png");
    let result = result.unwrap();
    for o in &result.outputs {
        let img = image::open(out.join(&o.file)).unwrap().to_rgb8();
        let left = img.get_pixel(8, 16);
        let right = img.get_pixel(56, 16);
        assert!(
            left.0.iter().all(|c| *c > 245),
            "{}: transparent half is {left:?}",
            o.file
        );
        assert!(
            right[0] > 230 && right[1] < 30 && right[2] < 30,
            "{}: opaque half is {right:?}",
            o.file
        );
    }
}

/// The memory overrun: a legal 7071 x 7071 RGBA PNG at 16 bits (under the 50 megapixel
/// cap) would need about 575 MiB; it is refused from its header with `too_many_pixels`, before any
/// pixel is decoded.
#[test]
fn memory_budget_refuses_from_the_header() {
    let started = Instant::now();
    let (result, _) = process("rgba16", "rgba16_7071.png");
    let (code, detail) = result.unwrap_err();
    assert_eq!(code, FailCode::TooManyPixels);
    assert!(detail.contains("MiB"), "{detail}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// An iCCP chunk that inflates to 20 MiB is never inflated: only the chunks that make the picture
/// reach the decoder.
#[test]
fn iccp_bomb_never_inflated() {
    let started = Instant::now();
    let (result, _) = process("iccp", "iccp_bomb.png");
    let result = result.unwrap();
    assert_eq!((result.width, result.height), (16, 16));
    assert!(started.elapsed() < Duration::from_secs(2));
}
