//! The WebAssembly binding: every public function under the same name, with `&str` and `&[u8]`
//! arguments and `Result<_, JsError>`. Fixed length keys arrive as `Uint8Array` and are checked
//! here. The functions of the `stream` module are named `stream_random_key`, `stream_derive_key`,
//! `stream_seal` and `stream_open`, since JavaScript imports share one namespace; the chunked
//! interface is the classes `StreamSealer` and `StreamOpener` (call `free()`, or let `finish`
//! consume the object). The crate documentation lists what each function returns.

use crate::MlsError;
use crate::codec::{array, b64, from_json, parse_epoch, to_json, to_json_exact};
use crate::shapes::Pins;
use wasm_bindgen::prelude::*;

fn key32(bytes: &[u8], what: &str) -> Result<[u8; 32], MlsError> {
    array(bytes, what)
}

fn salt16(bytes: &[u8]) -> Result<[u8; 16], MlsError> {
    array(bytes, "the salt")
}

#[wasm_bindgen]
pub fn generate_identity() -> Result<String, JsError> {
    Ok(crate::generate_identity()?)
}

#[wasm_bindgen]
pub fn recovery_key_generate() -> String {
    crate::recovery_key_generate()
}

#[wasm_bindgen]
pub fn recovery_key_parse(text: &str) -> Result<Vec<u8>, JsError> {
    Ok(crate::recovery_key_parse(text)?.to_vec())
}

#[wasm_bindgen]
pub fn seal_identity_escrow(
    seed: &[u8],
    recovery_key: &[u8],
    salt: &[u8],
) -> Result<Vec<u8>, JsError> {
    let key = key32(recovery_key, "the recovery key")?;
    Ok(crate::seal_identity_escrow(seed, &key, &salt16(salt)?)?)
}

#[wasm_bindgen]
pub fn open_identity_escrow(
    escrow: &[u8],
    recovery_key: &[u8],
    salt: &[u8],
) -> Result<Vec<u8>, JsError> {
    let key = key32(recovery_key, "the recovery key")?;
    Ok(crate::open_identity_escrow(escrow, &key, &salt16(salt)?)?)
}

#[wasm_bindgen]
pub fn new_identity_escrow(seed: &[u8], recovery_key: &[u8]) -> Result<String, JsError> {
    let key = key32(recovery_key, "the recovery key")?;
    Ok(crate::new_identity_escrow(seed, &key)?)
}

#[wasm_bindgen]
pub fn sign_device_certificate(
    identity_seed: &[u8],
    user_id: &str,
    device_id: &str,
    signature_key: &[u8],
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> Result<Vec<u8>, JsError> {
    Ok(crate::sign_device_certificate(
        identity_seed,
        user_id,
        device_id,
        signature_key,
        issued_at_ms,
        expires_at_ms,
    )?)
}

#[wasm_bindgen]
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
    crate::verify_device_certificate(
        identity_key,
        user_id,
        device_id,
        signature_key,
        issued_at_ms,
        expires_at_ms,
        certificate,
        now_ms,
    )
}

#[wasm_bindgen]
pub fn sign_rotation(
    old_seed: &[u8],
    user_id: &str,
    new_seq: i64,
    new_identity_key: &[u8],
) -> Result<Vec<u8>, JsError> {
    Ok(crate::sign_rotation(
        old_seed,
        user_id,
        new_seq,
        new_identity_key,
    )?)
}

#[wasm_bindgen]
pub fn verify_rotation(
    old_identity_key: &[u8],
    user_id: &str,
    new_seq: i64,
    new_identity_key: &[u8],
    signature: &[u8],
) -> bool {
    crate::verify_rotation(
        old_identity_key,
        user_id,
        new_seq,
        new_identity_key,
        signature,
    )
}

#[wasm_bindgen]
pub fn update_pins(directories_json: &str, pins_json: &str) -> Result<String, JsError> {
    Ok(crate::update_pins(directories_json, pins_json)?)
}

#[wasm_bindgen]
pub fn generate_signature_keypair() -> Result<Vec<u8>, JsError> {
    Ok(crate::generate_signature_keypair()?)
}

#[wasm_bindgen]
pub fn signature_public_key(keypair: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(crate::signature_public_key(keypair)?)
}

#[wasm_bindgen]
pub fn stream_random_key() -> Vec<u8> {
    crate::stream::random_key().to_vec()
}

