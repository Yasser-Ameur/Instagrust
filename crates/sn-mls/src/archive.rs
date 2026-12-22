//! History archives: the link archive a device hands to a new device of the same user, and the
//! backup (DESIGN 4.10.9).
//!
//! The plaintext is JSON lines: a first line naming the kind, then one line per message, then
//! the end line `{"end":true,"count":n}` where `n` counts every line before it, the first one
//! included. A link archive starts `{"kind":"link","identity_seed":"<b64>","identity_seq":int,
//! "pins":Pins}`, a backup `{"kind":"backup","pins":Pins}`. A backup has no argument that could
//! carry MLS state or a key: its first line holds the pins and nothing else.
//!
//! Sealing is [`crate::stream::seal`] (AES-256-GCM, a salt drawn for every stream), so sealing
//! the same archive twice under one key gives two different ciphertexts that both open, and the
//! pins and the seed are authenticated with the messages. The keys are
//! `derive_key(link_secret, b"", "sn history v1")` for a link archive and
//! `derive_key(recovery_key, kdf_salt, "sn backup v1")` for a backup, with a fresh 16 byte
//! `kdf_salt` for every backup ([`new_backup_salt`]).
//!
//! A link archive travels to a device that holds a key pair only it has. The archive is sealed as
//! above under a fresh random content key, and that key is sealed to the new device's public key
//! with HPKE ([`seal_link_to`], [`open_link_with`]): the info string binds both device ids and the
//! origin, so what is sealed for one pair of devices and one site opens for no other. The code the
//! new device shows holds the public key and the new device's signature over it ([`sign_link_key`],
//! [`verify_link_key`]): the other device checks that signature under the key the server lists for
//! the new device before it seals anything, so a public key put into the code by anyone else is
//! refused.
//!
//! These functions hold the whole archive in memory. [`crate::stream::StreamSealer`] gives the
//! same format in pieces for archives that do not fit.

use crate::MlsError;
use crate::client::read_keypair;
use crate::codec::{b64, from_json, parse_id, random, to_json, to_json_exact, unb64, unb64_array};
use crate::identity::{MAX_IDENTITY_SEQ, verify};
use crate::shapes::Pins;
use crate::stream::{self, derive_key};
use ed25519_dalek::{Signer as _, SigningKey};
use openmls_rust_crypto::RustCrypto;
use openmls_traits::crypto::OpenMlsCrypto;
use openmls_traits::types::{HpkeAeadType, HpkeCiphertext, HpkeConfig, HpkeKdfType, HpkeKemType};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// The end line of a plaintext archive.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    end: bool,
    count: usize,
}

/// The first line of a link archive. The seed's base64 text is a copy of the seed, so its field
/// zeroes itself wherever it drops: when the line drops, and when reading the line fails after
/// the field was read, since serde then drops the fields it built.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkLine {
    kind: String,
    #[serde(serialize_with = "write_secret", deserialize_with = "read_secret")]
    identity_seed: Zeroizing<String>,
    identity_seq: i64,
    pins: Pins,
}

fn write_secret<S: Serializer>(text: &Zeroizing<String>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(text)
}

/// The text goes into the zeroing wrapper as soon as serde hands it over. serde_json's own
/// scratch buffer, which holds the text only when it carries an escape, is not zeroed.
fn read_secret<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(d).map(Zeroizing::new)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupLine {
    kind: String,
    pins: Pins,
}

/// The keys of a line that is one JSON object. The values are skipped, not copied, so a line
/// that holds the seed leaves no copy of it here.
fn object_keys(line: &str) -> Option<BTreeMap<String, IgnoredAny>> {
    serde_json::from_str(line).ok()
}

/// The plaintext of an archive: each line, a newline, then the end line.
pub fn encode(lines: &[String]) -> Vec<u8> {
    encode_lines(lines.iter().map(String::as_str))
}

