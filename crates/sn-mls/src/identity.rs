//! The user's identity key, the recovery key and the escrow of the identity seed, device
//! certificates, identity rotation and pins (DESIGN 4.10.2).

use crate::MlsError;
use crate::codec::{array, b64, from_json, parse_id, random, to_json, unb64, unb64_array};
use crate::shapes::{Change, ChangeKind, Directory, EscrowUpload, Identity, Pin, Pins, PinsUpdate};
use crate::stream::derive_key;
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut as _, KeyInit as _, Nonce, Tag};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};

/// The longest validity a device certificate may have: `chat.certificate_days`, 14 days.
const MAX_CERTIFICATE_MS: i64 = 14 * 24 * 60 * 60 * 1000;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RECOVERY_KEY_CHARS: usize = 52;

/// The largest identity seq a pin accepts.
pub(crate) const MAX_IDENTITY_SEQ: i64 = 1 << 32;

/// A fresh identity key pair: {"seed":"<b64 32>","public":"<b64 32>"}.
pub fn generate_identity() -> Result<String, MlsError> {
    let mut seed = [0u8; 32];
    random(&mut seed)?;
    let signing = SigningKey::from_bytes(&seed);
    let out = Identity {
        seed: b64(&seed),
        public: b64(signing.verifying_key().as_bytes()),
    };
    seed.fill(0);
    to_json(&out)
}

/// 32 random bytes written as 52 Crockford base32 characters: the 256 bit big-endian number in
/// 52 digits (260 bits), so the first digit is 0 or 1.
#[allow(
    clippy::expect_used,
    reason = "the signature has no error path, and a recovery key from a failed generator must never be shown"
)]
pub fn recovery_key_generate() -> String {
    let mut key = [0u8; 32];
    random(&mut key).expect("the operating system's random generator failed");
    let text = encode_recovery_key(&key);
    key.fill(0);
    text
}

fn encode_recovery_key(key: &[u8; 32]) -> String {
    // 260 bits of digits for 256 bits of key: four zero bits lead.
    let mut out = String::with_capacity(RECOVERY_KEY_CHARS);
    for i in 0..RECOVERY_KEY_CHARS {
        let bit = i * 5; // position of the digit's first bit in the 260 bit string
        let mut value = 0usize;
        for b in bit..bit + 5 {
            let data_bit = b.checked_sub(4);
            let set = data_bit.is_some_and(|d| {
                key.get(d / 8)
                    .is_some_and(|byte| (byte >> (7 - d % 8)) & 1 == 1)
            });
            value = (value << 1) | usize::from(set);
        }
        out.push(char::from(CROCKFORD.get(value).copied().unwrap_or(b'0')));
    }
    out
}

/// Reads a recovery key as typed: spaces and hyphens are ignored, letters may be lower case, and
/// the look-alike letters I, L, O and U are refused rather than guessed, like the invite and
/// recovery codes. The error never repeats the typed text.
pub fn recovery_key_parse(text: &str) -> Result<[u8; 32], MlsError> {
    let mut bits: Vec<u8> = Vec::with_capacity(RECOVERY_KEY_CHARS * 5);
    let mut count = 0usize;
    for c in text.chars() {
        if c == ' ' || c == '-' {
            continue;
        }
        count += 1;
        if count > RECOVERY_KEY_CHARS {
            return Err(MlsError::Input(format!(
                "a recovery key has {RECOVERY_KEY_CHARS} characters"
            )));
        }
        let upper = c.to_ascii_uppercase();
        let value = u8::try_from(upper)
            .ok()
            .and_then(|b| CROCKFORD.iter().position(|a| *a == b))
            .ok_or_else(|| {
                MlsError::Input("a recovery key holds only Crockford base32 characters".into())
            })?;
        for shift in (0..5).rev() {
            bits.push(u8::from((value >> shift) & 1 == 1));
        }
    }
    if count != RECOVERY_KEY_CHARS {
        return Err(MlsError::Input(format!(
            "a recovery key has {RECOVERY_KEY_CHARS} characters"
        )));
    }
    let (lead, data) = bits.split_at(4);
    if lead.contains(&1) {
        return Err(MlsError::Input("the recovery key is out of range".into()));
    }
    let mut key = [0u8; 32];
    for (i, bit) in data.iter().enumerate() {
        if let Some(byte) = key.get_mut(i / 8) {
            *byte |= bit << (7 - i % 8);
        }
    }
    bits.fill(0);
    Ok(key)
}

/// The escrow key: HKDF-SHA256 of the recovery key with the escrow salt (DESIGN 4.10.2).
fn escrow_cipher(recovery_key: &[u8; 32], salt: &[u8; 16]) -> Aes256Gcm {
    let mut key = derive_key(recovery_key, salt, "sn identity v1");
    let cipher = Aes256Gcm::new(&key.into());
    key.fill(0);
    cipher
}

