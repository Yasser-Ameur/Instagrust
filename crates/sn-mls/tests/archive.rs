#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! History archives and backups (DESIGN 4.10.9): the link archive and the backup, the pin set
//! they carry, and what a backup leaves out.

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::archive::{
    decode, encode, new_backup_salt, open_backup, open_link, seal_backup, seal_link,
};
use sn_mls::stream::{derive_key, open, random_key};
use sn_mls::{MlsError, recovery_key_parse, update_pins};

fn message(seq: u64, text: &str) -> String {
    json!({
        "conversation_id": "7",
        "group_id": "AAAA",
        "seq": seq,
        "sender": {"user_id": "1", "device_id": "10"},
        "ts": 1_800_000_000_000u64 + seq,
        "body": {"t": "text", "text": text},
    })
    .to_string()
}

fn messages() -> Vec<String> {
    vec![
        message(1, "hello"),
        message(
            2,
            "a line with \"quotes\", a newline \n and unicode \u{1F512}",
        ),
        message(3, ""),
    ]
}

fn secret() -> [u8; 32] {
    random_key()
}

#[test]
fn history_roundtrip() {
    // The plain format: lines, then the end line with their count.
    let lines = vec![r#"{"a":1}"#.to_owned(), r#"{"b":2}"#.to_owned()];
    let plain = encode(&lines);
    assert_eq!(
        plain,
        b"{\"a\":1}\n{\"b\":2}\n{\"end\":true,\"count\":2}\n".to_vec()
    );
    assert_eq!(decode(&plain).unwrap(), lines);
    assert_eq!(decode(&encode(&[])).unwrap(), Vec::<String>::new());
    // Missing end line, wrong count, text after the end, an early end, a line that is no object.
    for bad in [
        &b""[..],
        b"{\"a\":1}\n",
        b"{\"a\":1}\n{\"end\":true,\"count\":2}\n",
        b"{\"a\":1}\n{\"end\":true,\"count\":0}\n",
        b"{\"a\":1}\n{\"end\":true,\"count\":1}\n{\"a\":2}\n",
        b"{\"end\":true,\"count\":0}\n{\"end\":true,\"count\":1}\n",
        b"{\"a\":1}\n{\"end\":true,\"count\":1}",
        b"1\n{\"end\":true,\"count\":1}\n",
        b"\xff\n{\"end\":true,\"count\":1}\n",
        b"{\"a\":1}\n{\"end\":false,\"count\":1}\n",
    ] {
        assert!(decode(bad).is_err(), "{bad:?}");
    }

    // A link archive carries the seed, the seq, the pins and the messages.
    let alice = user(1);
    let bob = user(2);
    let pins_json = pins(&[&alice, &bob]);
    let link = secret();
    let seed = alice.seed.clone();
    let sealed = seal_link(&link, &seed, 3, &pins_json, &messages()).unwrap();
    let opened = open_link(&link, &sealed).unwrap();
    assert_eq!(opened.identity_seed, seed);
    assert_eq!(opened.identity_seq, 3);
    assert_eq!(opened.messages, messages());
    let carried: Value = serde_json::from_str(&opened.pins_json).unwrap();
    assert_eq!(carried, serde_json::from_str::<Value>(&pins_json).unwrap());
    assert!(!format!("{opened:?}").contains(&b64(&seed)));
    // The key is the one DESIGN names.
    let plain = open(&derive_key(&link, b"", "sn history v1"), &sealed).unwrap();
    let first = String::from_utf8(plain).unwrap();
    let first: Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
    assert_eq!(first["kind"], "link");
    assert_eq!(first["identity_seed"], b64(&seed));
    assert_eq!(first["identity_seq"], 3);

    // A wrong secret, a flipped byte, a cut stream and a backup in its place all fail.
    assert!(open_link(&secret(), &sealed).is_err());
    for at in [0, 15, 16, 40, sealed.len() / 2, sealed.len() - 1] {
        let mut changed = sealed.clone();
        changed[at] ^= 1;
        assert!(open_link(&link, &changed).is_err(), "flip at {at}");
    }
    for cut in [0, 16, sealed.len() / 2, sealed.len() - 1] {
        assert!(open_link(&link, &sealed[..cut]).is_err(), "cut at {cut}");
    }
    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let backup = seal_backup(&recovery, &salt, &pins_json, &messages()).unwrap();
    assert!(open_link(&recovery, &backup).is_err());
    assert!(open_backup(&recovery, &salt, &sealed).is_err());

    // Refused before sealing: a bad seed, a seq out of range, a message that is not one line,
    // not an object, or a header or end line in disguise.
    assert!(seal_link(&link, &seed[..31], 1, &pins_json, &[]).is_err());
    for seq in [0, -1, (1i64 << 32) + 1] {
        assert!(seal_link(&link, &seed, seq, &pins_json, &[]).is_err());
    }
    for line in [
        "not json",
        "[1]",
        "{\"a\":1}\n{\"b\":2}",
        "{\"end\":true,\"count\":0}",
        "{\"kind\":\"backup\",\"pins\":{}}",
    ] {
        let r = seal_link(&link, &seed, 1, &pins_json, &[line.to_owned()]);
        assert!(matches!(r, Err(MlsError::Input(_))), "{line}");
        assert!(seal_backup(&recovery, &salt, &pins_json, &[line.to_owned()]).is_err());
    }
}

/// A link archive and a backup written with a pin set read back the same pins, and a device
/// that starts from them warns on a key the server substitutes.
#[test]
fn pins_carried() {
    let alice = user(1);
    let bob = user(2);
    let carol = user(3);
    let pins_json = pins(&[&bob, &carol]);
    let expected: Value = serde_json::from_str(&pins_json).unwrap();

    let link = secret();
    let sealed = seal_link(&link, &alice.seed, 1, &pins_json, &messages()).unwrap();
    let from_link = open_link(&link, &sealed).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&from_link.pins_json).unwrap(),
        expected
    );

    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let sealed = seal_backup(&recovery, &salt, &pins_json, &messages()).unwrap();
    let from_backup = open_backup(&recovery, &salt, &sealed).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&from_backup.pins_json).unwrap(),
        expected
    );
    assert_eq!(from_backup.messages, messages());

    // The empty pin set carries too.
    let sealed = seal_backup(&recovery, &salt, "{}", &[]).unwrap();
    let empty = open_backup(&recovery, &salt, &sealed).unwrap();
    assert_eq!(empty.pins_json, "{}");
    assert!(empty.messages.is_empty());

    // The new device does not start from nothing: the server shows another key for Bob.
    let mallory = user(2);
    for pins_json in [from_link.pins_json.clone(), from_backup.pins_json] {
        let shown = json!([directory(&mallory, &[])]).to_string();
        let out: Value = serde_json::from_str(&update_pins(&shown, &pins_json).unwrap()).unwrap();
        assert_eq!(out["changed"][0]["kind"], "unexplained");
        assert_eq!(out["pins"]["2"]["identity_key"], b64(&bob.public));
    }

    // Pins that are no pins are refused, on both sides.
    for bad in [
        r#"{"x":{"identity_key":"AAAA","seq":1}}"#,
        r#"{"2":{"identity_key":"AAAA","seq":1}}"#,
        r#"{"05":{"identity_key":"","seq":1}}"#,
        "[]",
    ] {
        assert!(seal_backup(&recovery, &salt, bad, &[]).is_err(), "{bad}");
        assert!(seal_link(&link, &alice.seed, 1, bad, &[]).is_err(), "{bad}");
    }
    let key = b64(&bob.public);
    let bad_seq = format!(r#"{{"2":{{"identity_key":"{key}","seq":0}}}}"#);
    assert!(seal_backup(&recovery, &salt, &bad_seq, &[]).is_err());
}

