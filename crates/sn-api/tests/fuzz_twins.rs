#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! The plain twins of the four fuzz targets under `fuzz/` (THREAT-MODEL section 9): each feeds
//! thousands of seeded random and mutated inputs to the same function the target calls and
//! asserts only that nothing panics. They run on every `cargo test`, where libFuzzer cannot.

use sn_media::worker::{ImageRequest, process_image};
use std::path::PathBuf;

/// A small seeded generator (xorshift64*), so a failure replays from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).unwrap()
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next().to_le_bytes()[3]).collect()
    }

    /// A real input changed in a few places: flipped, set to an edge value, cut, extended, or a
    /// slice of it repeated.
    fn mutate(&mut self, seed: &[u8]) -> Vec<u8> {
        let edits = self.below(6) + 1;
        self.mutate_n(seed, edits)
    }

    /// `mutate` with the number of changes given: few changes to a text keep it parsing.
    fn mutate_n(&mut self, seed: &[u8], edits: usize) -> Vec<u8> {
        let mut out = seed.to_vec();
        for _ in 0..edits {
            if out.is_empty() {
                out.push(0);
            }
            let at = self.below(out.len());
            match self.below(7) {
                0 => out[at] ^= 1 << self.below(8),
                1 => {
                    out[at] = [0x00, 0x01, 0x3f, 0x40, 0x7f, 0x80, 0xbf, 0xc0, 0xff][self.below(9)]
                }
                2 => out[at] = self.next().to_le_bytes()[0],
                3 => out.truncate(at),
                4 => {
                    let len = self.below(64);
                    let extra = self.bytes(len);
                    out.extend(extra);
                }
                5 => {
                    let end = (at + self.below(32)).min(out.len());
                    let piece = out[at..end].to_vec();
                    out.splice(at..at, piece);
                }
                _ => {
                    out.remove(at);
                }
            }
        }
        out
    }
}

const ROUNDS: usize = 3000;

fn varint(n: usize) -> Vec<u8> {
    match n {
        0..=63 => vec![u8::try_from(n).unwrap()],
        64..=16383 => vec![0x40 | u8::try_from(n >> 8).unwrap(), (n & 0xff) as u8],
        _ => {
            let n = u32::try_from(n).unwrap();
            vec![
                0x80 | (n >> 24) as u8,
                (n >> 16) as u8,
                (n >> 8) as u8,
                n as u8,
            ]
        }
    }
}

/// A well-formed MLS private message header followed by a ciphertext.
fn mls_message() -> Vec<u8> {
    let mut out = vec![0, 1, 0, 2];
    let group = [7u8; 16];
    out.extend(varint(group.len()));
    out.extend(group);
    out.extend(5u64.to_be_bytes());
    out.push(1);
    out.extend(varint(0));
    out.extend(varint(24));
    out.extend([9u8; 24]);
    let ciphertext = [3u8; 40];
    out.extend(varint(ciphertext.len()));
    out.extend(ciphertext);
    out
}

#[test]
fn fuzz_mls_header_twin() {
    let seed = mls_message();
    assert!(
        sn_chat::mls_header::parse(&seed).is_ok(),
        "the seed message must parse, or the mutants test nothing"
    );
    let mut rng = Rng(0x6D01);
    for round in 0..ROUNDS {
        let input = if round % 3 == 0 {
            let len = rng.below(300);
            rng.bytes(len)
        } else {
            rng.mutate(&seed)
        };
        let _ = sn_chat::mls_header::parse(&input);
        let _ = sn_chat::mls_header::wire_format(&input);
    }
    // Edges: nothing, one byte, every prefix of the seed, the size cap.
    let _ = sn_chat::mls_header::parse(&[]);
    for end in 0..=seed.len() {
        let _ = sn_chat::mls_header::parse(&seed[..end]);
    }
    let _ = sn_chat::mls_header::parse(&vec![0xff; 600 * 1024]);
}