/// AES-256-GCM of the 32 byte seed under the escrow key, with a 12 byte zero nonce and no
/// associated data: 32 bytes of ciphertext then the 16 byte tag, 48 bytes, the nonce not stored.
///
/// The fixed nonce is safe only while one escrow key never seals two different seeds. The key
/// is derived from the recovery key and the salt, and DESIGN 4.10.2 makes a new recovery key
/// for every new seed (sign up, rotation, reset), so each key seals one seed. Callers also draw
/// a fresh random salt for every escrow, which keeps the keys apart even if a recovery key were
/// ever reused. Sealing the same seed twice under one key gives the same bytes and leaks nothing.
///
/// The caller must draw `salt` at random (16 bytes) for every seal; [`new_identity_escrow`]
/// draws it inside the crate and is the function to prefer.
pub fn seal_identity_escrow(
    seed: &[u8],
    recovery_key: &[u8; 32],
    salt: &[u8; 16],
) -> Result<Vec<u8>, MlsError> {
    let mut out: [u8; 32] = array(seed, "the identity seed")?;
    let cipher = escrow_cipher(recovery_key, salt);
    let tag = cipher
        .encrypt_inout_detached(
            &Nonce::<Aes256Gcm>::default(),
            b"",
            out.as_mut_slice().into(),
        )
        .map_err(|_| MlsError::Crypto("escrow sealing failed".into()))?;
    let mut escrow = Vec::with_capacity(48);
    escrow.extend_from_slice(&out);
    escrow.extend_from_slice(&tag);
    out.fill(0);
    Ok(escrow)
}

/// Opens a 48 byte escrow back into the 32 byte seed; a wrong recovery key, a wrong salt or any
/// changed bit fails.
pub fn open_identity_escrow(
    escrow: &[u8],
    recovery_key: &[u8; 32],
    salt: &[u8; 16],
) -> Result<Vec<u8>, MlsError> {
    let escrow: [u8; 48] = array(escrow, "the escrow")?;
    let (body, tag) = escrow.split_at(32);
    let mut seed: [u8; 32] = array(body, "the escrow")?;
    let tag = Tag::<Aes256Gcm>::try_from(tag)
        .map_err(|_| MlsError::Input("the escrow must be 48 bytes".into()))?;
    let cipher = escrow_cipher(recovery_key, salt);
    let opened = cipher.decrypt_inout_detached(
        &Nonce::<Aes256Gcm>::default(),
        b"",
        seed.as_mut_slice().into(),
        &tag,
    );
    if opened.is_err() {
        seed.fill(0);
        return Err(MlsError::Crypto(
            "the escrow does not open with this recovery key".into(),
        ));
    }
    let out = seed.to_vec();
    seed.fill(0);
    Ok(out)
}

/// A new escrow of the seed under the recovery key with a salt drawn here, as the `escrow` and
/// `escrow_salt` fields of IdentityUpload: {"escrow":"<b64 48>","escrow_salt":"<b64 16>"}.
pub fn new_identity_escrow(seed: &[u8], recovery_key: &[u8; 32]) -> Result<String, MlsError> {
    let mut salt = [0u8; 16];
    random(&mut salt)?;
    let escrow = seal_identity_escrow(seed, recovery_key, &salt)?;
    to_json(&EscrowUpload {
        escrow: b64(&escrow),
        escrow_salt: b64(&salt),
    })
}

fn signing_key(seed: &[u8], what: &str) -> Result<SigningKey, MlsError> {
    let mut bytes: [u8; 32] = array(seed, what)?;
    let key = SigningKey::from_bytes(&bytes);
    bytes.fill(0);
    Ok(key)
}