/// A backup holds the pins and the messages: no identity seed, no key, no group state.
#[test]
fn backup_has_no_group_state() {
    let t = {
        let alice = user(1);
        let bob = user(2);
        let mut a = device(&alice, 10);
        let mut b = device(&bob, 20);
        let group = a.client.create_group().unwrap();
        let out = add(
            &mut a,
            &group,
            &[directory(&bob, &[&b])],
            &pins(&[&alice, &bob]),
            &mut [&mut b],
        );
        let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
        join(
            &mut b,
            out["welcome"].as_str().unwrap(),
            &roster(&a, &group),
            &both,
        );
        (alice, bob, a, group)
    };
    let (alice, bob, a, group) = t;
    let state = a.client.save().unwrap();
    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let sealed = seal_backup(&recovery, &salt, &pins(&[&bob]), &messages()).unwrap();
    let plain = open(&derive_key(&recovery, &salt, "sn backup v1"), &sealed).unwrap();

    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    assert!(!contains(&plain, b"SNMLS"), "the saved state's magic");
    assert!(
        !contains(&plain, &a.keypair[..32]),
        "the private signature key"
    );
    assert!(!contains(&plain, alice.seed.as_slice()));
    assert!(!contains(&plain, group.as_bytes()), "the group id");
    // No stored value of the state appears in it: cut the state into 24 byte pieces.
    for piece in state.chunks(24).filter(|p| p.len() == 24).step_by(7) {
        assert!(!contains(&plain, piece));
    }
    // What it holds is exactly the lines: a backup header, the messages, the end line.
    let text = String::from_utf8(plain).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1 + 3 + 1);
    let header: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(header["kind"], "backup");
    assert_eq!(header.as_object().unwrap().len(), 2);
    assert_eq!(lines[4], r#"{"end":true,"count":4}"#);
    // The header of a backup is not one of a link archive.
    assert!(header.get("identity_seed").is_none());
}