#[wasm_bindgen]
pub fn stream_derive_key(ikm: &[u8], salt: &[u8], info: &str) -> Vec<u8> {
    crate::stream::derive_key(ikm, salt, info).to_vec()
}

#[wasm_bindgen]
pub fn stream_seal(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(crate::stream::seal(
        &key32(key, "the stream key")?,
        plaintext,
    ))
}

#[wasm_bindgen]
pub fn stream_open(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(crate::stream::open(
        &key32(key, "the stream key")?,
        ciphertext,
    )?)
}

/// The lines of an archive plaintext (the `archive_*` functions of DESIGN 4.10.9). Lines are
/// passed and returned as a JSON array of strings, each string one JSON object.
#[wasm_bindgen]
pub fn archive_encode(lines_json: &str) -> Result<Vec<u8>, JsError> {
    let lines: Vec<String> = from_json(lines_json, "lines_json")?;
    Ok(crate::archive::encode(&lines))
}

#[wasm_bindgen]
pub fn archive_decode(bytes: &[u8]) -> Result<String, JsError> {
    Ok(to_json(&crate::archive::decode(bytes)?)?)
}

/// A fresh key pair for one link: the 32 byte private key, then the 32 byte public key. The new
/// device keeps the private key in its page and shows the public key in its code.
#[wasm_bindgen]
pub fn archive_new_link_keys() -> Result<Vec<u8>, JsError> {
    let (private, public) = crate::archive::new_link_keys()?;
    let mut out = Vec::with_capacity(private.len() + public.len());
    out.extend_from_slice(&private);
    out.extend_from_slice(&public);
    Ok(out)
}

/// The new device signs its link public key with its device signature key pair, naming its device
/// id, the origin and the end of the code's life. The 64 byte signature goes into the code.
#[wasm_bindgen]
pub fn archive_sign_link_key(
    keypair: &[u8],
    device_id: &str,
    origin: &str,
    expires_at_ms: i64,
    link_public: &[u8],
) -> Result<Vec<u8>, JsError> {
    Ok(crate::archive::sign_link_key(
        keypair,
        &crate::archive::LinkKeyContext {
            device: device_id,
            origin,
            expires_at_ms,
        },
        link_public,
    )?)
}

/// Whether the signature in a code is the one the device with this signature key made over this
/// link public key, device id and origin.
#[wasm_bindgen]
pub fn archive_verify_link_key(
    signature_key: &[u8],
    device_id: &str,
    origin: &str,
    expires_at_ms: i64,
    link_public: &[u8],
    signature: &[u8],
) -> bool {
    crate::archive::verify_link_key(
        signature_key,
        &crate::archive::LinkKeyContext {
            device: device_id,
            origin,
            expires_at_ms,
        },
        link_public,
        signature,
    )
}

/// Seals the link archive to the public key of the new device, for the pair of devices and the
/// origin named.
#[wasm_bindgen]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are the flat list wasm-bindgen passes"
)]
pub fn archive_seal_link_to(
    recipient_public: &[u8],
    target_device: &str,
    source_device: &str,
    origin: &str,
    identity_seed: &[u8],
    identity_seq: i64,
    pins_json: &str,
    messages_json: &str,
) -> Result<Vec<u8>, JsError> {
    let messages: Vec<String> = from_json(messages_json, "messages_json")?;
    Ok(crate::archive::seal_link_to(
        recipient_public,
        &crate::archive::LinkContext {
            target_device,
            source_device,
            origin,
        },
        identity_seed,
        identity_seq,
        pins_json,
        &messages,
    )?)
}

/// The JSON `archive_open_link_with` returns, borrowing what it can from the opened archive.
#[derive(serde::Serialize)]
struct OpenedLink<'a> {
    identity_seed: &'a str,
    identity_seq: i64,
    pins: Pins,
    messages: &'a [String],
}