#[test]
fn fuzz_key_package_twin() {
    use base64::Engine as _;
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let mut client = sn_mls::MlsClient::create(&pair, "42", "77").unwrap();
    let list: Vec<String> = serde_json::from_str(&client.new_key_packages(2).unwrap()).unwrap();
    let seed = base64::engine::general_purpose::STANDARD
        .decode(&list[0])
        .unwrap();
    assert!(
        sn_devices::parse_key_package_head(&seed).is_ok(),
        "the seed key package must parse, or the mutants test nothing"
    );
    let mut rng = Rng(0x6D02);
    for round in 0..ROUNDS {
        let input = if round % 3 == 0 {
            let len = rng.below(600);
            rng.bytes(len)
        } else {
            rng.mutate(&seed)
        };
        let _ = sn_devices::parse_key_package_head(&input);
    }
    for end in 0..=seed.len() {
        let _ = sn_devices::parse_key_package_head(&seed[..end]);
    }
}

fn fixtures(folder: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join(folder)
}

/// What a parse of one input came to, tallied over a loop so the loop can say how much of its
/// input got past the first checks and into the code the target exists to exercise.
#[derive(Default)]
struct Reached {
    accepted: usize,
    refused: usize,
    /// The refusals by their text with digits and quoted values dropped: one entry per check
    /// that said no.
    checks: std::collections::BTreeSet<String>,
}

impl Reached {
    fn note<T>(&mut self, outcome: &Result<T, (sn_media::worker::FailCode, String)>) {
        match outcome {
            Ok(_) => self.accepted += 1,
            Err((_, why)) => {
                self.refused += 1;
                let mut kind = String::new();
                let mut quoted = false;
                for c in why.chars() {
                    match c {
                        '"' | '\'' => quoted = !quoted,
                        _ if quoted || c.is_ascii_digit() => {}
                        _ => kind.push(c),
                    }
                }
                self.checks.insert(kind);
            }
        }
    }

    fn total(&self) -> usize {
        self.accepted + self.refused
    }

    fn share_accepted(&self) -> f64 {
        self.accepted as f64 / self.total().max(1) as f64
    }
}

/// Values a field of ffprobe's JSON may hold when it is not what ffprobe prints: every type,
/// the edges of every number the reader converts, and the strings its parsers split.
fn odd_values() -> Vec<serde_json::Value> {
    use serde_json::{Value, json};
    let mut values = vec![
        Value::Null,
        json!(true),
        json!(false),
        json!(-1),
        json!(0),
        json!(1),
        json!(90),
        json!(-90),
        json!(270),
        json!(4_294_967_295_u64),
        json!(4_294_967_296_u64),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1.5),
        json!(-0.0),
        json!(1e308),
        json!([]),
        json!({}),
        json!([1, 2]),
        json!({"rotation": 90}),
        json!({"rotation": "90"}),
        json!([{"rotation": "x"}]),
        json!([{"rotation": -90}]),
        json!({"attached_pic": 1}),
        json!({"attached_pic": "1"}),
        json!({"rotate": "90"}),
        json!({"rotate": 90}),
    ];
    for text in [
        "",
        "N/A",
        "-3",
        "0",
        "3.5",
        "NaN",
        "inf",
        "-inf",
        "1e400",
        "1e-400",
        "  2  ",
        "90",
        "-90",
        "450",
        "1:0",
        "0:1",
        "1:1",
        "16:1",
        "17:1",
        "1:17",
        "1:-1",
        "0/0",
        "1/0",
        "0/1",
        "30/1",
        "30000/1001",
        "99999999999999999999/1",
        "1/99999999999999999999",
        "-1/1",
        "/",
        ":",
        "video",
        "audio",
        "h264",
        "mov,mp4,m4a,3gp,3g2,mj2",
        "\u{0}",
        "\u{feff}",
        "é",
        "9999999999",
        "4294967295",
        "4294967296",
    ] {
        values.push(Value::String(text.to_owned()));
    }
    values
}

/// A change to one place of a JSON document, chosen at random on the way down: a value
/// replaced by an odd one, a key dropped, or a key's value copied over another.
fn mutate_json(rng: &mut Rng, node: &mut serde_json::Value, odd: &[serde_json::Value]) {
    use serde_json::Value;
    match node {
        Value::Object(map) if !map.is_empty() && rng.below(10) < 8 => {
            let keys: Vec<String> = map.keys().cloned().collect();
            let key = keys[rng.below(keys.len())].clone();
            match rng.below(8) {
                0 => {
                    map.remove(&key);
                }
                1 => {
                    let other = keys[rng.below(keys.len())].clone();
                    let copy = map[&other].clone();
                    map.insert(key, copy);
                }
                _ => mutate_json(rng, map.get_mut(&key).unwrap(), odd),
            }
        }
        Value::Array(list) if !list.is_empty() && rng.below(10) < 8 => {
            let at = rng.below(list.len());
            match rng.below(8) {
                0 => {
                    list.remove(at);
                }
                1 => {
                    let copy = list[at].clone();
                    list.push(copy);
                }
                _ => mutate_json(rng, &mut list[at], odd),
            }
        }
        _ => *node = odd[rng.below(odd.len())].clone(),
    }
}