/// Sealing the same archive twice under one secret gives two ciphertexts that both open.
#[test]
fn archive_reupload_differs() {
    let alice = user(1);
    let pins_json = pins(&[&user(2)]);
    let link = secret();
    let a = seal_link(&link, &alice.seed, 1, &pins_json, &messages()).unwrap();
    let b = seal_link(&link, &alice.seed, 1, &pins_json, &messages()).unwrap();
    assert_ne!(a, b);
    assert_ne!(a[..16], b[..16], "the stream salts differ");
    for sealed in [&a, &b] {
        let opened = open_link(&link, sealed).unwrap();
        assert_eq!(opened.messages, messages());
        assert_eq!(opened.identity_seed, alice.seed);
    }

    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let c = seal_backup(&recovery, &salt, &pins_json, &messages()).unwrap();
    let d = seal_backup(&recovery, &salt, &pins_json, &messages()).unwrap();
    assert_ne!(c, d);
    for sealed in [&c, &d] {
        assert_eq!(
            open_backup(&recovery, &salt, sealed).unwrap().messages,
            messages()
        );
    }
    // A fresh salt every time, and the backup key follows the salt.
    assert_ne!(new_backup_salt().unwrap(), new_backup_salt().unwrap());
    let other = new_backup_salt().unwrap();
    assert!(open_backup(&recovery, &other, &c).is_err());
}

/// The Debug of an opened backup shows counts, never the pins or a message.
#[test]
fn backup_archive_debug_hides_messages() {
    let alice = user(1);
    let bob = user(2);
    let pins_json = pins(&[&alice, &bob]);
    let recovery = recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let salt = new_backup_salt().unwrap();
    let lines = messages();
    let sealed = seal_backup(&recovery, &salt, &pins_json, &lines).unwrap();
    let opened = open_backup(&recovery, &salt, &sealed).unwrap();
    let shown = format!("{opened:?} {opened:#?}");
    assert!(!shown.contains(&b64(&bob.public)), "{shown}");
    assert!(!shown.contains("hello"), "{shown}");
    assert!(shown.contains(&lines.len().to_string()), "{shown}");
}

const LINK: [u8; 32] = [7; 32];
const RECOVERY: [u8; 32] = [9; 32];
const SALT: [u8; 16] = [3; 16];

/// Opens a plaintext written by hand under the link key, or the backup key.
fn crafted_link(plain: &str) -> Result<sn_mls::archive::LinkArchive, MlsError> {
    let key = derive_key(&LINK, b"", "sn history v1");
    open_link(&LINK, &sn_mls::stream::seal(&key, plain.as_bytes()))
}