/// [`encode`] over any list of lines, in a buffer sized once, so no growth leaves an unzeroed
/// copy of a line behind.
fn encode_lines<'a>(lines: impl Iterator<Item = &'a str> + Clone) -> Vec<u8> {
    let count = lines.clone().count();
    let size: usize = lines.clone().map(|line| line.len() + 1).sum();
    let mut out = Vec::with_capacity(size + 48);
    for line in lines {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    out.extend_from_slice(format!("{{\"end\":true,\"count\":{count}}}\n").as_bytes());
    out
}

/// The lines of an archive plaintext, without the end line. An error when the text is not UTF-8,
/// a line is not a JSON object, the end line is missing, anything follows it, an end line comes
/// early, or its count differs from the number of lines.
pub fn decode(bytes: &[u8]) -> Result<Vec<String>, MlsError> {
    let bad = |why: &str| MlsError::Codec(format!("archive: {why}"));
    let text = std::str::from_utf8(bytes).map_err(|_| bad("not UTF-8"))?;
    // A line ends in a bare line feed; a carriage return is no part of any line.
    if text.contains('\r') {
        return Err(bad("a line holds a carriage return"));
    }
    let body = text
        .strip_suffix('\n')
        .ok_or_else(|| bad("the end line is missing"))?;
    let (rest, last) = match body.rsplit_once('\n') {
        Some((rest, last)) => (Some(rest), last),
        None => (None, body),
    };
    let end: End = serde_json::from_str(last).map_err(|_| bad("the end line is missing"))?;
    if !end.end {
        return Err(bad("the end line is missing"));
    }
    // The lines may hold a seed: they are zeroed on every early return.
    let mut lines: Zeroizing<Vec<String>> = Zeroizing::new(
        rest.map(|r| r.split('\n').map(str::to_owned).collect())
            .unwrap_or_default(),
    );
    if lines.len() != end.count {
        return Err(bad("the count of the end line differs from the lines"));
    }
    for line in lines.iter() {
        let keys = object_keys(line).ok_or_else(|| bad("a line is not a JSON object"))?;
        if keys.contains_key("end") {
            return Err(bad("an end line comes before the last line"));
        }
    }
    Ok(std::mem::take(&mut *lines))
}

/// Checks message lines before sealing: one line each, a JSON object that is neither a header
/// nor an end line.
fn check_messages(messages: &[String]) -> Result<(), MlsError> {
    for line in messages {
        if line.contains(['\n', '\r']) {
            return Err(MlsError::Input("a message line holds a line break".into()));
        }
        let keys = object_keys(line)
            .ok_or_else(|| MlsError::Input("a message line is not a JSON object".into()))?;
        if keys.contains_key("end") || keys.contains_key("kind") {
            return Err(MlsError::Input(
                "a message line is not a message object".into(),
            ));
        }
    }
    Ok(())
}

/// Pins as the archives carry them: user ids and keys well formed, seqs in 1 to 2^32. Returns
/// them in the order the crate writes them.
fn check_pins(pins_json: &str) -> Result<Pins, MlsError> {
    let pins: Pins = from_json(pins_json, "pins_json")?;
    check_pin_values(&pins)?;
    Ok(pins)
}

fn check_pin_values(pins: &Pins) -> Result<(), MlsError> {
    for (user_id, pin) in pins {
        parse_id(user_id, "a pinned user id")?;
        unb64_array::<32>(&pin.identity_key, "a pinned identity key")?;
        if !(1..=MAX_IDENTITY_SEQ).contains(&pin.seq) {
            return Err(MlsError::Input("a pinned seq is outside 1 ..= 2^32".into()));
        }
    }
    Ok(())
}

fn link_key(link_secret: &[u8; 32]) -> [u8; 32] {
    derive_key(link_secret, b"", "sn history v1")
}

fn backup_key(recovery_key: &[u8; 32], kdf_salt: &[u8; 16]) -> [u8; 32] {
    derive_key(recovery_key, kdf_salt, "sn backup v1")
}

/// A link archive, opened. The seed is secret: it is zeroed when this value drops and is not
/// shown by `Debug`.
pub struct LinkArchive {
    /// The 32 byte identity seed.
    pub identity_seed: Vec<u8>,
    pub identity_seq: i64,
    /// The pin set, as JSON `{"<user_id>":{"identity_key","seq"}}`.
    pub pins_json: String,
    /// The message lines, oldest first.
    pub messages: Vec<String>,
}

impl Drop for LinkArchive {
    fn drop(&mut self) {
        self.identity_seed.fill(0);
        std::hint::black_box(&self.identity_seed);
    }
}

impl std::fmt::Debug for LinkArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkArchive")
            .field("identity_seq", &self.identity_seq)
            .field("messages", &self.messages.len())
            .finish_non_exhaustive()
    }
}

