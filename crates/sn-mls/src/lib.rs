//! Client side cryptography of the chat (DESIGN 4.2.14 and 4.10): the identity key, its escrow
//! under the recovery key, device certificates, identity rotation and pins, MLS groups through
//! OpenMLS, and STREAM encryption of attachments and archives.
//!
//! The same code runs natively, for tests and the load generator, and in the browser as
//! WebAssembly through the [`wasm`] module, which wraps every function. Results that carry
//! structure are JSON strings with the shapes listed under DESIGN 4.2.14.
//!
//! What this crate authorises. The adding device checks every device it adds (certificate under
//! the pinned identity key, rotation_due, leaf key, credential: [`MlsClient::add_devices`]).
//! Receivers run the same checks in one call: [`MlsClient::process`] takes the commit with the
//! lists the committer declared, the directories and the pins, and merges it only when it holds
//! only Add, Remove and Update proposals, leaves its committer's credential and key alone, adds
//! and removes exactly the declared devices, and every leaf it adds passes those checks; a
//! refused commit leaves the storage as it was. Joiners check too: [`MlsClient::join`] runs the
//! same checks on every member leaf of the Welcome's tree, its own included, before it keeps
//! the group, and a refused Welcome keeps nothing. A Welcome that passes replaces an older copy
//! of its group (a rejoin), and [`MlsClient::forget_group`] drops one group. Proposals from
//! other members are refused and never stored, and every commit this crate builds holds only
//! its own adds and removes.
//!
//! A last-resort key package is kept after use, so its HPKE init key opens every Welcome made
//! for it: the Welcomes of all groups that used it share that key until the package is replaced.
//!
//! What each function returns to JavaScript (the [`wasm`] module):
//!
//! | Function | Returns |
//! |---|---|
//! | `generate_identity` | JSON `{"seed","public"}` |
//! | `recovery_key_generate` | 52 Crockford characters, bare |
//! | `recovery_key_parse`, `seal_identity_escrow`, `open_identity_escrow`, `sign_device_certificate`, `sign_rotation`, `generate_signature_keypair`, `signature_public_key`, `stream_*`, `MlsClient.save` | `Uint8Array` |
//! | `new_identity_escrow` | JSON `{"escrow","escrow_salt"}` |
//! | `verify_device_certificate`, `verify_rotation`, `archive_verify_link_key` | boolean |
//! | `update_pins` | JSON `{"pins","changed"}` |
//! | `MlsClient.new_key_packages` | JSON array of base64 strings |
//! | `MlsClient.new_last_resort_key_package` | JSON string: base64 inside quotes |
//! | `MlsClient.create_group` | bare base64 group id, no quotes |
//! | `MlsClient.add_devices`, `MlsClient.remove_devices`, `MlsClient.readd_device`, `MlsClient.self_update` | JSON CommitOut |
//! | `MlsClient.security_code` | 12 groups of 5 digits, separated by spaces |
//! | `archive_seal_link_to`, `archive_sign_link_key`, `archive_seal_backup`, `archive_encode`, `archive_new_backup_salt`, `archive_backup_key` | `Uint8Array` |
//! | `archive_new_link_keys` | `Uint8Array`: the 32 byte private key, then the 32 byte public key |
//! | `archive_open_link_with` | JSON `{"identity_seed","identity_seq","pins","messages"}` |
//! | `archive_open_backup` | JSON `{"pins","messages"}` |
//! | `archive_decode` | JSON array of strings |
//! | `MlsClient.join` | JSON Joined; takes the expected group id, the expected epoch as a canonical decimal string (`Input` otherwise), the expected device ids and the device ids the Welcome's commit added, each as a JSON array of decimal strings, the directories, the pins and `now_ms` after the Welcome |
//! | `MlsClient.encrypt` | JSON Encrypted |
//! | `MlsClient.process` | JSON Processed of kind `application`, `commit`, `own` or `evicted`; the declared lists are JSON arrays of decimal id strings, read only for a commit, then the directories, the pins and `now_ms` |
//! | `MlsClient.members` | JSON Members |
//! | `MlsClient.epoch` | BigInt |
//! | `MlsClient.merge_pending_commit`, `MlsClient.clear_pending_commit`, `MlsClient.forget_group` | nothing |
//! | `StreamSealer` and `StreamOpener` `update` and `finish` | `Uint8Array` |
//!
//! State: [`MlsClient`] keeps OpenMLS's state in this crate's own storage, which uses the keys
//! and values of openmls_memory_storage 0.6.0 but returns an error wherever that crate unwraps,
//! so a hostile saved state cannot panic the client through a stored value.
//!
//! Secrets: the identity seed, the recovery key, the escrow key, signature key pairs and the
//! state written by [`MlsClient::save`] (which holds the device's private signature key, the
//! private keys of its unused key packages and the secrets of every epoch it keeps) are all
//! secret. None of them appears in a `Debug` output or an error message of this crate.

pub mod archive;
mod client;
mod codec;
mod identity;
mod shapes;
mod storage;
pub mod stream;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

pub use client::{MlsClient, generate_signature_keypair, signature_public_key};
pub use identity::{
    generate_identity, new_identity_escrow, open_identity_escrow, recovery_key_generate,
    recovery_key_parse, seal_identity_escrow, sign_device_certificate, sign_rotation, update_pins,
    verify_device_certificate, verify_rotation,
};

/// Every failure of this crate. The text says what failed and never carries key material or the
/// bytes of a secret input.
#[derive(Debug)]
pub enum MlsError {
    /// Bytes that do not decode as the MLS or TLS structure expected.
    Codec(String),
    /// A cryptographic operation failed: a wrong key, a forged or tampered ciphertext.
    Crypto(String),
    /// The MLS state refuses the operation: a wrong epoch, a replay, a pending commit.
    State(String),
    /// No group with that id in this client.
    UnknownGroup,
    /// Malformed arguments: JSON, base64, lengths, ids, counts.
    Input(String),
    /// A member check of DESIGN 4.10.2 failed; the text names the first failure.
    Untrusted(String),
    /// A message of a kind sn-mls never accepts, a proposal: nothing changed, and the same
    /// message is refused again however often it is retried.
    NotAccepted(String),
}

impl std::fmt::Display for MlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MlsError::Codec(m) => write!(f, "codec: {m}"),
            MlsError::Crypto(m) => write!(f, "crypto: {m}"),
            MlsError::State(m) => write!(f, "state: {m}"),
            MlsError::UnknownGroup => write!(f, "unknown group"),
            MlsError::Input(m) => write!(f, "input: {m}"),
            MlsError::Untrusted(m) => write!(f, "untrusted: {m}"),
            MlsError::NotAccepted(m) => write!(f, "not accepted: {m}"),
        }
    }
}

impl std::error::Error for MlsError {}

/// MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519.
pub const CIPHERSUITE: u16 = 0x0001;