/// What ffprobe really printed for the fixtures, then the same text mutated, then the same
/// documents changed one value at a time by type and edge, and JSON built from parts. The loops
/// are counted: each must send a real share of its inputs past the JSON and format checks into
/// the field readers, and the readers must say no in many different ways.
#[test]
fn fuzz_ffprobe_json_twin() {
    let mut seeds = Vec::new();
    for entry in std::fs::read_dir(fixtures("video").join("probe")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            seeds.push(std::fs::read(path).unwrap());
        }
    }
    assert!(!seeds.is_empty(), "no captured ffprobe output found");
    for seed in &seeds {
        assert!(
            sn_media::video::parse_ffprobe_json(seed).is_ok(),
            "a captured ffprobe output must parse"
        );
    }
    let documents: Vec<serde_json::Value> = seeds
        .iter()
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    let odd = odd_values();
    let mut rng = Rng(0x6D03);

    // The text mutated: some of it stays JSON, some breaks it, and the parser says which.
    let mut bytes = Reached::default();
    let mut valid_json = 0;
    for round in 0..ROUNDS {
        let seed = &seeds[rng.below(seeds.len())];
        // A quarter random bytes, half one or two changes to a real text, a quarter up to seven.
        let input = match round % 4 {
            0 => {
                let len = rng.below(400);
                rng.bytes(len)
            }
            1 | 2 => {
                let edits = rng.below(2) + 1;
                rng.mutate_n(seed, edits)
            }
            _ => rng.mutate(seed),
        };
        if serde_json::from_slice::<serde_json::Value>(&input).is_ok() {
            valid_json += 1;
        }
        bytes.note(&sn_media::video::parse_ffprobe_json(&input));
    }

    // The documents changed in the tree, one to three places each: always JSON, so every input
    // meets the readers of the format, the streams and their fields.
    let mut tree = Reached::default();
    for _ in 0..ROUNDS {
        let mut doc = documents[rng.below(documents.len())].clone();
        for _ in 0..=rng.below(3) {
            mutate_json(&mut rng, &mut doc, &odd);
        }
        tree.note(&sn_media::video::parse_ffprobe_json(
            &serde_json::to_vec(&doc).unwrap(),
        ));
    }

    // Right shape, odd values: every field of the reader holds the right kind of value five times in six and
    // an odd one the sixth, so about one document in nine is right in every field.
    let mut built = Reached::default();
    let good: [&[&str]; 12] = [
        &[r#""mov,mp4,m4a,3gp,3g2,mj2""#, r#""matroska,webm""#],
        &[r#""2.000000""#, r#""N/A""#],
        &["0", "1", "2"],
        &[r#""h264""#, r#""hevc""#, r#""vp9""#],
        &["360", "640", "1080", "1920"],
        &["360", "640", "1080", "1920"],
        &[r#""2.000000""#, r#""N/A""#],
        &[r#""1:1""#, r#""4:3""#],
        &[r#""10/1""#, r#""30000/1001""#],
        &["0", "1"],
        &["[]", r#"[{"rotation":-90}]"#, r#"[{"rotation":90}]"#],
        &[r#""0""#, r#""90""#, r#""180""#],
    ];
    for _ in 0..ROUNDS {
        let field = |n: usize, rng: &mut Rng| {
            if rng.below(6) != 0 {
                good[n][rng.below(good[n].len())].to_owned()
            } else {
                odd[rng.below(odd.len())].to_string()
            }
        };
        let f: Vec<String> = (0..12).map(|n| field(n, &mut rng)).collect();
        let doc = format!(
            r#"{{"format":{{"format_name":{},"duration":{}}},"streams":[{{"index":{},"codec_type":"video","codec_name":{},"width":{},"height":{},"duration":{},"sample_aspect_ratio":{},"avg_frame_rate":{},"disposition":{{"attached_pic":{}}},"side_data_list":{},"tags":{{"rotate":{}}}}}]}}"#,
            f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8], f[9], f[10], f[11],
        );
        built.note(&sn_media::video::parse_ffprobe_json(doc.as_bytes()));
    }

    eprintln!(
        "ffprobe twin: bytes {}/{} accepted, {} still JSON, {} checks; tree {}/{} accepted, \
         {} checks; built {}/{} accepted, {} checks",
        bytes.accepted,
        bytes.total(),
        valid_json,
        bytes.checks.len(),
        tree.accepted,
        tree.total(),
        tree.checks.len(),
        built.accepted,
        built.total(),
        built.checks.len(),
    );
    assert!(
        valid_json * 20 >= ROUNDS,
        "only {valid_json} of {ROUNDS} mutated texts are still JSON"
    );
    assert!(
        bytes.accepted * 25 >= ROUNDS,
        "only {} of {ROUNDS} mutated texts are accepted",
        bytes.accepted
    );
    for (name, loop_) in [("tree", &tree), ("built", &built)] {
        assert!(
            loop_.share_accepted() >= 0.2,
            "{name}: only {} of {} inputs were accepted, so the readers see too little",
            loop_.accepted,
            loop_.total()
        );
        assert!(
            loop_.refused >= ROUNDS / 10,
            "{name}: only {} inputs were refused, so the refusals see too little",
            loop_.refused
        );
    }
    assert!(
        tree.checks.len() >= 8,
        "the tree loop met only {} different refusals: {:?}",
        tree.checks.len(),
        tree.checks
    );
    assert!(
        built.checks.len() >= 8,
        "the built loop met only {} different refusals: {:?}",
        built.checks.len(),
        built.checks
    );
}

/// The `Exif` segment of a JPEG: where the TIFF header starts and where the segment ends.
fn exif_span(jpeg: &[u8]) -> (usize, usize) {
    let mut at = 2;
    while at + 4 <= jpeg.len() {
        let marker = jpeg[at + 1];
        let len = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        if marker == 0xe1 && jpeg[at + 4..].starts_with(b"Exif\0\0") {
            return (at + 10, at + 2 + len);
        }
        at += 2 + len;
    }
    panic!("no Exif segment in the fixture");
}

/// The place of a 16 bit value of IFD0 of the Exif segment, by tag; the fixtures hold their
/// value in the entry itself.
fn ifd0_value_at(jpeg: &[u8], tag: u16) -> (usize, bool) {
    let (tiff, _) = exif_span(jpeg);
    let big = &jpeg[tiff..tiff + 2] == b"MM";
    let word = |at: usize| {
        let b = [jpeg[at], jpeg[at + 1]];
        if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    };
    let dword = |at: usize| {
        let b = [jpeg[at], jpeg[at + 1], jpeg[at + 2], jpeg[at + 3]];
        if big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    };
    let ifd = tiff + usize::try_from(dword(tiff + 4)).unwrap();
    for entry in 0..usize::from(word(ifd)) {
        let at = ifd + 2 + 12 * entry;
        if word(at) == tag {
            return (at + 8, big);
        }
    }
    panic!("tag {tag:#x} is not in IFD0 of the fixture");
}

fn with_orientation(jpeg: &[u8], value: u16) -> Vec<u8> {
    let (at, big) = ifd0_value_at(jpeg, 0x0112);
    let mut out = jpeg.to_vec();
    let bytes = if big {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    out[at..at + 2].copy_from_slice(&bytes);
    out
}

/// Image files with their metadata and chunks changed: the worker answers or refuses and never
/// panics. The seeds carry EXIF (orient6_gps.jpg), PNG chunks and an alpha PNG and a WebP.
/// The orientation takes every value of its field and the answer is read, then the bytes of the
/// Exif segment alone are changed so the mutations meet the Exif reader and not the JPEG framing.
#[test]
fn fuzz_exif_twin() {
    let names = ["orient6_gps.jpg", "small.png", "alpha.png", "still.webp"];
    let seeds: Vec<Vec<u8>> = names
        .iter()
        .map(|n| std::fs::read(fixtures("images").join(n)).unwrap())
        .collect();
    let dir = std::env::temp_dir().join(format!("sn-fuzz-twin-{}", std::process::id()));
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let input = dir.join("input.bin");
    let request = ImageRequest {
        input: input.clone(),
        out_dir: out.clone(),
        max_pixels: 16_000_000,
        max_input_bytes: 1 << 24,
        widths: vec![1080, 640, 320],
        jpeg_quality: 82,
        max_memory_bytes: 1 << 30,
    };
    // The unchanged seeds pass first, so a refusal below is a mutation's doing.
    for seed in &seeds {
        std::fs::write(&input, seed).unwrap();
        let done = process_image(&request);
        assert!(done.is_ok(), "a fixture must process: {:?}", done.err());
    }

    // Every value of the orientation field. The picture is stored 64 by 32; a quarter turn
    // (5 to 8) shows it 32 by 64, and a value that is no orientation shows it as stored.
    let jpeg = &seeds[0];
    let stored = (64, 32);
    for value in (0..=12_u16).chain([0x00ff, 0x0100, 0x0601, 0x7fff, 0x8000, 0xffff]) {
        std::fs::write(&input, with_orientation(jpeg, value)).unwrap();
        let done = process_image(&request)
            .unwrap_or_else(|e| panic!("orientation {value} was refused: {e:?}"));
        let want = if (5..=8).contains(&value) {
            (stored.1, stored.0)
        } else {
            stored
        };
        assert_eq!(
            (done.width, done.height),
            want,
            "orientation {value} shows the picture at the wrong size"
        );
    }

    let mut rng = Rng(0x6D04);
    // Mutations land in the head, where the EXIF segment and the chunk table are, half the
    // time and anywhere the other half.
    for round in 0..1500 {
        let seed = &seeds[round % seeds.len()];
        let mut bytes = rng.mutate(seed);
        if round % 2 == 0 && bytes.len() > 64 {
            let at = rng.below(bytes.len().min(512));
            bytes[at] = rng.next().to_le_bytes()[1];
        }
        std::fs::write(&input, &bytes).unwrap();
        let _ = process_image(&request);
    }

    // The Exif segment alone, at its own length: entry counts, types, offsets, the pointer to
    // the GPS directory and the values the readers follow. How many of them still decode, and
    // how many change what the picture is shown as, says whether the reader was reached.
    let (tiff, end) = exif_span(jpeg);
    let edges = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x07, 0x08, 0x0d, 0x26, 0x7f, 0x80, 0xff,
    ];
    let mut decoded = 0;
    let mut turned = 0;
    let rounds = 1500;
    for _ in 0..rounds {
        let mut bytes = jpeg.clone();
        for _ in 0..=rng.below(4) {
            let at = tiff + rng.below(end - tiff);
            bytes[at] = if rng.below(3) == 0 {
                rng.next().to_le_bytes()[2]
            } else {
                edges[rng.below(edges.len())]
            };
        }
        std::fs::write(&input, &bytes).unwrap();
        if let Ok(done) = process_image(&request) {
            decoded += 1;
            if (done.width, done.height) != (stored.1, stored.0) {
                turned += 1;
            }
        }
    }
    // Directory loops and counts past the end of the segment, written out.
    let (entry, _) = ifd0_value_at(jpeg, 0x0112);
    for (at, put) in [
        (tiff + 4, vec![0, 0, 0, 0]),
        (tiff + 4, vec![0xff, 0xff, 0xff, 0xff]),
        (tiff + 4, vec![0, 0, 0, 8]),
        (tiff + 8, vec![0xff, 0xff]),
        (tiff + 8, vec![0, 0]),
        (entry - 6, vec![0, 0]),
        (entry - 6, vec![0, 13]),
        (entry - 4, vec![0xff, 0xff, 0xff, 0xff]),
        (entry - 4, vec![0, 0, 0, 0]),
        (entry + 4, vec![0, 0, 0, 38]),
        (entry + 4, vec![0, 0, 0, 0]),
        (entry + 4, vec![0xff, 0xff, 0xff, 0xff]),
        (entry + 12, vec![0, 0, 0, 8]),
        (entry + 12, vec![0xff, 0xff, 0xff, 0xff]),
    ] {
        let mut bytes = jpeg.clone();
        bytes[at..at + put.len()].copy_from_slice(&put);
        std::fs::write(&input, &bytes).unwrap();
        let _ = process_image(&request);
    }
    eprintln!(
        "exif twin: {decoded} of {rounds} Exif mutants decode, {turned} show the picture turned"
    );
    assert!(
        decoded * 2 >= rounds,
        "only {decoded} of {rounds} Exif mutants decode, so the mutations break the JPEG, not the Exif"
    );
    assert!(
        turned > 0,
        "no Exif mutant changed the orientation, so the mutations do not reach the reader"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
