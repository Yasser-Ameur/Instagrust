#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! `mls_header_fixtures` and `mls_header_never_panics`. The parser reads the
//! framing of RFC 9420 section 6 and nothing else; none of this needs a database.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::msg::{private_message, private_message_of, varint, welcome_bytes};
use sn_chat::mls_header::{
    ContentType, HeaderError, MAX_INPUT, MlsHeader, WireFormat, parse, wire_format,
};

const GROUP: [u8; 16] = [0xAB; 16];

fn header(group: &[u8], epoch: u64, content: ContentType) -> MlsHeader {
    MlsHeader {
        wire_format: WireFormat::Private,
        group_id: group.to_vec(),
        epoch,
        content_type: content,
    }
}

/// A `PublicMessage` framed content: group id, epoch, sender, authenticated data, content type.
fn public_message(sender: &[u8], content: u8) -> Vec<u8> {
    let mut out = vec![0, 1, 0, 1];
    out.extend(varint(GROUP.len()));
    out.extend_from_slice(&GROUP);
    out.extend_from_slice(&7u64.to_be_bytes());
    out.extend_from_slice(sender);
    out.extend(varint(3));
    out.extend_from_slice(b"aad");
    out.push(content);
    out.extend_from_slice(&[1, 2, 3, 4]);
    out
}

#[test]
fn mls_header_fixtures() {
    // The three content types of a PrivateMessage, at the epochs and group ids a client sends.
    for (byte, content) in [
        (1, ContentType::Application),
        (2, ContentType::Proposal),
        (3, ContentType::Commit),
    ] {
        let m = private_message(&GROUP, 41, byte, 300);
        assert_eq!(parse(&m), Ok(header(&GROUP, 41, content)), "content {byte}");
    }
    let wide = [0x5Au8; 64];
    assert_eq!(
        parse(&private_message(&wide, u64::MAX, 3, 5)),
        Ok(header(&wide, u64::MAX, ContentType::Commit))
    );
    // A group id of 1, 2 and 4 byte length prefixes.
    for len in [1usize, 63, 64, 200, 20_000] {
        let group = vec![3u8; len];
        let m = private_message(&group, 2, 1, 10);
        assert_eq!(parse(&m).unwrap().group_id, group, "group of {len} bytes");
    }

    // The header ends where the content type does: a prefix of a long message parses alike.
    let long = private_message_of(&GROUP, 9, 3, 500 * 1024);
    assert_eq!(long.len(), 500 * 1024);
    assert_eq!(parse(&long[..64]), parse(&long));

    // A PublicMessage is read too: member, external and the two new member senders.
    let member = [1u8, 0, 0, 0, 5];
    assert_eq!(
        parse(&public_message(&member, 3)),
        Ok(MlsHeader {
            wire_format: WireFormat::Public,
            group_id: GROUP.to_vec(),
            epoch: 7,
            content_type: ContentType::Commit
        })
    );
    assert!(parse(&public_message(&[2, 0, 0, 0, 1], 2)).is_ok());
    assert!(parse(&public_message(&[3], 2)).is_ok());
    assert!(parse(&public_message(&[4], 3)).is_ok());
    assert_eq!(
        parse(&public_message(&[9, 0, 0, 0, 0], 1)),
        Err(HeaderError::BadSender(9))
    );
    assert_eq!(
        parse(&public_message(&[0, 0, 0, 0, 0], 1)),
        Err(HeaderError::BadSender(0))
    );

    // Everything that is not a group message says so, and `wire_format` still names it.
    for (code, format) in [
        (3u8, WireFormat::Welcome),
        (4, WireFormat::GroupInfo),
        (5, WireFormat::KeyPackage),
    ] {
        let m = [0, 1, 0, code, 9, 9, 9];
        assert_eq!(
            parse(&m),
            Err(HeaderError::NotAGroupMessage),
            "format {code}"
        );
        assert_eq!(wire_format(&m), Ok(format));
    }
    assert_eq!(wire_format(&welcome_bytes(40)), Ok(WireFormat::Welcome));
    assert_eq!(
        wire_format(&private_message(&GROUP, 1, 1, 4)),
        Ok(WireFormat::Private)
    );

    // Refusals.
    let good = private_message(&GROUP, 1, 1, 10);
    let mut bad_version = good.clone();
    bad_version[1] = 2;
    assert_eq!(parse(&bad_version), Err(HeaderError::BadVersion(2)));
    let mut bad_format = good.clone();
    bad_format[3] = 9;
    assert_eq!(parse(&bad_format), Err(HeaderError::BadWireFormat(9)));
    bad_format[3] = 0;
    assert_eq!(parse(&bad_format), Err(HeaderError::BadWireFormat(0)));
    for bad in [0u8, 4, 255] {
        assert_eq!(
            parse(&private_message(&GROUP, 1, bad, 10)),
            Err(HeaderError::BadContentType(bad))
        );
    }
    assert_eq!(parse(&[]), Err(HeaderError::Truncated));
    assert_eq!(wire_format(&[0, 1]), Err(HeaderError::Truncated));
    // Every cut of the header, up to and including the content type, is truncated.
    let header_len = 4 + 1 + GROUP.len() + 8 + 1;
    for cut in 0..header_len {
        assert_eq!(
            parse(&good[..cut]),
            Err(HeaderError::Truncated),
            "cut at {cut}"
        );
    }
    assert!(parse(&good[..header_len]).is_ok());
    // A varint with the prefix 0b11, and one that is longer than it needs to be.
    let mut eight = vec![0, 1, 0, 2, 0xC0, 0, 0, 0, 0, 0, 0, 1];
    eight.extend_from_slice(&[0; 20]);
    assert_eq!(parse(&eight), Err(HeaderError::VarintTooLong));
    let mut padded = vec![0, 1, 0, 2, 0x40, 16];
    padded.extend_from_slice(&GROUP);
    padded.extend_from_slice(&[0; 20]);
    assert_eq!(parse(&padded), Err(HeaderError::VarintTooLong));
    // A group id that claims more bytes than the message holds.
    let mut lying = vec![0, 1, 0, 2];
    lying.extend(varint(5_000));
    lying.extend_from_slice(&[1; 100]);
    assert_eq!(parse(&lying), Err(HeaderError::Truncated));
    // Size: the limit itself parses, one more byte is refused.
    let at_limit = private_message_of(&GROUP, 1, 1, MAX_INPUT);
    assert!(parse(&at_limit).is_ok());
    let mut over = at_limit;
    over.push(0);
    assert_eq!(parse(&over), Err(HeaderError::TooLarge));
}