/// The bytes a certificate signs (DESIGN 4.2.12): b"sn-device-cert-v2" || user_id be8 ||
/// device_id be8 || signature_key 32 || issued_at_ms be8 || expires_at_ms be8.
fn certificate_message(
    user_id: i64,
    device_id: i64,
    signature_key: &[u8; 32],
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> Vec<u8> {
    let mut m = Vec::with_capacity(17 + 8 + 8 + 32 + 8 + 8);
    m.extend_from_slice(b"sn-device-cert-v2");
    m.extend_from_slice(&user_id.to_be_bytes());
    m.extend_from_slice(&device_id.to_be_bytes());
    m.extend_from_slice(signature_key);
    m.extend_from_slice(&issued_at_ms.to_be_bytes());
    m.extend_from_slice(&expires_at_ms.to_be_bytes());
    m
}

/// The bytes a rotation signs (DESIGN 4.2.12): b"sn-identity-rotation-v1" || user_id be8 ||
/// new_seq be8 || new_identity_key 32.
fn rotation_message(user_id: i64, new_seq: i64, new_identity_key: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(23 + 8 + 8 + 32);
    m.extend_from_slice(b"sn-identity-rotation-v1");
    m.extend_from_slice(&user_id.to_be_bytes());
    m.extend_from_slice(&new_seq.to_be_bytes());
    m.extend_from_slice(new_identity_key);
    m
}

/// Whether a validity window is one this crate signs and accepts: not reversed, at most 14 days.
fn validity_ok(issued_at_ms: i64, expires_at_ms: i64) -> bool {
    expires_at_ms
        .checked_sub(issued_at_ms)
        .is_some_and(|span| (0..=MAX_CERTIFICATE_MS).contains(&span))
}

/// Signs a device certificate with the identity seed. A window that verification would refuse
/// (reversed, or longer than 14 days) is refused here too.
pub fn sign_device_certificate(
    identity_seed: &[u8],
    user_id: &str,
    device_id: &str,
    signature_key: &[u8],
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> Result<Vec<u8>, MlsError> {
    let user = parse_id(user_id, "user_id")?;
    let device = parse_id(device_id, "device_id")?;
    let key: [u8; 32] = array(signature_key, "the signature key")?;
    if !validity_ok(issued_at_ms, expires_at_ms) {
        return Err(MlsError::Input(
            "a certificate is valid for at most 14 days, from issue to expiry".into(),
        ));
    }
    let signer = signing_key(identity_seed, "the identity seed")?;
    let message = certificate_message(user, device, &key, issued_at_ms, expires_at_ms);
    Ok(signer.sign(&message).to_bytes().to_vec())
}

/// Strict Ed25519 verification of `signature` over `message` under `public`; false for any
/// malformed input.
pub(crate) fn verify(public: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let Ok(public) = <[u8; 32]>::try_from(public) else {
        return false;
    };
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&public) else {
        return false;
    };
    key.verify_strict(message, &Signature::from_bytes(&signature))
        .is_ok()
}

/// False when the signature fails, when expires_at_ms - issued_at_ms exceeds 14 days, or when
/// now_ms is outside [issued_at_ms, expires_at_ms].
///
/// `now_ms` is the caller's clock, the device clock in a browser: a clock set back accepts an
/// expired certificate. DESIGN gives no bound on clock skew, so none is applied here.
#[allow(
    clippy::too_many_arguments,
    reason = "the signature is DESIGN 4.2.14's, copied literally"
)]
pub fn verify_device_certificate(
    identity_key: &[u8],
    user_id: &str,
    device_id: &str,
    signature_key: &[u8],
    issued_at_ms: i64,
    expires_at_ms: i64,
    certificate: &[u8],
    now_ms: i64,
) -> bool {
    let (Ok(user), Ok(device)) = (
        parse_id(user_id, "user_id"),
        parse_id(device_id, "device_id"),
    ) else {
        return false;
    };
    let Ok(key) = <[u8; 32]>::try_from(signature_key) else {
        return false;
    };
    if !validity_ok(issued_at_ms, expires_at_ms) || now_ms < issued_at_ms || now_ms > expires_at_ms
    {
        return false;
    }
    verify(
        identity_key,
        &certificate_message(user, device, &key, issued_at_ms, expires_at_ms),
        certificate,
    )
}

/// The old seed signs the hand-over to a new identity key (rotation_message of section 4.2.12).
pub fn sign_rotation(
    old_seed: &[u8],
    user_id: &str,
    new_seq: i64,
    new_identity_key: &[u8],
) -> Result<Vec<u8>, MlsError> {
    let user = parse_id(user_id, "user_id")?;
    let new_key: [u8; 32] = array(new_identity_key, "the new identity key")?;
    let signer = signing_key(old_seed, "the old identity seed")?;
    Ok(signer
        .sign(&rotation_message(user, new_seq, &new_key))
        .to_bytes()
        .to_vec())
}

pub fn verify_rotation(
    old_identity_key: &[u8],
    user_id: &str,
    new_seq: i64,
    new_identity_key: &[u8],
    signature: &[u8],
) -> bool {
    let Ok(user) = parse_id(user_id, "user_id") else {
        return false;
    };
    let Ok(new_key) = <[u8; 32]>::try_from(new_identity_key) else {
        return false;
    };
    verify(
        old_identity_key,
        &rotation_message(user, new_seq, &new_key),
        signature,
    )
}