/// A backup, opened.
pub struct BackupArchive {
    pub pins_json: String,
    pub messages: Vec<String>,
}

/// Counts only: the pins and the messages are not shown.
impl std::fmt::Debug for BackupArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupArchive")
            .field(
                "pins",
                &serde_json::from_str::<Pins>(&self.pins_json).map_or(0, |pins| pins.len()),
            )
            .field("messages", &self.messages.len())
            .finish_non_exhaustive()
    }
}

/// Seals the link archive of DESIGN 4.10.9 under the link secret the new device showed.
///
/// Zeroed when they drop, on the early returns through `?` as well: the seed array, its base64
/// text, the first line (written into a buffer sized before writing, so it never grows) and the
/// plaintext (also sized once). Conceded: copies the compiler makes in registers and on the
/// stack, which no library code can reach, and the caller's own `identity_seed`.
pub fn seal_link(
    link_secret: &[u8; 32],
    identity_seed: &[u8],
    identity_seq: i64,
    pins_json: &str,
    messages: &[String],
) -> Result<Vec<u8>, MlsError> {
    let seed = Zeroizing::new(crate::codec::array::<32>(
        identity_seed,
        "the identity seed",
    )?);
    if !(1..=MAX_IDENTITY_SEQ).contains(&identity_seq) {
        return Err(MlsError::Input("identity_seq is outside 1 ..= 2^32".into()));
    }
    check_messages(messages)?;
    let first = link_line(&seed, identity_seq, check_pins(pins_json)?)?;
    let lines = std::iter::once(first.as_str()).chain(messages.iter().map(String::as_str));
    let plain = Zeroizing::new(encode_lines(lines));
    let key = Zeroizing::new(link_key(link_secret));
    Ok(stream::seal(&key, &plain))
}

/// The key suite of the link archive's HPKE: X25519, HKDF-SHA256, AES-256-GCM.
const LINK_HPKE: HpkeConfig = HpkeConfig(
    HpkeKemType::DhKem25519,
    HpkeKdfType::HkdfSha256,
    HpkeAeadType::AesGcm256,
);
/// The first byte of a link archive sealed to a public key.
const LINK_VERSION: u8 = 2;
const HPKE_KEY: usize = 32;
const FIELD_MAX: usize = 256;

/// What a link archive is sealed for: the new device that opens it, the device that sealed it and
/// the origin of the app. All three are bound into the HPKE info, so an archive opens only in the
/// pair of devices and on the site it was made for.
pub struct LinkContext<'a> {
    pub target_device: &'a str,
    pub source_device: &'a str,
    pub origin: &'a str,
}

fn link_info(ctx: &LinkContext<'_>) -> Result<Vec<u8>, MlsError> {
    let mut info = b"sn link v2".to_vec();
    for field in [ctx.target_device, ctx.source_device, ctx.origin] {
        if field.is_empty() || field.len() > FIELD_MAX {
            return Err(MlsError::Input(
                "a link context field is empty or too long".into(),
            ));
        }
        let len = u16::try_from(field.len())
            .map_err(|_| MlsError::Input("a link context field is too long".into()))?;
        info.extend_from_slice(&len.to_be_bytes());
        info.extend_from_slice(field.as_bytes());
    }
    Ok(info)
}

/// What the new device signs its link public key for: its own device id, the origin of the app and
/// the end of the code's life in milliseconds, so the signature of one code serves no other.
pub struct LinkKeyContext<'a> {
    pub device: &'a str,
    pub origin: &'a str,
    pub expires_at_ms: i64,
}