fn crafted_backup(plain: &str) -> Result<sn_mls::archive::BackupArchive, MlsError> {
    let key = derive_key(&RECOVERY, &SALT, "sn backup v1");
    open_backup(
        &RECOVERY,
        &SALT,
        &sn_mls::stream::seal(&key, plain.as_bytes()),
    )
}

fn link_header(seq: i64, kind: &str) -> String {
    let alice = user(1);
    let pins_json: Value = serde_json::from_str(&pins(&[&alice])).unwrap();
    json!({"kind": kind, "identity_seed": b64(&alice.seed), "identity_seq": seq, "pins": pins_json})
        .to_string()
}

fn backup_header(kind: &str) -> String {
    let pins_json: Value = serde_json::from_str(&pins(&[&user(1)])).unwrap();
    json!({"kind": kind, "pins": pins_json}).to_string()
}

/// The hand written archive is accepted, so the refusals below name their own cause.
#[test]
fn crafted_archives_open() {
    let end = |n: usize| format!("{{\"end\":true,\"count\":{n}}}\n");
    crafted_link(&format!("{}\n{}", link_header(1, "link"), end(1))).unwrap();
    crafted_link(&format!("{}\n{}", link_header(1 << 32, "link"), end(1))).unwrap();
    crafted_backup(&format!("{}\n{}", backup_header("backup"), end(1))).unwrap();
}

/// A header of the other kind, or of no known kind, is refused by both openers.
#[test]
fn open_checks_the_header_kind() {
    let end = "{\"end\":true,\"count\":1}\n";
    assert!(crafted_link(&format!("{}\n{end}", link_header(1, "backup"))).is_err());
    assert!(crafted_link(&format!("{}\n{end}", link_header(1, "x"))).is_err());
    assert!(crafted_backup(&format!("{}\n{end}", backup_header("link"))).is_err());
    assert!(crafted_backup(&format!("{}\n{end}", backup_header("x"))).is_err());
}

/// An identity seq of 0 or above 2^32 is refused on open.
#[test]
fn open_link_checks_the_seq() {
    let end = "{\"end\":true,\"count\":1}\n";
    for seq in [0, -1, (1 << 32) + 1] {
        assert!(crafted_link(&format!("{}\n{end}", link_header(seq, "link"))).is_err());
    }
}

/// A message line that is a header, an end line or no object is refused by open_backup, and a
/// line with a line break is refused when sealing.
#[test]
fn backups_check_message_lines() {
    let head = backup_header("backup");
    for line in ["{\"kind\":\"x\"}", "{\"end\":1}", "[1]", "7"] {
        let plain = format!("{head}\n{line}\n{{\"end\":true,\"count\":2}}\n");
        assert!(crafted_backup(&plain).is_err(), "{line}");
    }
    let plain = format!("{head}\n{{\"a\":1}}\n{{\"end\":true,\"count\":2}}\n");
    assert_eq!(crafted_backup(&plain).unwrap().messages, ["{\"a\":1}"]);
    let pins_json = pins(&[&user(1)]);
    for line in ["{\"a\":1}\n{\"b\":2}", "{\"a\":1}\r", "{\"a\":\n1}"] {
        let lines = [line.to_owned()];
        assert!(seal_backup(&RECOVERY, &SALT, &pins_json, &lines).is_err());
        assert!(seal_link(&LINK, &user(1).seed, 1, &pins_json, &lines).is_err());
    }
}

/// A carriage return ends no line: CR LF line ends are refused by both openers and by decode.
#[test]
fn archives_refuse_carriage_returns() {
    let end = "{\"end\":true,\"count\":1}";
    let link = format!("{}\r\n{end}\r\n", link_header(1, "link"));
    assert!(crafted_link(&link).is_err());
    let backup = format!("{}\r\n{end}\r\n", backup_header("backup"));
    assert!(crafted_backup(&backup).is_err());
    assert!(decode(b"{\"a\":1}\r\n{\"end\":true,\"count\":1}\r\n").is_err());
    // A CR on the end line alone.
    let end_only = format!("{}\n{end}\r\n", backup_header("backup"));
    assert!(crafted_backup(&end_only).is_err());
}