/// JSON `{"identity_seed":"<b64>","identity_seq":int,"pins":Pins,"messages":["..."]}`. The seed
/// crosses a JavaScript string once, as in `generate_identity`. Here its base64 text is zeroed
/// when it drops, and the JSON is written into one buffer sized before writing; that buffer is
/// the string handed to JavaScript, which Rust cannot zero once it crossed.
#[wasm_bindgen]
pub fn archive_open_link_with(
    private_key: &[u8],
    target_device: &str,
    source_device: &str,
    origin: &str,
    ciphertext: &[u8],
) -> Result<String, JsError> {
    let opened = crate::archive::open_link_with(
        private_key,
        &crate::archive::LinkContext {
            target_device,
            source_device,
            origin,
        },
        ciphertext,
    )?;
    let seed = zeroize::Zeroizing::new(b64(&opened.identity_seed));
    Ok(to_json_exact(&OpenedLink {
        identity_seed: &seed,
        identity_seq: opened.identity_seq,
        pins: from_json(&opened.pins_json, "pins")?,
        messages: &opened.messages,
    })?)
}

/// The key a device keeps to make backups, derived from the recovery key with its own label: it
/// seals and opens backups and cannot open the identity escrow.
#[wasm_bindgen]
pub fn archive_backup_key(recovery_key: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(
        crate::archive::backup_key_from_recovery(&key32(recovery_key, "the recovery key")?)
            .to_vec(),
    )
}

/// A fresh 16 byte `kdf_salt` for one backup.
#[wasm_bindgen]
pub fn archive_new_backup_salt() -> Result<Vec<u8>, JsError> {
    Ok(crate::archive::new_backup_salt()?.to_vec())
}

#[wasm_bindgen]
pub fn archive_seal_backup(
    backup_key: &[u8],
    kdf_salt: &[u8],
    pins_json: &str,
    messages_json: &str,
) -> Result<Vec<u8>, JsError> {
    let messages: Vec<String> = from_json(messages_json, "messages_json")?;
    Ok(crate::archive::seal_backup(
        &key32(backup_key, "the backup key")?,
        &salt16(kdf_salt)?,
        pins_json,
        &messages,
    )?)
}

/// JSON `{"pins":Pins,"messages":["..."]}`.
#[wasm_bindgen]
pub fn archive_open_backup(
    backup_key: &[u8],
    kdf_salt: &[u8],
    ciphertext: &[u8],
) -> Result<String, JsError> {
    let opened = crate::archive::open_backup(
        &key32(backup_key, "the backup key")?,
        &salt16(kdf_salt)?,
        ciphertext,
    )?;
    let pins: serde_json::Value = from_json(&opened.pins_json, "pins")?;
    Ok(to_json(&serde_json::json!({
        "pins": pins,
        "messages": opened.messages,
    }))?)
}

/// Seals one stream in pieces; see `crate::stream::StreamSealer`.
#[wasm_bindgen]
pub struct StreamSealer(crate::stream::StreamSealer);

#[wasm_bindgen]
impl StreamSealer {
    #[wasm_bindgen(constructor)]
    pub fn new(key: &[u8]) -> Result<StreamSealer, JsError> {
        Ok(StreamSealer(crate::stream::StreamSealer::new(key32(
            key,
            "the stream key",
        )?)))
    }

    pub fn update(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, JsError> {
        Ok(self.0.update(plaintext)?)
    }

    pub fn finish(self, last: &[u8]) -> Result<Vec<u8>, JsError> {
        Ok(self.0.finish(last)?)
    }
}

/// Opens one stream in pieces; see `crate::stream::StreamOpener`. Only a successful `finish`
/// proves the stream complete.
#[wasm_bindgen]
pub struct StreamOpener(crate::stream::StreamOpener);

#[wasm_bindgen]
impl StreamOpener {
    #[wasm_bindgen(constructor)]
    pub fn new(key: &[u8]) -> Result<StreamOpener, JsError> {
        Ok(StreamOpener(crate::stream::StreamOpener::new(key32(
            key,
            "the stream key",
        )?)))
    }

    pub fn update(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, JsError> {
        Ok(self.0.update(ciphertext)?)
    }

    pub fn finish(self, last: &[u8]) -> Result<Vec<u8>, JsError> {
        Ok(self.0.finish(last)?)
    }
}

/// The MLS client of one device, as a JavaScript class.
#[wasm_bindgen]
pub struct MlsClient(crate::MlsClient);

#[wasm_bindgen]
impl MlsClient {
    pub fn create(keypair: &[u8], user_id: &str, device_id: &str) -> Result<MlsClient, JsError> {
        Ok(MlsClient(crate::MlsClient::create(
            keypair, user_id, device_id,
        )?))
    }