/// The bytes the signature covers: the label `sn link code v1`, the device id and the origin each
/// with a two byte length, the expiry as 8 big endian bytes, then the 32 byte link public key. The
/// label is not one of MLS SignWithLabel (`MLS 1.0 ...`) nor the tag of a certificate or a
/// rotation, so the device key, which is also the MLS leaf key, signs this message for nothing else.
fn link_key_message(ctx: &LinkKeyContext<'_>, link_public: &[u8]) -> Result<Vec<u8>, MlsError> {
    if link_public.len() != HPKE_KEY {
        return Err(MlsError::Input(
            "the link public key is not 32 bytes".into(),
        ));
    }
    let mut message = b"sn link code v1".to_vec();
    for field in [ctx.device, ctx.origin] {
        if field.is_empty() || field.len() > FIELD_MAX {
            return Err(MlsError::Input(
                "a link context field is empty or too long".into(),
            ));
        }
        let len = u16::try_from(field.len())
            .map_err(|_| MlsError::Input("a link context field is too long".into()))?;
        message.extend_from_slice(&len.to_be_bytes());
        message.extend_from_slice(field.as_bytes());
    }
    message.extend_from_slice(&ctx.expires_at_ms.to_be_bytes());
    message.extend_from_slice(link_public);
    Ok(message)
}

/// The new device signs the public key of its link pair with its device signature key (`keypair`,
/// from [`crate::generate_signature_keypair`]), naming itself and the origin. The 64 byte
/// signature goes into the code beside the key.
pub fn sign_link_key(
    keypair: &[u8],
    ctx: &LinkKeyContext<'_>,
    link_public: &[u8],
) -> Result<Vec<u8>, MlsError> {
    let message = link_key_message(ctx, link_public)?;
    let (mut private, _public) = read_keypair(keypair)?;
    let signer = SigningKey::from_bytes(&private);
    private.fill(0);
    Ok(signer.sign(&message).to_bytes().to_vec())
}

/// Whether `signature` is the signature of the device whose signature key is `signature_key` over
/// this link public key, device id and origin. False for any malformed input; strict Ed25519.
pub fn verify_link_key(
    signature_key: &[u8],
    ctx: &LinkKeyContext<'_>,
    link_public: &[u8],
    signature: &[u8],
) -> bool {
    link_key_message(ctx, link_public)
        .is_ok_and(|message| verify(signature_key, &message, signature))
}

/// A fresh key pair for receiving one link archive: the private key, then the 32 byte public key.
/// The private key stays with the caller (the new device's page) and is zeroed when dropped.
pub fn new_link_keys() -> Result<(Zeroizing<Vec<u8>>, Vec<u8>), MlsError> {
    let mut ikm = Zeroizing::new([0u8; 32]);
    random(&mut *ikm)?;
    let pair = RustCrypto::default()
        .derive_hpke_keypair(LINK_HPKE, &*ikm)
        .map_err(|e| MlsError::Crypto(format!("link key pair: {e:?}")))?;
    Ok((Zeroizing::new(pair.private.to_vec()), pair.public))
}

/// Seals the link archive to the public key of the new device: a fresh content key seals the
/// archive as [`seal_link`] does, and HPKE seals that key to `recipient_public` under the info of
/// `ctx`. The result is `0x02`, the length and bytes of the HPKE encapsulation, the length and
/// bytes of the sealed content key, then the archive.
pub fn seal_link_to(
    recipient_public: &[u8],
    ctx: &LinkContext<'_>,
    identity_seed: &[u8],
    identity_seq: i64,
    pins_json: &str,
    messages: &[String],
) -> Result<Vec<u8>, MlsError> {
    if recipient_public.len() != HPKE_KEY {
        return Err(MlsError::Input(
            "the link public key is not 32 bytes".into(),
        ));
    }
    let info = link_info(ctx)?;
    let content_key = Zeroizing::new(stream::random_key());
    let archive = seal_link(
        &content_key,
        identity_seed,
        identity_seq,
        pins_json,
        messages,
    )?;
    let sealed = RustCrypto::default()
        .hpke_seal(LINK_HPKE, recipient_public, &info, b"", &*content_key)
        .map_err(|e| MlsError::Crypto(format!("sealing to the link key: {e:?}")))?;
    let (enc, ct) = (sealed.kem_output.as_slice(), sealed.ciphertext.as_slice());
    let (Ok(enc_len), Ok(ct_len)) = (u16::try_from(enc.len()), u16::try_from(ct.len())) else {
        return Err(MlsError::Crypto("the sealed link key is too long".into()));
    };
    let mut out = Vec::with_capacity(5 + enc.len() + ct.len() + archive.len());
    out.push(LINK_VERSION);
    out.extend_from_slice(&enc_len.to_be_bytes());
    out.extend_from_slice(enc);
    out.extend_from_slice(&ct_len.to_be_bytes());
    out.extend_from_slice(ct);
    out.extend_from_slice(&archive);
    Ok(out)
}