/// A real application message from the client library parses to the group it was made for.
#[test]
fn mls_header_reads_a_real_client_message() {
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let mut client = sn_mls::MlsClient::create(&pair, "7", "9").unwrap();
    let group = client.create_group().unwrap();
    let out: serde_json::Value =
        serde_json::from_str(&client.encrypt(&group, b"hello").unwrap()).unwrap();
    let bytes = STANDARD
        .decode(out["mls_message"].as_str().unwrap())
        .unwrap();
    let parsed = parse(&bytes).unwrap();
    assert_eq!(parsed.wire_format, WireFormat::Private);
    assert_eq!(parsed.group_id, STANDARD.decode(&group).unwrap());
    assert_eq!(parsed.epoch, out["epoch"].as_u64().unwrap());
    assert_eq!(parsed.content_type, ContentType::Application);
}

/// A small generator, so a failure names its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
}

#[test]
fn mls_header_never_panics() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let seeds: Vec<Vec<u8>> = vec![
        private_message(&GROUP, 1, 1, 40),
        private_message(&GROUP, 1 << 40, 3, 4),
        public_message(&[1, 0, 0, 0, 1], 2),
        welcome_bytes(60),
        vec![],
    ];
    let mut parsed = 0u64;
    // Random bytes of every length up to a few hundred.
    for round in 0..120_000u64 {
        let len = rng.below(300);
        let bytes: Vec<u8> = (0..len)
            .map(|_| u8::try_from(rng.below(256)).unwrap())
            .collect();
        if parse(&bytes).is_ok() {
            parsed += 1;
        }
        let _ = wire_format(&bytes);
        // The first four bytes of half of them are a plausible framing.
        if round % 2 == 0 && bytes.len() >= 4 {
            let mut framed = bytes.clone();
            framed[0] = 0;
            framed[1] = 1;
            framed[2] = 0;
            framed[3] = u8::try_from(1 + rng.below(5)).unwrap();
            let _ = parse(&framed);
        }
    }
    // Every byte of the valid messages changed to every value, and every cut of them.
    for seed in &seeds {
        for i in 0..seed.len() {
            for v in 0..=255u8 {
                let mut m = seed.clone();
                m[i] = v;
                if parse(&m).is_ok() {
                    parsed += 1;
                }
            }
            let _ = parse(&seed[..i]);
        }
    }
    // Lengths that claim the moon, in each width.
    for claim in [0usize, 1, 63, 64, 16_383, 16_384, 1_073_741_823] {
        for tail in [0usize, 1, 40] {
            let mut m = vec![0, 1, 0, 2];
            m.extend(varint(claim));
            m.extend(std::iter::repeat_n(1u8, tail));
            let _ = parse(&m);
        }
    }
    assert!(
        parsed > 0,
        "the generator never made a message the parser accepts"
    );
    // The size limit.
    assert_eq!(parse(&vec![0u8; MAX_INPUT + 1]), Err(HeaderError::TooLarge));
}