    pub fn load(state: &[u8]) -> Result<MlsClient, JsError> {
        Ok(MlsClient(crate::MlsClient::load(state)?))
    }

    pub fn save(&self) -> Result<Vec<u8>, JsError> {
        Ok(self.0.save()?)
    }

    pub fn new_key_packages(&mut self, count: u32) -> Result<String, JsError> {
        Ok(self.0.new_key_packages(count)?)
    }

    pub fn new_last_resort_key_package(&mut self) -> Result<String, JsError> {
        Ok(self.0.new_last_resort_key_package()?)
    }

    pub fn create_group(&mut self) -> Result<String, JsError> {
        Ok(self.0.create_group()?)
    }

    pub fn add_devices(
        &mut self,
        group_id: &str,
        key_packages_json: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, JsError> {
        Ok(self.0.add_devices(
            group_id,
            key_packages_json,
            directories_json,
            pins_json,
            now_ms,
        )?)
    }

    pub fn remove_devices(
        &mut self,
        group_id: &str,
        devices_json: &str,
    ) -> Result<String, JsError> {
        Ok(self.0.remove_devices(group_id, devices_json)?)
    }

    pub fn readd_device(
        &mut self,
        group_id: &str,
        device_json: &str,
        key_package_b64: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, JsError> {
        Ok(self.0.readd_device(
            group_id,
            device_json,
            key_package_b64,
            directories_json,
            pins_json,
            now_ms,
        )?)
    }

    pub fn self_update(&mut self, group_id: &str) -> Result<String, JsError> {
        Ok(self.0.self_update(group_id)?)
    }

    pub fn security_code(
        &self,
        group_id: &str,
        user_a: &str,
        user_b: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, JsError> {
        Ok(self.0.security_code(
            group_id,
            user_a,
            user_b,
            directories_json,
            pins_json,
            now_ms,
        )?)
    }

    pub fn merge_pending_commit(&mut self, group_id: &str) -> Result<(), JsError> {
        Ok(self.0.merge_pending_commit(group_id)?)
    }

    pub fn clear_pending_commit(&mut self, group_id: &str) -> Result<(), JsError> {
        Ok(self.0.clear_pending_commit(group_id)?)
    }

    /// `expected_epoch` is a canonical decimal string (a u64 does not fit a JS number);
    /// `expected_devices_json` and `added_devices_json` are JSON arrays of decimal device id
    /// strings.
    #[allow(
        clippy::too_many_arguments,
        reason = "the native join's arguments, as JS passes them"
    )]
    pub fn join(
        &mut self,
        welcome_b64: &str,
        expected_group_id: &str,
        expected_epoch: &str,
        expected_devices_json: &str,
        added_devices_json: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, JsError> {
        let epoch = parse_epoch(expected_epoch)?;
        let expected: Vec<String> = from_json(expected_devices_json, "expected_devices_json")?;
        let added: Vec<String> = from_json(added_devices_json, "added_devices_json")?;
        Ok(self.0.join(
            welcome_b64,
            expected_group_id,
            epoch,
            &expected,
            &added,
            directories_json,
            pins_json,
            now_ms,
        )?)
    }

    pub fn encrypt(&mut self, group_id: &str, plaintext: &[u8]) -> Result<String, JsError> {
        Ok(self.0.encrypt(group_id, plaintext)?)
    }

    /// The declared lists are JSON arrays of decimal id strings. For an application message
    /// they are not read, as the native call does not read its arguments then.
    pub fn process(
        &mut self,
        mls_message_b64: &str,
        declared_adds_json: &str,
        declared_removes_json: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, JsError> {
        Ok(self.0.process_with(
            mls_message_b64,
            || {
                Ok((
                    from_json(declared_adds_json, "declared_adds_json")?,
                    from_json(declared_removes_json, "declared_removes_json")?,
                ))
            },
            directories_json,
            pins_json,
            now_ms,
        )?)
    }

    pub fn forget_group(&mut self, group_id: &str) -> Result<(), JsError> {
        Ok(self.0.forget_group(group_id)?)
    }

    pub fn members(&self, group_id: &str) -> Result<String, JsError> {
        Ok(self.0.members(group_id)?)
    }

    pub fn epoch(&self, group_id: &str) -> Result<u64, JsError> {
        Ok(self.0.epoch(group_id)?)
    }
}