/// Opens a link archive sealed by [`seal_link_to`] with the private key of the new device. A wrong
/// key, another context (a different device id or origin), a change anywhere and an archive of
/// another format are errors.
pub fn open_link_with(
    private_key: &[u8],
    ctx: &LinkContext<'_>,
    ciphertext: &[u8],
) -> Result<LinkArchive, MlsError> {
    let bad = |why: &str| MlsError::Codec(format!("link archive: {why}"));
    let info = link_info(ctx)?;
    let (version, rest) = ciphertext.split_first().ok_or_else(|| bad("empty"))?;
    if *version != LINK_VERSION {
        return Err(bad("not an archive sealed to a device key"));
    }
    let (enc, rest) = take_field(rest).ok_or_else(|| bad("cut short"))?;
    let (ct, archive) = take_field(rest).ok_or_else(|| bad("cut short"))?;
    let content_key = Zeroizing::new(
        RustCrypto::default()
            .hpke_open(
                LINK_HPKE,
                &HpkeCiphertext {
                    kem_output: enc.to_vec().into(),
                    ciphertext: ct.to_vec().into(),
                },
                private_key,
                &info,
                b"",
            )
            .map_err(|e| MlsError::Crypto(format!("opening the link key: {e:?}")))?,
    );
    let key: [u8; 32] = crate::codec::array(&content_key, "the link content key")?;
    open_link(&key, archive)
}

/// A two byte length and that many bytes, then what follows.
fn take_field(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = bytes.split_first_chunk::<2>()?;
    let len = usize::from(u16::from_be_bytes(*len));
    (rest.len() >= len).then(|| rest.split_at(len))
}

/// The key a device keeps to make backups, derived once from the recovery key with its own label.
/// A backup is sealed with `derive_key(backup_key, kdf_salt, "sn backup v1")`, so a device that
/// holds this key can back up and restore but cannot open the identity escrow, which needs the
/// recovery key itself; nothing here lets the recovery key be recovered from the backup key.
pub fn backup_key_from_recovery(recovery_key: &[u8; 32]) -> [u8; 32] {
    derive_key(recovery_key, b"", "sn backup key v1")
}

/// The first line of a link archive.
fn link_line(
    seed: &[u8; 32],
    identity_seq: i64,
    pins: Pins,
) -> Result<Zeroizing<String>, MlsError> {
    Ok(Zeroizing::new(to_json_exact(&LinkLine {
        kind: "link".into(),
        identity_seed: Zeroizing::new(b64(seed)),
        identity_seq,
        pins,
    })?))
}

