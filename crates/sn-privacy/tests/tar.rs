#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The ustar writer of the export archive (DESIGN 4.2.16): what it writes reads back through an
//! independent reader and through the system `tar` when there is one, and a name that could
//! leave the folder an archive is unpacked into is refused before a byte is written.

use std::io::ErrorKind;

use sn_privacy::tar::TarWriter;

#[path = "support/tarread.rs"]
mod tarread;

use tarread::{Entry, read_tar};

fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 7 % 251).unwrap())
        .collect()
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sn-privacy-tar-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn tar_roundtrip() {
    let file = temp("roundtrip.bin");
    std::fs::write(&file, pattern(1300)).unwrap();
    let mut w = TarWriter::new(Vec::new());
    let sizes = [0usize, 1, 511, 512, 513, 1024, 5000];
    for (i, size) in sizes.iter().enumerate() {
        w.append(
            &format!("data/{i}.bin"),
            &pattern(*size),
            1_700_000_000 + i as u64,
        )
        .unwrap();
    }
    w.append_file("media/photo.jpg", &file, 1_800_000_000)
        .unwrap();
    w.append("account.json", br#"{"name":"caf\u00e9 \u00fc"}"#, 0)
        .unwrap();
    // The longest name the format holds without a prefix field.
    let longest = format!("{}/{}", "d".repeat(49), "f".repeat(50));
    assert_eq!(longest.len(), 100);
    w.append(&longest, b"x", 5).unwrap();
    let bytes = w.finish().unwrap();

    let entries = read_tar(&bytes);
    let mut expected: Vec<Entry> = sizes
        .iter()
        .enumerate()
        .map(|(i, size)| Entry {
            name: format!("data/{i}.bin"),
            data: pattern(*size),
            mtime: 1_700_000_000 + i as u64,
        })
        .collect();
    expected.push(Entry {
        name: "media/photo.jpg".into(),
        data: pattern(1300),
        mtime: 1_800_000_000,
    });
    expected.push(Entry {
        name: "account.json".into(),
        data: br#"{"name":"caf\u00e9 \u00fc"}"#.to_vec(),
        mtime: 0,
    });
    expected.push(Entry {
        name: longest,
        data: b"x".to_vec(),
        mtime: 5,
    });
    assert_eq!(entries, expected);

    // The system tar, where there is one, reads the same names back. It is an independent
    // reader of the format, which the reader above is not.
    let path = temp("roundtrip.tar");
    std::fs::write(&path, &bytes).unwrap();
    match std::process::Command::new("tar")
        .arg("-tf")
        .arg(&path)
        .output()
    {
        Ok(out) => {
            assert!(
                out.status.success(),
                "tar -tf: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let listed: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            let names: Vec<String> = expected.iter().map(|e| e.name.clone()).collect();
            assert_eq!(listed, names);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => eprintln!("SKIPPED system tar: not found"),
        Err(e) => panic!("running tar: {e}"),
    }
}

#[test]
fn an_empty_archive_is_two_zero_blocks() {
    let bytes = TarWriter::new(Vec::new()).finish().unwrap();
    assert_eq!(bytes, vec![0u8; 1024]);
}

#[test]
fn a_name_that_could_leave_the_folder_is_refused_and_nothing_is_written() {
    let hostile = [
        "",
        "../escape",
        "a/../../escape",
        "a/..",
        "..",
        ".",
        "./a",
        "a/./b",
        "/etc/passwd",
        "a//b",
        "a/",
        "a\\b",
        "..\\escape",
        "C:/windows/x",
        "c:x",
        "a\0b",
        "a\nb",
        "a\u{7f}b",
        &"x".repeat(101),
    ];
    for name in hostile {
        let mut w = TarWriter::new(Vec::new());
        let e = w.append(name, b"data", 1).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{name:?}");
        let file = temp("hostile.bin");
        std::fs::write(&file, b"data").unwrap();
        let e = w.append_file(name, &file, 1).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{name:?}");
        assert_eq!(
            w.finish().unwrap(),
            vec![0u8; 1024],
            "{name:?} wrote an entry"
        );
    }
}

#[test]
fn a_file_that_cannot_be_read_writes_no_header() {
    let mut w = TarWriter::new(Vec::new());
    let missing = temp("missing-file.bin");
    let _ = std::fs::remove_file(&missing);
    assert!(w.append_file("a.bin", &missing, 1).is_err());
    let dir = temp("a-directory");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(w.append_file("b.bin", &dir, 1).is_err());
    assert_eq!(w.finish().unwrap(), vec![0u8; 1024], "no entry was written");
}

#[test]
fn a_name_outside_ascii_is_kept_whole_or_refused_never_cut() {
    // 34 characters of three bytes each are 102 bytes: refused, not cut in the middle of one.
    let long = "\u{20ac}".repeat(34);
    let mut w = TarWriter::new(Vec::new());
    assert_eq!(
        w.append(&long, b"x", 1).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    let fits = "\u{20ac}".repeat(33);
    w.append(&fits, b"x", 1).unwrap();
    let entries = read_tar(&w.finish().unwrap());
    assert_eq!(entries[0].name, fits);
}
