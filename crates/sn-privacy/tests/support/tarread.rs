#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a reader for tests, which fail loudly"
)]

//! An independent reader of the archive the export writes.

/// One entry as the reader found it.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
    pub mtime: u64,
}

fn octal(field: &[u8]) -> u64 {
    let text: String = field
        .iter()
        .take_while(|b| **b != 0 && **b != b' ')
        .map(|b| char::from(*b))
        .collect();
    u64::from_str_radix(&text, 8).unwrap()
}

/// Reads a ustar stream the way a strict extractor would: every header's checksum, magic and
/// type flag are checked, and the end is two zero blocks with nothing after them.
pub fn read_tar(bytes: &[u8]) -> Vec<Entry> {
    assert_eq!(bytes.len() % 512, 0, "the archive is whole blocks");
    let mut entries = Vec::new();
    let mut at = 0;
    loop {
        let header = &bytes[at..at + 512];
        if header.iter().all(|b| *b == 0) {
            assert!(
                bytes[at + 512..].iter().all(|b| *b == 0) && bytes.len() - at == 1024,
                "exactly two zero blocks end the archive"
            );
            return entries;
        }
        let stored = octal(&header[148..156]);
        let sum: u64 = header
            .iter()
            .enumerate()
            .map(|(i, b)| u64::from(if (148..156).contains(&i) { b' ' } else { *b }))
            .sum();
        assert_eq!(stored, sum, "the header checksum");
        assert_eq!(&header[257..263], b"ustar\0", "the magic");
        assert_eq!(&header[263..265], b"00", "the version");
        assert_eq!(header[156], b'0', "a regular file");
        let name_end = header[..100].iter().position(|b| *b == 0).unwrap_or(100);
        let name = String::from_utf8(header[..name_end].to_vec()).unwrap();
        assert!(
            header[345..500].iter().all(|b| *b == 0),
            "no prefix is used"
        );
        let size = usize::try_from(octal(&header[124..136])).unwrap();
        let body = at + 512;
        let data = bytes[body..body + size].to_vec();
        assert!(
            bytes[body + size..body + size.div_ceil(512) * 512]
                .iter()
                .all(|b| *b == 0),
            "padding is zero"
        );
        entries.push(Entry {
            name,
            data,
            mtime: octal(&header[136..148]),
        });
        at = body + size.div_ceil(512) * 512;
    }
}