/// Opens a link archive. Any change to the ciphertext, a wrong secret, a backup, a missing or
/// early end line and a wrong count are errors.
///
/// Zeroed when they drop, on every error return as well: the decoded plaintext, the lines, the
/// first line, the base64 text of the seed read from it (its field zeroes itself, also when the
/// line fails to parse after it) and the seed bytes. The lines are checked by their keys only,
/// so no other parsed copy of the first line exists. Conceded: serde_json's scratch buffer,
/// which holds the seed text only when the line spells it with a JSON escape (an honest archive
/// never does), and copies the compiler makes in registers and on the stack. What is returned
/// is the caller's; `LinkArchive` zeroes its seed when it drops.
pub fn open_link(link_secret: &[u8; 32], ciphertext: &[u8]) -> Result<LinkArchive, MlsError> {
    let key = Zeroizing::new(link_key(link_secret));
    let plain = Zeroizing::new(stream::open(&key, ciphertext)?);
    let mut lines = Zeroizing::new(decode(&plain)?);
    let bad = |why: &str| MlsError::Codec(format!("link archive: {why}"));
    if lines.is_empty() {
        return Err(bad("no first line"));
    }
    let first = Zeroizing::new(lines.remove(0));
    let header: LinkLine =
        serde_json::from_str(&first).map_err(|_| bad("the first line is not a link line"))?;
    if header.kind != "link" {
        return Err(bad("the first line is not a link line"));
    }
    let mut seed = Zeroizing::new(unb64(&header.identity_seed, "the identity seed")?);
    if seed.len() != 32 {
        return Err(bad("the identity seed is not 32 bytes"));
    }
    if !(1..=MAX_IDENTITY_SEQ).contains(&header.identity_seq) {
        return Err(bad("identity_seq is outside 1 ..= 2^32"));
    }
    check_pin_values(&header.pins)?;
    check_messages(&lines)?;
    Ok(LinkArchive {
        identity_seed: std::mem::take(&mut *seed),
        identity_seq: header.identity_seq,
        pins_json: to_json(&header.pins)?,
        messages: std::mem::take(&mut *lines),
    })
}

/// A fresh random 16 byte `kdf_salt` for one backup.
pub fn new_backup_salt() -> Result<[u8; 16], MlsError> {
    let mut salt = [0u8; 16];
    random(&mut salt)?;
    Ok(salt)
}

/// Seals a backup: the pins and the messages, nothing else. The server stores `kdf_salt` beside
/// the blob (DESIGN 4.4.2).
pub fn seal_backup(
    recovery_key: &[u8; 32],
    kdf_salt: &[u8; 16],
    pins_json: &str,
    messages: &[String],
) -> Result<Vec<u8>, MlsError> {
    check_messages(messages)?;
    let first = to_json(&BackupLine {
        kind: "backup".into(),
        pins: check_pins(pins_json)?,
    })?;
    let lines = std::iter::once(first.as_str()).chain(messages.iter().map(String::as_str));
    let plain = Zeroizing::new(encode_lines(lines));
    let key = Zeroizing::new(backup_key(recovery_key, kdf_salt));
    Ok(stream::seal(&key, &plain))
}

/// Opens a backup, refusing a link archive, a wrong key or salt, and any change.
pub fn open_backup(
    recovery_key: &[u8; 32],
    kdf_salt: &[u8; 16],
    ciphertext: &[u8],
) -> Result<BackupArchive, MlsError> {
    let key = Zeroizing::new(backup_key(recovery_key, kdf_salt));
    let plain = Zeroizing::new(stream::open(&key, ciphertext)?);
    let mut lines = Zeroizing::new(decode(&plain)?);
    let bad = |why: &str| MlsError::Codec(format!("backup: {why}"));
    if lines.is_empty() {
        return Err(bad("no first line"));
    }
    let first = Zeroizing::new(lines.remove(0));
    let header: BackupLine =
        serde_json::from_str(&first).map_err(|_| bad("the first line is not a backup line"))?;
    if header.kind != "backup" {
        return Err(bad("the first line is not a backup line"));
    }
    check_pin_values(&header.pins)?;
    check_messages(&lines)?;
    Ok(BackupArchive {
        pins_json: to_json(&header.pins)?,
        messages: std::mem::take(&mut *lines),
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

    use super::*;

    /// The first line, which holds the seed, is written into one buffer sized before writing:
    /// no growth leaves a copy of a part of it in a freed allocation.
    #[test]
    fn link_line_written_without_growth() {
        let mut pins = Pins::new();
        for user in 1..40 {
            pins.insert(
                user.to_string(),
                crate::shapes::Pin {
                    identity_key: b64(&[7u8; 32]),
                    seq: user,
                },
            );
        }
        for pins in [Pins::new(), pins] {
            let line = link_line(&[9u8; 32], 4_294_967_296, pins).unwrap();
            assert_eq!(line.capacity(), line.len(), "{}", line.len());
        }
    }
}