/// Updates a pin set from fresh directories: a key that changed through a valid rotation signature from the pinned key with
/// seq = pinned seq + 1 replaces the pin silently; any other change is reported and the pin is kept until the user confirms.
/// Returns {"pins":Pins,"changed":[{"user_id":"<Id>","kind":"rotated"|"reset"|"unexplained"}]}.
///
/// The rules, in order, for each user named in the directories:
/// - Two different identity keys for one user in one call are both unexplained: the pin is
///   kept, and a user seen for the first time is not pinned. A revoked device still holds the
///   old seed and can sign a rotation to a key of its own; a directory that shows two rotations
///   at one seq is showing exactly that fork.
/// - A seq outside 1 ..= 2^32 is refused (`Untrusted`): no honest identity rotates that often,
///   and an absurd seq would make every later rotation check meaningless.
/// - A user seen for the first time is pinned as served and not listed (trust on first use,
///   THREAT-MODEL R-2).
/// - The pinned key served at any other seq changes nothing and is not an error: only a
///   verified rotation moves the pinned seq, so the server cannot advance it unsigned.
/// - A valid rotation at pinned seq + 1 replaces the pin without confirmation and is listed as
///   "rotated", so the app can say why the security code changed.
/// - Any other change is listed as "reset" while the directory's `identity_reset_at` is set and
///   "unexplained" otherwise; the pin is kept either way. `identity_reset_at` is asserted by the
///   server, so a substituted key can be labelled a reset: both kinds need the user's check.
///
/// The pins are only as good as the directory the server shows this client: a server that
/// shows a client the revoked device's own rotation before the honest one makes that client pin
/// the attacker's key until the user compares security codes.
pub fn update_pins(directories_json: &str, pins_json: &str) -> Result<String, MlsError> {
    let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
    let mut pins: Pins = from_json(pins_json, "pins_json")?;
    for (user_id, pin) in &pins {
        parse_id(user_id, "a pinned user id")?;
        unb64_array::<32>(&pin.identity_key, "a pinned identity key")?;
    }
    // The entries of each user, in the order the users first appear.
    let mut users: Vec<(&str, Vec<&Directory>)> = Vec::new();
    for dir in &directories {
        parse_id(&dir.user_id, "user_id")?;
        unb64_array::<32>(&dir.identity_key, "identity_key")?;
        if !(1..=MAX_IDENTITY_SEQ).contains(&dir.identity_seq) {
            return Err(MlsError::Untrusted(format!(
                "user {}: identity_seq {} is outside 1 ..= 2^32",
                dir.user_id, dir.identity_seq
            )));
        }
        match users.iter_mut().find(|(u, _)| *u == dir.user_id) {
            Some((_, entries)) => entries.push(dir),
            None => users.push((&dir.user_id, vec![dir])),
        }
    }
    let mut changed = Vec::new();
    for (user_id, entries) in users {
        let report = |changed: &mut Vec<Change>, kind| {
            changed.push(Change {
                user_id: user_id.to_owned(),
                kind,
            })
        };
        let keys: std::collections::BTreeSet<&str> =
            entries.iter().map(|d| d.identity_key.as_str()).collect();
        if keys.len() > 1 {
            report(&mut changed, ChangeKind::Unexplained);
            continue;
        }
        // One key: the entry with the highest seq speaks for the user.
        let Some(dir) = entries.iter().max_by_key(|d| d.identity_seq) else {
            continue;
        };
        let served = unb64_array::<32>(&dir.identity_key, "identity_key")?;
        let Some(pin) = pins.get(user_id) else {
            pins.insert(
                user_id.to_owned(),
                Pin {
                    identity_key: b64(&served),
                    seq: dir.identity_seq,
                },
            );
            continue;
        };
        let pinned = unb64_array::<32>(&pin.identity_key, "a pinned identity key")?;
        if pinned == served {
            // The seq moves only with a verified rotation: the server alone cannot advance it.
            continue;
        }
        let kind = if rotation_from(&pinned, pin.seq, dir, &served)? {
            ChangeKind::Rotated
        } else if dir.identity_reset_at.is_some() {
            ChangeKind::Reset
        } else {
            ChangeKind::Unexplained
        };
        if kind == ChangeKind::Rotated {
            pins.insert(
                user_id.to_owned(),
                Pin {
                    identity_key: b64(&served),
                    seq: dir.identity_seq,
                },
            );
        }
        report(&mut changed, kind);
    }
    to_json(&PinsUpdate { pins, changed })
}

/// Whether the directory's key follows the pinned one by a single valid rotation: seq one past
/// the pin, the previous key equal to the pin, and the pinned key's signature over the hand-over.
fn rotation_from(
    pinned: &[u8; 32],
    pinned_seq: i64,
    dir: &Directory,
    served: &[u8; 32],
) -> Result<bool, MlsError> {
    if pinned_seq.checked_add(1) != Some(dir.identity_seq) {
        return Ok(false);
    }
    let (Some(prev), Some(signature)) = (&dir.prev_identity_key, &dir.rotation_signature) else {
        return Ok(false);
    };
    if unb64(prev, "prev_identity_key")? != pinned {
        return Ok(false);
    }
    let signature = unb64(signature, "rotation_signature")?;
    Ok(verify_rotation(
        pinned,
        &dir.user_id,
        dir.identity_seq,
        served,
        &signature,
    ))
}
