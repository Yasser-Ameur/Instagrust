#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use proptest::prelude::*;
use sn_store::{BlobKey, BlobName, Ext};

const ALL: [Ext; 7] = [
    Ext::Jpg,
    Ext::M3u8,
    Ext::M4s,
    Ext::Mp4,
    Ext::Bin,
    Ext::Tar,
    Ext::Private,
];
const HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn key() -> BlobKey {
    BlobKey::from_hex(HEX).expect("a lower case 64 digit hex string parses")
}

#[test]
fn blob_name_parse_roundtrip() {
    for ext in ALL {
        let name = BlobName { key: key(), ext };
        let text = name.to_api();
        assert_eq!(text, format!("{HEX}.{}", ext.as_str()));
        assert_eq!(BlobName::parse(&text), Some(name));
    }
}

proptest! {
    #[test]
    fn blob_name_parse_roundtrip_any_key(bytes in proptest::array::uniform32(any::<u8>()), ext in 0usize..7) {
        let name = BlobName { key: BlobKey(bytes), ext: ALL[ext] };
        prop_assert_eq!(BlobName::parse(&name.to_api()), Some(name));
        prop_assert_eq!(BlobKey::from_hex(&name.key.to_hex()), Some(name.key));
    }

    // Whatever text arrives, parse answers without panicking, and an accepted text is canonical.
    #[test]
    fn parse_never_panics_and_is_canonical(text in ".{0,100}") {
        if let Some(name) = BlobName::parse(&text) {
            prop_assert_eq!(name.to_api(), text);
        }
    }
}

#[test]
fn hex_is_lower_case_and_64_long() {
    let hex = BlobKey([0xAB; 32]).to_hex();
    assert_eq!(hex, "ab".repeat(32));
    assert_eq!(BlobKey::from_hex(&hex), Some(BlobKey([0xAB; 32])));
}

#[test]
fn rel_path_shards_by_the_first_four_digits() {
    let name = BlobName {
        key: key(),
        ext: Ext::M4s,
    };
    assert_eq!(name.rel_path(), format!("00/11/{HEX}.m4s"));
}

#[test]
fn ext_numbers_names_and_types() {
    let numbers: Vec<i16> = ALL.iter().map(|e| e.as_i16()).collect();
    assert_eq!(numbers, [1, 2, 3, 4, 5, 6, 7]);
    for ext in ALL {
        assert_eq!(Ext::from_i16(ext.as_i16()), Some(ext));
    }
    for bad in [i16::MIN, -1, 0, 8, 9, i16::MAX] {
        assert_eq!(Ext::from_i16(bad), None);
    }
    let names: Vec<&str> = ALL.iter().map(|e| e.as_str()).collect();
    assert_eq!(names, ["jpg", "m3u8", "m4s", "mp4", "bin", "tar", "priv"]);
    assert_eq!(Ext::Jpg.content_type(), "image/jpeg");
    assert_eq!(Ext::M3u8.content_type(), "application/vnd.apple.mpegurl");
    assert_eq!(Ext::M4s.content_type(), "video/iso.segment");
    assert_eq!(Ext::Mp4.content_type(), "video/mp4");
    assert_eq!(Ext::Bin.content_type(), "application/octet-stream");
    assert_eq!(Ext::Tar.content_type(), "application/x-tar");
    // The photo of an Instant: the media host never serves this extension.
    assert_eq!(Ext::Private.content_type(), "image/jpeg");
}

#[test]
fn ext_serializes_lower_case() {
    assert_eq!(serde_json::to_string(&Ext::M3u8).unwrap(), "\"m3u8\"");
    assert_eq!(serde_json::from_str::<Ext>("\"tar\"").unwrap(), Ext::Tar);
    assert!(serde_json::from_str::<Ext>("\"Tar\"").is_err());
}

#[test]
fn hostile_names_are_refused() {
    let long = format!("{}.jpg", "a".repeat(10_000));
    let upper = HEX.to_uppercase();
    let hostile: Vec<String> = vec![
        // traversal and separators
        format!("../{HEX}.jpg"),
        format!("..\\{HEX}.jpg"),
        format!("{HEX}.jpg/.."),
        format!("00/11/{HEX}.jpg"),
        format!("/{HEX}.jpg"),
        "/etc/passwd".to_string(),
        format!("\\{HEX}.jpg"),
        format!("{}\\{HEX}.jpg", "a".repeat(2)),
        // drive letters and device names
        format!("C:{HEX}.jpg"),
        format!("C:\\{HEX}.jpg"),
        format!("{HEX}.jpg:stream"),
        "CON".to_string(),
        "NUL.jpg".to_string(),
        // control characters
        format!("{HEX}.jpg\0"),
        format!("\0{HEX}.jpg"),
        format!("{HEX}\0.jpg"),
        format!("{HEX}.jpg\n"),
        format!(" {HEX}.jpg"),
        format!("{HEX}.jpg "),
        format!("{HEX}.jpg."),
        // size
        long,
        String::new(),
        ".".to_string(),
        "..".to_string(),
        ".jpg".to_string(),
        HEX.to_string(),
        format!("{HEX}."),
        format!("{}.jpg", &HEX[..63]),
        format!("{HEX}0.jpg"),
        // case and alphabet
        format!("{upper}.jpg"),
        format!("{HEX}.JPG"),
        format!("{HEX}.Jpg"),
        format!("{}g.jpg", &HEX[..63]),
        format!("{}z.jpg", &HEX[..63]),
        format!("{}\u{e9}.jpg", &HEX[..62]),
        // extension
        format!("{HEX}.png"),
        format!("{HEX}.jpg.jpg"),
        format!("{HEX}.jpg.bin"),
        format!("{HEX}.exe"),
    ];
    for text in hostile {
        assert_eq!(BlobName::parse(&text), None, "accepted {text:?}");
    }
}

#[test]
fn hostile_hex_is_refused() {
    let wide = "\u{e9}".repeat(32); // 64 bytes, 32 characters
    let bad: Vec<String> = vec![
        String::new(),
        HEX[..63].to_string(),
        format!("{HEX}0"),
        HEX.to_uppercase(),
        format!("{}g", &HEX[..63]),
        format!("{} ", &HEX[..63]),
        format!("{}\0", &HEX[..63]),
        format!("+{}", &HEX[..63]),
        wide,
    ];
    for text in bad {
        assert_eq!(BlobKey::from_hex(&text), None, "accepted {text:?}");
    }
}

// A blob name has to be safe as a file name on Windows: no reserved device name, no trailing dot
// or space, no character outside the portable set, in any component of its relative path.
#[test]
fn windows_reserved_names_cannot_be_produced() {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    for ext in ALL {
        for byte in [0x00u8, 0x0c, 0xa0, 0xff, 0x55] {
            let name = BlobName {
                key: BlobKey([byte; 32]),
                ext,
            };
            for part in name.rel_path().split('/') {
                let stem = part.split('.').next().unwrap();
                let upper = stem.to_ascii_uppercase();
                assert!(!RESERVED.contains(&upper.as_str()), "{part}");
                assert!(
                    !(upper.len() == 4
                        && (upper.starts_with("COM") || upper.starts_with("LPT"))
                        && upper.ends_with(|c: char| c.is_ascii_digit())),
                    "{part}"
                );
                assert!(!part.ends_with('.') && !part.ends_with(' '), "{part}");
                assert!(
                    part.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.'),
                    "{part}"
                );
            }
        }
    }
}
