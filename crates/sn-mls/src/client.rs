//! Signature key pairs and the MLS client of one device (DESIGN 4.2.14, 4.10.1, 4.10.5).

use crate::codec::{
    MAX_MESSAGE_B64, array, b64, clip, credential_identity, from_json, parse_id, random,
    split_identity, to_json, unb64, unb64_array,
};
use crate::identity::verify_device_certificate;
use crate::shapes::{
    CommitOut, Dev, Directory, Encrypted, Joined, KeyPackageEntry, Member, Pins, Processed,
};
use crate::storage::{Provider, Store};
use crate::{CIPHERSUITE, MlsError};
use ed25519_dalek::SigningKey;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};

const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;

/// `chat.max_adds_per_commit` of DESIGN 4.10.4.
const MAX_ADDS_PER_COMMIT: usize = 64;
/// The most key packages made in one call; a device keeps 100 on the server.
const MAX_KEY_PACKAGES: u32 = 1000;

/// Magic and format version at the start of a saved state.
const STATE_MAGIC: &[u8; 8] = b"SNMLS\x00\x00\x01";
/// A saved state ends with the SHA-256 of everything before it.
const DIGEST: usize = 32;

/// The group configuration of DESIGN 4.10.1: ciphertext only on the wire, the ratchet tree in
/// Welcome messages, two past epochs kept, and a sender ratchet that accepts messages up to 16
/// generations late and skips at most 1,000.
fn create_config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(SUITE)
        .capabilities(capabilities())
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(2)
        .sender_ratchet_configuration(SenderRatchetConfiguration::new(16, 1000))
        .build()
}

/// Every leaf lists the last-resort extension, so a last-resort key package validates.
fn capabilities() -> Capabilities {
    Capabilities::builder()
        .extensions(vec![ExtensionType::LastResort])
        .build()
}

fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(2)
        .sender_ratchet_configuration(SenderRatchetConfiguration::new(16, 1000))
        .build()
}

/// A fresh Ed25519 signature key pair, serialized as the 32 byte private seed followed by the 32
/// byte public key. The bytes are secret.
pub fn generate_signature_keypair() -> Result<Vec<u8>, MlsError> {
    let mut seed = [0u8; 32];
    random(&mut seed)?;
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&seed);
    out.extend_from_slice(&public);
    seed.fill(0);
    Ok(out)
}

/// Checks a serialized key pair (its public half must belong to its private half) and returns
/// the two halves.
pub(crate) fn read_keypair(keypair: &[u8]) -> Result<([u8; 32], [u8; 32]), MlsError> {
    let pair: [u8; 64] = array(keypair, "a signature key pair")?;
    let (private, public) = pair.split_at(32);
    let private: [u8; 32] = array(private, "a signature key pair")?;
    let public: [u8; 32] = array(public, "a signature key pair")?;
    if SigningKey::from_bytes(&private).verifying_key().to_bytes() != public {
        return Err(MlsError::Input("the key pair's halves do not match".into()));
    }
    Ok((private, public))
}

/// The 32 byte Ed25519 public key of a serialized key pair.
pub fn signature_public_key(keypair: &[u8]) -> Result<Vec<u8>, MlsError> {
    let (mut private, public) = read_keypair(keypair)?;
    private.fill(0);
    Ok(public.to_vec())
}

/// The MLS client of one device: its provider storage (every group's state and the private keys
/// of unused key packages), its signer, and the credential `user_id:device_id`.
pub struct MlsClient {
    provider: Provider,
    signer: SignatureKeyPair,
    /// The serialized key pair, kept for `save`; overwritten with zeros on drop.
    keypair: [u8; 64],
    user_id: String,
    device_id: String,
    /// Groups loaded from the storage, which every change writes through to.
    groups: HashMap<Vec<u8>, MlsGroup>,
}

/// Best effort: the compiler may keep other copies, and the provider storage is not cleared.
/// The signer itself zeroizes its private key on drop (openmls_basic_credential).
impl Drop for MlsClient {
    fn drop(&mut self) {
        self.keypair.fill(0);
        std::hint::black_box(&self.keypair);
    }
}

/// Shows the device and the number of loaded groups; never the signer or the storage.
impl std::fmt::Debug for MlsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MlsClient")
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("loaded_groups", &self.groups.len())
            .finish_non_exhaustive()
    }
}

fn state_err(what: &str, e: impl std::fmt::Display) -> MlsError {
    MlsError::State(format!("{what}: {e}"))
}

fn group_id_bytes(group_id: &str) -> Result<Vec<u8>, MlsError> {
    unb64(group_id, "group_id")
}

/// Decodes a base64 MLS message no larger than the delivery service accepts.
fn decode_message(text: &str, what: &str) -> Result<MlsMessageIn, MlsError> {
    if text.len() > MAX_MESSAGE_B64 {
        return Err(MlsError::Input(format!(
            "{what} is larger than {MAX_MESSAGE_B64} bytes of base64"
        )));
    }
    let bytes = unb64(text, what)?;
    MlsMessageIn::tls_deserialize_exact(bytes.as_slice())
        .map_err(|e| MlsError::Codec(format!("{what}: {e}")))
}

fn serialize(message: &MlsMessageOut) -> Result<String, MlsError> {
    message
        .tls_serialize_detached()
        .map(|b| b64(&b))
        .map_err(|e| MlsError::Codec(e.to_string()))
}

/// The device a credential names, refusing anything but a basic credential `user_id:device_id`.
fn dev_of(credential: &Credential) -> Result<Dev, MlsError> {
    let basic = BasicCredential::try_from(credential.clone())
        .map_err(|_| MlsError::Untrusted("not a basic credential".into()))?;
    let (user_id, device_id) = split_identity(basic.identity())?;
    Ok(Dev { user_id, device_id })
}

/// The group with this id, loaded from the storage into the cache on first use.
fn group_in<'a>(
    groups: &'a mut HashMap<Vec<u8>, MlsGroup>,
    provider: &Provider,
    id: &[u8],
) -> Result<&'a mut MlsGroup, MlsError> {
    // A change was undone since the groups were loaded: any of them may hold part of it.
    if provider.storage().take_stale() {
        groups.clear();
    }
    if !groups.contains_key(id) {
        let loaded = MlsGroup::load(provider.storage(), &GroupId::from_slice(id))
            .map_err(|e| state_err("loading the group", e))?
            .ok_or(MlsError::UnknownGroup)?;
        groups.insert(id.to_vec(), loaded);
    }
    groups.get_mut(id).ok_or(MlsError::UnknownGroup)
}

/// Runs `f` as one change of the storage (`Store::begin`): its writes are kept when it succeeds,
/// and undone when it fails, returns early or panics. An undone change marks the loaded groups
/// stale, so [`group_in`] drops them before the next use.
fn atomic<T>(
    store: &Store,
    what: &str,
    f: impl FnOnce() -> Result<T, MlsError>,
) -> Result<T, MlsError> {
    let change = store.begin().map_err(|e| state_err(what, e))?;
    match f() {
        Ok(out) => {
            change.commit().map_err(|e| state_err(what, e))?;
            Ok(out)
        }
        Err(e) => {
            change.rollback().map_err(|e| state_err(what, e))?;
            Err(e)
        }
    }
}

/// Minimal reader over a saved state: every read checks the remaining length.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], MlsError> {
        if n > self.rest.len() {
            return Err(MlsError::Codec("the saved state is truncated".into()));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<usize, MlsError> {
        let bytes: [u8; 4] = array(self.take(4)?, "a length")?;
        usize::try_from(u32::from_be_bytes(bytes))
            .map_err(|_| MlsError::Codec("a length is too large".into()))
    }

    fn field(&mut self) -> Result<&'a [u8], MlsError> {
        let n = self.u32()?;
        self.take(n)
    }
}

fn put_field(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), MlsError> {
    let n = u32::try_from(bytes.len())
        .map_err(|_| MlsError::State("a stored value exceeds 4 GiB".into()))?;
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// The member at a leaf index of the group's current tree.
fn member_at(group: &MlsGroup, index: LeafNodeIndex) -> Result<Member, MlsError> {
    let member = group
        .members()
        .find(|m| m.index == index)
        .ok_or_else(|| MlsError::State("a removed leaf is empty".into()))?;
    let dev = dev_of(&member.credential)?;
    Ok(Member {
        user_id: dev.user_id,
        device_id: dev.device_id,
        signature_key: b64(&member.signature_key),
    })
}

/// Builds and stages a commit of exactly these adds and removes: the group's proposal store is
/// not consumed, and the staged commit is checked to hold only the proposals made here (count and
/// kinds) before it is returned. The CommitOut lists the adds and removes read back from the
/// staged commit, not from the arguments. The commit stays pending until it is merged or
/// cleared, and no other commit is built meanwhile (`State`): it would replace the first.
fn commit_own(
    group: &mut MlsGroup,
    provider: &Provider,
    signer: &SignatureKeyPair,
    adds: Vec<KeyPackage>,
    removes: Vec<LeafNodeIndex>,
) -> Result<CommitOut, MlsError> {
    if group.pending_commit().is_some() {
        return Err(MlsError::State(
            "a commit is pending: merge_pending_commit or clear_pending_commit it first".into(),
        ));
    }
    let (want_adds, want_removes) = (adds.len(), removes.len());
    let epoch = group.epoch().as_u64();
    let bundle = group
        .commit_builder()
        .consume_proposal_store(false)
        .force_self_update(true)
        .propose_adds(adds)
        .propose_removals(removes)
        .load_psks(provider.storage())
        .map_err(|e| state_err("building the commit", e))?
        .build(provider.rand(), provider.crypto(), signer, |_| true)
        .map_err(|e| state_err("building the commit", e))?
        .stage_commit(provider)
        .map_err(|e| state_err("staging the commit", e))?;
    let read_back = (|| {
        let staged = group
            .pending_commit()
            .ok_or_else(|| MlsError::State("no pending commit".into()))?;
        let kinds: Vec<ProposalType> = staged
            .queued_proposals()
            .map(|q| q.proposal().proposal_type())
            .collect();
        let adds_seen = kinds.iter().filter(|k| **k == ProposalType::Add).count();
        let removes_seen = kinds.iter().filter(|k| **k == ProposalType::Remove).count();
        if kinds.len() != want_adds + want_removes
            || adds_seen != want_adds
            || removes_seen != want_removes
        {
            return Err(MlsError::State(
                "the commit holds proposals this call did not make".into(),
            ));
        }
        let added = staged
            .add_proposals()
            .map(|p| dev_of(p.add_proposal().key_package().leaf_node().credential()))
            .collect::<Result<Vec<_>, _>>()?;
        let removed = staged
            .remove_proposals()
            .map(|p| member_at(group, p.remove_proposal().removed()))
            .map(|m| {
                m.map(|m| Dev {
                    user_id: m.user_id,
                    device_id: m.device_id,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((added, removed))
    })();
    let (added, removed) = match read_back {
        Ok(lists) => lists,
        Err(e) => {
            group
                .clear_pending_commit(provider.storage())
                .map_err(|e| state_err("clearing the commit", e))?;
            return Err(e);
        }
    };
    let welcome = bundle.to_welcome_msg().map(|w| serialize(&w)).transpose()?;
    let commit_bytes = bundle
        .commit()
        .tls_serialize_detached()
        .map_err(|e| MlsError::Codec(e.to_string()))?;
    provider
        .storage()
        .push_own_commit(group.group_id().as_slice(), &Sha256::digest(&commit_bytes))
        .map_err(|e| state_err("recording the commit", e))?;
    Ok(CommitOut {
        commit: serialize(bundle.commit())?,
        welcome,
        epoch,
        added,
        removed,
    })
}

/// Refuses a commit whose UpdatePath leaf changes the committer's credential or signature key.
/// OpenMLS 0.9.2 accepts both changes in a path (the leaf is signed by the new key, the commit by
/// the old), and no flow of DESIGN changes either through a path: a new key is a new device.
fn check_committer_leaf(
    group: &MlsGroup,
    sender: Option<LeafNodeIndex>,
    path_leaf: Option<&LeafNode>,
) -> Result<(), MlsError> {
    let (Some(index), Some(leaf)) = (sender, path_leaf) else {
        return Ok(());
    };
    let old = group
        .members()
        .find(|m| m.index == index)
        .ok_or_else(|| MlsError::State("the committer is not a member".into()))?;
    if *leaf.credential() != old.credential {
        return Err(MlsError::Untrusted(
            "the commit's path gives the committer another credential".into(),
        ));
    }
    if leaf.signature_key().as_slice() != old.signature_key.as_slice() {
        return Err(MlsError::Untrusted(
            "the commit's path gives the committer another signature key".into(),
        ));
    }
    Ok(())
}

/// The leaf of the member that is this device.
fn leaf_of(group: &MlsGroup, dev: &Dev) -> Result<LeafNodeIndex, MlsError> {
    group
        .members()
        .find(|m| dev_of(&m.credential).is_ok_and(|d| d == *dev))
        .map(|m| m.index)
        .ok_or_else(|| MlsError::State(format!("device {} is not a member", dev.device_id)))
}

impl MlsClient {
    /// A client for the device, signing with `keypair` (from [`generate_signature_keypair`]).
    pub fn create(keypair: &[u8], user_id: &str, device_id: &str) -> Result<MlsClient, MlsError> {
        credential_identity(user_id, device_id)?;
        let (mut private, public) = read_keypair(keypair)?;
        let signer = SignatureKeyPair::from_raw(
            SUITE.signature_algorithm(),
            private.to_vec(),
            public.to_vec(),
        );
        private.fill(0);
        Ok(MlsClient {
            provider: Provider::default(),
            signer,
            keypair: array(keypair, "a signature key pair")?,
            user_id: user_id.to_owned(),
            device_id: device_id.to_owned(),
            groups: HashMap::new(),
        })
    }

    /// Restores a client from [`MlsClient::save`]. A saved state cannot tell whether it is the
    /// latest one: loading an older save brings back keys the device had deleted, so the local
    /// store must keep only the latest save.
    ///
    /// The state ends with a SHA-256 digest, so a truncated or corrupted state is refused before
    /// anything in it is read. The digest is not a key: a state crafted with a matching digest
    /// is read, and a stored value that does not decode to the type OpenMLS asks for becomes an
    /// error when it is first used (see the storage of this crate), never a panic in a release
    /// build. One OpenMLS assertion stays reachable in debug builds only, for about 1 in 1,000
    /// crafted states driven after load: a stored tree of size 0 trips `debug_assert!(size > 0)`
    /// in openmls 0.9.2 `binary_tree/array_representation/treemath.rs:317`. The local store
    /// authenticates the state with AES-GCM (DESIGN 4.10.9).
    pub fn load(state: &[u8]) -> Result<MlsClient, MlsError> {
        let truncated = || MlsError::Codec("the saved state is truncated".into());
        let body_len = state.len().checked_sub(DIGEST).ok_or_else(truncated)?;
        let (body, digest) = state.split_at(body_len);
        if Sha256::digest(body).as_slice() != digest {
            return Err(MlsError::Codec("the saved state is corrupted".into()));
        }
        let mut r = Reader { rest: body };
        if r.take(STATE_MAGIC.len())? != STATE_MAGIC {
            return Err(MlsError::Codec("not a saved sn-mls state".into()));
        }
        let keypair = r.field()?;
        let user_id =
            std::str::from_utf8(r.field()?).map_err(|_| MlsError::Codec("user_id".into()))?;
        let device_id =
            std::str::from_utf8(r.field()?).map_err(|_| MlsError::Codec("device_id".into()))?;
        let client = MlsClient::create(keypair, user_id, device_id)
            .map_err(|_| MlsError::Codec("the saved identity of the device is invalid".into()))?;
        let count = r.u32()?;
        if count > r.rest.len() / 8 {
            return Err(MlsError::Codec("the saved state is truncated".into()));
        }
        for _ in 0..count {
            let key = r.field()?.to_vec();
            let value = r.field()?;
            // OpenMLS stores JSON; refuse anything else at once. A value of the wrong type is
            // refused by the storage when it is first read.
            serde_json::from_slice::<serde::de::IgnoredAny>(value)
                .map_err(|_| MlsError::Codec("a stored value is not JSON".into()))?;
            client
                .provider
                .storage()
                .insert(key, value.to_vec())
                .map_err(|e| state_err("loading", e))?;
        }
        if !r.rest.is_empty() {
            return Err(MlsError::Codec("bytes after the saved state".into()));
        }
        Ok(client)
    }

    /// The whole client state. It is secret: it holds the private signature key, the private
    /// keys of unused key packages and the secrets of the epochs each group keeps.
    pub fn save(&self) -> Result<Vec<u8>, MlsError> {
        let entries = self
            .provider
            .storage()
            .entries()
            .map_err(|e| state_err("saving", e))?;
        let mut out = Vec::new();
        out.extend_from_slice(STATE_MAGIC);
        put_field(&mut out, &self.keypair)?;
        put_field(&mut out, self.user_id.as_bytes())?;
        put_field(&mut out, self.device_id.as_bytes())?;
        let count = u32::try_from(entries.len())
            .map_err(|_| MlsError::State("too many stored values".into()))?;
        out.extend_from_slice(&count.to_be_bytes());
        for (key, value) in &entries {
            put_field(&mut out, key)?;
            put_field(&mut out, value)?;
        }
        let digest = Sha256::digest(&out);
        out.extend_from_slice(&digest);
        Ok(out)
    }

    fn credential(&self) -> Result<CredentialWithKey, MlsError> {
        Ok(CredentialWithKey {
            credential: BasicCredential::new(credential_identity(&self.user_id, &self.device_id)?)
                .into(),
            signature_key: self.signer.public().into(),
        })
    }

    fn key_package(&self, last_resort: bool) -> Result<String, MlsError> {
        let mut builder = KeyPackage::builder().leaf_node_capabilities(capabilities());
        if last_resort {
            builder = builder.mark_as_last_resort();
        }
        let bundle = builder
            .build(SUITE, &self.provider, &self.signer, self.credential()?)
            .map_err(|e| state_err("building a key package", e))?;
        serialize(&MlsMessageOut::from(bundle.key_package().clone()))
    }

    /// `count` one-time key packages, each an MLSMessage in base64: JSON ["<b64>", ...]. Their
    /// private keys stay in this client until a Welcome consumes them.
    pub fn new_key_packages(&mut self, count: u32) -> Result<String, MlsError> {
        if count > MAX_KEY_PACKAGES {
            return Err(MlsError::Input(format!(
                "at most {MAX_KEY_PACKAGES} key packages per call"
            )));
        }
        let packages = (0..count)
            .map(|_| self.key_package(false))
            .collect::<Result<Vec<_>, _>>()?;
        to_json(&packages)
    }

    /// The last-resort key package, kept after use, as a JSON string "<b64>".
    pub fn new_last_resort_key_package(&mut self) -> Result<String, MlsError> {
        to_json(&self.key_package(true)?)
    }

    /// A new group with this device as its only member; returns the group id in base64.
    pub fn create_group(&mut self) -> Result<String, MlsError> {
        let credential = self.credential()?;
        let group = atomic(self.provider.storage(), "creating the group", || {
            MlsGroup::new(&self.provider, &self.signer, &create_config(), credential)
                .map_err(|e| state_err("creating the group", e))
        })?;
        let id = group.group_id().as_slice().to_vec();
        let out = b64(&id);
        self.groups.insert(id, group);
        Ok(out)
    }

    /// Before adding, checks every key package: its user's directory has the pinned identity key, the device's certificate
    /// verifies under it and is valid at now_ms, and the key package's leaf signature key and credential match the device.
    /// Err(Untrusted) names the first failure. JSON shapes are listed under this block.
    ///
    /// Also refuses a directory with `rotation_due` set (DESIGN 4.10.2), more than 64 adds, and a
    /// device named twice. The commit stays pending until [`MlsClient::merge_pending_commit`].
    pub fn add_devices(
        &mut self,
        group_id: &str,
        key_packages_json: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        let id = group_id_bytes(group_id)?;
        let entries: Vec<KeyPackageEntry> = from_json(key_packages_json, "key_packages_json")?;
        let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
        let pins: Pins = from_json(pins_json, "pins_json")?;
        if entries.is_empty() || entries.len() > MAX_ADDS_PER_COMMIT {
            return Err(MlsError::Input(format!(
                "between 1 and {MAX_ADDS_PER_COMMIT} key packages per commit"
            )));
        }
        let mut seen = HashSet::new();
        let mut packages = Vec::with_capacity(entries.len());
        for entry in &entries {
            if !seen.insert((entry.user_id.as_str(), entry.device_id.as_str())) {
                return Err(MlsError::Input(format!(
                    "device {} is named twice",
                    clip(&entry.device_id)
                )));
            }
            packages.push(self.checked_key_package(entry, &directories, &pins, now_ms)?);
        }
        let Self {
            provider,
            signer,
            groups,
            ..
        } = self;
        let out = atomic(provider.storage(), "adding", || {
            let group = group_in(groups, provider, &id)?;
            let out = commit_own(group, provider, signer, packages, Vec::new())?;
            if out.welcome.is_none() {
                return Err(MlsError::State("an add made no welcome".into()));
            }
            Ok(out)
        })?;
        to_json(&out)
    }

    /// The member checks of DESIGN 4.10.2 for one key package entry.
    fn checked_key_package(
        &self,
        entry: &KeyPackageEntry,
        directories: &[Directory],
        pins: &Pins,
        now_ms: i64,
    ) -> Result<KeyPackage, MlsError> {
        let who = member_label(&entry.user_id, &entry.device_id);
        let untrusted = |why: &str| MlsError::Untrusted(format!("{who}: {why}"));
        let certified = certified_device_key(
            &entry.user_id,
            &entry.device_id,
            directories,
            pins,
            now_ms,
            Leaf::Added,
        )?;
        let message = decode_message(&entry.key_package, "key_package")?;
        let MlsMessageBodyIn::KeyPackage(package) = message.extract() else {
            return Err(MlsError::Input(format!("{who}: not a key package")));
        };
        let package = package
            .validate(self.provider.crypto(), ProtocolVersion::Mls10)
            .map_err(|e| {
                MlsError::Crypto(format!("{who}: the key package does not verify: {e}"))
            })?;
        if u16::from(package.ciphersuite()) != CIPHERSUITE {
            return Err(untrusted("the key package's cipher suite is not 0x0001"));
        }
        let leaf = package.leaf_node();
        let basic = BasicCredential::try_from(leaf.credential().clone())
            .map_err(|_| untrusted("the key package's credential is not basic"))?;
        leaf_matches_device(
            &entry.user_id,
            &entry.device_id,
            leaf.signature_key().as_slice(),
            basic.identity(),
            &certified,
        )?;
        Ok(package)
    }

    /// Removes the devices' leaves in one commit; the CommitOut has no welcome. The commit stays
    /// pending until [`MlsClient::merge_pending_commit`].
    pub fn remove_devices(
        &mut self,
        group_id: &str,
        devices_json: &str,
    ) -> Result<String, MlsError> {
        let id = group_id_bytes(group_id)?;
        let devices: Vec<Dev> = from_json(devices_json, "devices_json")?;
        if devices.is_empty() {
            return Err(MlsError::Input("no device to remove".into()));
        }
        for dev in &devices {
            credential_identity(&dev.user_id, &dev.device_id)?;
        }
        let Self {
            provider,
            signer,
            groups,
            ..
        } = self;
        let out = atomic(provider.storage(), "removing", || {
            let group = group_in(groups, provider, &id)?;
            let mut leaves = Vec::with_capacity(devices.len());
            for dev in &devices {
                leaves.push(leaf_of(group, dev)?);
            }
            commit_own(group, provider, signer, Vec::new(), leaves)
        })?;
        to_json(&out)
    }

    /// Removes the device's old leaf and adds its new key package in one commit, for the rejoin
    /// of a device that lost its group state (DESIGN 4.10.6). The member checks are those of
    /// [`MlsClient::add_devices`], made on the new key package; the device must be a member now,
    /// and cannot be this device. The CommitOut names the device in both `added` and `removed`,
    /// which is how the declared lists carry it. The commit stays pending until
    /// [`MlsClient::merge_pending_commit`].
    pub fn readd_device(
        &mut self,
        group_id: &str,
        device_json: &str,
        key_package_b64: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        let id = group_id_bytes(group_id)?;
        let dev: Dev = from_json(device_json, "device_json")?;
        credential_identity(&dev.user_id, &dev.device_id)?;
        if dev.user_id == self.user_id && dev.device_id == self.device_id {
            return Err(MlsError::Input(
                "a device cannot re-add itself: it has no state to lose".into(),
            ));
        }
        let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
        let pins: Pins = from_json(pins_json, "pins_json")?;
        let entry = KeyPackageEntry {
            user_id: dev.user_id.clone(),
            device_id: dev.device_id.clone(),
            key_package: key_package_b64.to_owned(),
        };
        let package = self.checked_key_package(&entry, &directories, &pins, now_ms)?;
        let Self {
            provider,
            signer,
            groups,
            ..
        } = self;
        let out = atomic(provider.storage(), "re-adding", || {
            let group = group_in(groups, provider, &id)?;
            let leaf = leaf_of(group, &dev)?;
            let out = commit_own(group, provider, signer, vec![package], vec![leaf])?;
            if out.welcome.is_none() {
                return Err(MlsError::State("a re-add made no welcome".into()));
            }
            Ok(out)
        })?;
        to_json(&out)
    }

    /// A commit that proposes nothing and refreshes this device's leaf key and the path above
    /// it, so a key an attacker took earlier stops reading (post compromise security). No
    /// welcome. The commit stays pending until [`MlsClient::merge_pending_commit`].
    pub fn self_update(&mut self, group_id: &str) -> Result<String, MlsError> {
        let id = group_id_bytes(group_id)?;
        let Self {
            provider,
            signer,
            groups,
            ..
        } = self;
        let out = atomic(provider.storage(), "updating", || {
            let group = group_in(groups, provider, &id)?;
            commit_own(group, provider, signer, Vec::new(), Vec::new())
        })?;
        to_json(&out)
    }

    /// Applies this client's own pending commit, once the delivery service accepted it. `State`
    /// when nothing is pending: a received commit merged meanwhile dropped this client's own
    /// (OpenMLS 0.9.2 `processing.rs` line 558), so the caller learns its commit lost.
    pub fn merge_pending_commit(&mut self, group_id: &str) -> Result<(), MlsError> {
        let id = group_id_bytes(group_id)?;
        let Self {
            provider, groups, ..
        } = self;
        atomic(provider.storage(), "merging the commit", || {
            let group = group_in(groups, provider, &id)?;
            if group.pending_commit().is_none() {
                return Err(MlsError::State(
                    "no commit of this device is pending: a received commit replaced it".into(),
                ));
            }
            group
                .merge_pending_commit(&*provider)
                .map_err(|e| state_err("merging the commit", e))
        })
    }

    /// Drops this client's own pending commit, after the delivery service refused it. Ok when
    /// nothing is pending: clearing is idempotent.
    pub fn clear_pending_commit(&mut self, group_id: &str) -> Result<(), MlsError> {
        let id = group_id_bytes(group_id)?;
        let Self {
            provider, groups, ..
        } = self;
        let store = provider.storage();
        atomic(store, "clearing the commit", || {
            let group = group_in(groups, provider, &id)?;
            if group.pending_commit().is_none() {
                return Ok(());
            }
            group
                .clear_pending_commit(store)
                .map_err(|e| state_err("clearing the commit", e))?;
            // The newest own commit digest is the cleared commit's: it never comes back.
            store
                .pop_own_commit(&id)
                .map_err(|e| state_err("clearing the commit", e))
        })
    }

    /// Joins a group from a Welcome addressed to one of this client's key packages, after
    /// checking every member the Welcome's tree holds.
    ///
    /// Once OpenMLS has staged the Welcome, and before the group is kept, every member leaf is
    /// checked through the functions `add_devices` uses. The leaves of `added_devices` (the
    /// devices the server's view says the commit that made this Welcome adds, this device
    /// included) get every check a key package gets: the user's directory in `directories_json`
    /// has the identity key the user's pin in `pins_json` holds and `rotation_due` false, the
    /// device's certificate verifies under it at `now_ms`, the leaf's signature key is the
    /// certified one and its credential is exactly `user_id:device_id`. This device's own leaf
    /// gets them in any case. Every other leaf gets the same checks except two: an expired
    /// certificate and a rotation due are tolerated, as the members in the group tolerate them;
    /// the certificate must still verify under the pinned key. The split comes from the
    /// server's view: a member colluding with the server can present a device with a rotation
    /// due or an expired certificate as one already in the group, and a rejoin after a refused
    /// commit lets such a leaf through the same lenient path. `added_devices` must be a
    /// non-empty sub-multiset of `expected_devices` holding this device, else `Input`. Any
    /// failure of the checks is `Untrusted`, and so is a member whose directory or pin is
    /// missing: the caller fetches the directory of every member first (the server's
    /// conversation view lists them). A member revoked on the server but still a leaf is absent
    /// from its directory, so the join is refused until the members commit its removal (the
    /// server holds application messages back until they do); the caller then asks for the
    /// Welcome again through a rejoin.
    ///
    /// A refused Welcome keeps nothing: every storage change of the join is journalled and
    /// undone, so no group is written and the one-time key package that the genuine Welcome
    /// needs is not spent. Joined lists every member with its signature key.
    ///
    /// The caller names what it expects, from the server's conversation view: the group id, the
    /// group's current epoch, and the device ids of the current leaves, the joining device
    /// included. The Welcome's group id must be `expected_group_id`, its epoch must equal
    /// `expected_epoch` and its roster's device ids must equal `expected_devices` as a
    /// multiset, else `Untrusted`; the epoch is compared before anything is written. With an
    /// honest server this refuses a Welcome for a group a member built itself under the real
    /// group's id at another epoch or with another roster. A fork at the real epoch with the
    /// real roster still joins: nothing in MLS tells it apart, but it is recoverable, since the
    /// device cannot read the real group's traffic (`State`) and rejoins at a later real epoch.
    /// A server that colludes with such a member can name any epoch and roster.
    ///
    /// The client records, per group id, the highest epoch it ever held, and keeps that record
    /// after [`MlsClient::forget_group`] and after a replacement (it is saved with the state). A
    /// Welcome whose epoch is not strictly above it is `Untrusted`. The record gives replay
    /// protection against older Welcomes (a last-resort key package opens every Welcome made for
    /// it), nothing more. A group id never held has no record: a replay on a first join is
    /// refused only when the expected epoch or roster no longer matches, which a malicious
    /// server can defeat.
    ///
    /// A Welcome for a group this client holds, such as the Welcome of a rejoin after a refused
    /// commit, replaces the stored copy only when every check above passed: the old copy is
    /// deleted in the same journalled change, so a refused Welcome leaves a healthy group as it
    /// was.
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature is DESIGN 4.2.14's, the Welcome and what the caller expects of it"
    )]
    pub fn join(
        &mut self,
        welcome_b64: &str,
        expected_group_id: &str,
        expected_epoch: u64,
        expected_devices: &[String],
        added_devices: &[String],
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        let expected_id = group_id_bytes(expected_group_id)?;
        let expected_ids = sorted_ids(expected_devices.iter().map(String::as_str))?;
        let added_ids = sorted_ids(added_devices.iter().map(String::as_str))?;
        let own_device = parse_id(&self.device_id, "device_id")?;
        if !added_ids.contains(&own_device) {
            return Err(MlsError::Input(
                "added_devices must hold the joining device".into(),
            ));
        }
        if !sub_multiset(&added_ids, &expected_ids) {
            return Err(MlsError::Input(
                "added_devices must be among expected_devices".into(),
            ));
        }
        let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
        let pins: Pins = from_json(pins_json, "pins_json")?;
        let message = decode_message(welcome_b64, "welcome")?;
        let MlsMessageBodyIn::Welcome(welcome) = message.extract() else {
            return Err(MlsError::Input("not a welcome".into()));
        };
        let Self {
            provider,
            groups,
            user_id,
            device_id,
            ..
        } = self;
        let own = credential_identity(user_id, device_id)?;
        let store = provider.storage();
        let (group, members) = atomic(store, "joining", || {
            // Decrypting the GroupInfo needs the key package's secret, and OpenMLS 0.9.2 deletes
            // a one-time key package while it reads it (creation.rs, keys_for_welcome): that
            // deletion is journalled and undone on a refusal. The group id and the epoch are
            // compared as soon as the GroupInfo is readable, before the Welcome is staged.
            let builder = StagedWelcome::build_from_welcome(&*provider, &join_config(), welcome)
                .map_err(|e| state_err("reading the welcome", e))?;
            let unverified = builder.processed_welcome().unverified_group_info();
            expect_group(
                unverified.group_id().as_slice(),
                unverified.epoch().as_u64(),
                &expected_id,
                expected_epoch,
            )?;
            // replace_old_group only lets the Welcome be staged while an older copy of the group
            // is stored; that copy is deleted below, once the roster passed.
            let staged = builder
                .replace_old_group()
                .build()
                .map_err(|e| state_err("reading the welcome", e))?;
            let context = staged.group_context();
            let id = context.group_id().as_slice().to_vec();
            let epoch = context.epoch().as_u64();
            expect_group(&id, epoch, &expected_id, expected_epoch)?;
            let held = MlsGroup::load(store, context.group_id())
                .map_err(|e| state_err("loading the group", e))?;
            let floor = store
                .high_epoch(&id)
                .map_err(|e| state_err("joining", e))?
                .max(held.as_ref().map(|g| g.epoch().as_u64()));
            if let Some(floor) = floor
                && epoch <= floor
            {
                return Err(MlsError::Untrusted(format!(
                    "the welcome's epoch {epoch} is not newer than epoch {floor}, which this device held"
                )));
            }
            let members = staged
                .members()
                .map(|m| {
                    // The leaves the server's view names as added, and the joining device's own
                    // leaf, are checked as added ones; every other leaf as a member already.
                    let added = BasicCredential::try_from(m.credential.clone())
                        .ok()
                        .is_some_and(|basic| {
                            basic.identity() == own.as_slice()
                                || split_identity(basic.identity())
                                    .ok()
                                    .and_then(|(_, device)| parse_id(&device, "device_id").ok())
                                    .is_some_and(|device| added_ids.contains(&device))
                        });
                    let kind = if added { Leaf::Added } else { Leaf::Existing };
                    checked_leaf(
                        &m.credential,
                        &m.signature_key,
                        &directories,
                        &pins,
                        now_ms,
                        kind,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let roster = sorted_ids(members.iter().map(|m| m.device_id.as_str()))?;
            if roster != expected_ids {
                return Err(MlsError::Untrusted(format!(
                    "the welcome's members differ from the expected ones: it holds {}, the caller expects {}",
                    list(&roster),
                    list(&expected_ids)
                )));
            }
            if let Some(mut old) = held {
                old.delete(store)
                    .map_err(|e| state_err("deleting the old group", e))?;
                store
                    .clear_own_commits(&id)
                    .map_err(|e| state_err("deleting the old group", e))?;
            }
            store
                .raise_high_epoch(&id, epoch)
                .map_err(|e| state_err("joining", e))?;
            let group = staged
                .into_group(&*provider)
                .map_err(|e| state_err("joining the group", e))?;
            Ok((group, members))
        })?;
        let id = group.group_id().as_slice().to_vec();
        let joined = Joined {
            group_id: b64(&id),
            epoch: group.epoch().as_u64(),
            members,
        };
        groups.insert(id, group);
        to_json(&joined)
    }

    /// An application message for the group at its current epoch.
    pub fn encrypt(&mut self, group_id: &str, plaintext: &[u8]) -> Result<String, MlsError> {
        let id = group_id_bytes(group_id)?;
        let Self {
            provider,
            signer,
            groups,
            ..
        } = self;
        let group = group_in(groups, provider, &id)?;
        let message = group
            .create_message(&*provider, &*signer, plaintext)
            .map_err(|e| state_err("encrypting", e))?;
        to_json(&Encrypted {
            mls_message: serialize(&message)?,
            epoch: group.epoch().as_u64(),
        })
    }

    /// Reads one message of a group, and checks and applies a commit within the same call: no
    /// staged commit outlives it.
    ///
    /// An application message gives its sender and plaintext; the declaration arguments are not
    /// read and may be empty (`&[]`, `"[]"`, `"{}"`).
    ///
    /// A commit is checked in this order and applied only when every check passes:
    ///
    /// 1. Before OpenMLS sees the message, from the arguments alone: the declared lists hold
    ///    canonical decimal device ids, the directories and pins parse, and every declared add is
    ///    a device that a directory of `directories_json` lists, for a user `pins_json` pins. A
    ///    failure is `Input` and changes nothing, so the caller fetches what is missing and calls
    ///    again with the same message.
    /// 2. OpenMLS decrypts, verifies and stages the commit.
    /// 3. The commit holds only Add, Remove and Update proposals; its UpdatePath leaves the
    ///    committer's credential and signature key as they were, since no flow changes them
    ///    through a path; the device ids it adds and removes, read from the staged commit, equal
    ///    the declared lists as multisets (order does not matter, a duplicate does, a re-added
    ///    device is in both); and every leaf it adds passes the checks `add_devices` runs on the
    ///    adding side, through the same functions: the pin equals the directory's identity key,
    ///    `rotation_due` is false, the device's certificate verifies under the pinned key at
    ///    `now_ms`, the leaf's signature key is the certified one and its credential is exactly
    ///    `user_id:device_id`. A failure is `Untrusted`.
    /// 4. The commit is merged. A pending commit of this client's own is dropped with it: the
    ///    delivery service took the received commit instead.
    ///
    /// What each result means, so a device always knows where it stands:
    ///
    /// - `{"kind":"application"}`: a message read. `{"kind":"commit"}`: a commit checked and
    ///   merged; this client's own pending commit, if any, is dropped.
    /// - `{"kind":"own"}`: this client's own message or one of its last 8 own commits in the
    ///   group, sent back by the delivery service; nothing changed. A commit of its own still
    ///   pending is merged by the caller with `merge_pending_commit`. The digests go with the
    ///   group's state on eviction, `forget_group` and a replacement.
    /// - `{"kind":"evicted"}`: a commit that passed every check removed this device. The group's
    ///   state is forgotten and the epoch it reached is kept, as by `forget_group`.
    /// - `NotAccepted`: a proposal. sn-mls never accepts one and never stores it, so no member
    ///   can get a proposal into another device's commit; retrying changes nothing.
    /// - `Input`: a missing or malformed argument, the message itself included, so a message
    ///   the delivery service mangled is `Input` too. Nothing changed; the caller fetches what is
    ///   missing and calls again, at most 3 times, then treats it as `State` and requests a
    ///   rejoin.
    /// - For a commit, any other error (`Untrusted` from the checks, `State` when OpenMLS
    ///   refuses it, a bad path or confirmation tag among them, `Codec`, `UnknownGroup`) means
    ///   this device did not apply a commit the others applied: it is now behind and requests a
    ///   rejoin.
    ///
    /// What a refusal leaves behind: nothing. Every storage write the call made is journalled
    /// and rolled back, the sender ratchet generation that OpenMLS 0.9.2 writes once a message
    /// is verified (`processing.rs`, `process_unverified_message`) included, and the cached
    /// group is dropped, so the stored group, its epoch, its ratchets and any pending commit of
    /// this client are as they were before the call, and the same message can be processed
    /// again.
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature is DESIGN 4.2.14's, the message and its declaration"
    )]
    pub fn process(
        &mut self,
        mls_message_b64: &str,
        declared_adds: &[String],
        declared_removes: &[String],
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        self.process_with(
            mls_message_b64,
            || Ok((declared_adds.to_vec(), declared_removes.to_vec())),
            directories_json,
            pins_json,
            now_ms,
        )
    }

    /// [`MlsClient::process`] with the declared lists read only for a handshake message.
    pub(crate) fn process_with(
        &mut self,
        mls_message_b64: &str,
        declared: impl FnOnce() -> Result<(Vec<String>, Vec<String>), MlsError>,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        let message = decode_message(mls_message_b64, "mls_message")?;
        let digest = Sha256::digest(unb64(mls_message_b64, "mls_message")?);
        let protocol = message
            .try_into_protocol_message()
            .map_err(|_| MlsError::Input("not a group message".into()))?;
        let id = protocol.group_id().as_slice().to_vec();
        // The echo of one of this client's last own commits, merged or not: OpenMLS 0.9.2
        // refuses a commit of an epoch the group has left, so it is recognised by its bytes.
        let own = self
            .provider
            .storage()
            .own_commits(&id)
            .map_err(|e| state_err("processing", e))?;
        if own.iter().any(|own| own.as_slice() == digest.as_slice()) {
            let epoch = self.epoch(&b64(&id))?;
            return to_json(&Processed::Own {
                group_id: b64(&id),
                epoch,
            });
        }
        let declaration = if protocol.is_handshake_message() {
            let (adds, removes) = declared()?;
            Some(Declaration::read(
                &adds,
                &removes,
                directories_json,
                pins_json,
                now_ms,
            )?)
        } else {
            None
        };
        let Self {
            provider, groups, ..
        } = self;
        // Every write the call makes is undone when it fails, so a refused message leaves the
        // storage exactly as it was.
        let processed = atomic(provider.storage(), "processing", || {
            let group = group_in(groups, provider, &id)?;
            Self::process_in(group, provider, protocol, declaration.as_ref())
        })?;
        if matches!(processed, Processed::Evicted { .. }) {
            groups.remove(&id);
        }
        to_json(&processed)
    }

    fn process_in(
        group: &mut MlsGroup,
        provider: &Provider,
        protocol: ProtocolMessage,
        declaration: Option<&Declaration>,
    ) -> Result<Processed, MlsError> {
        let message_epoch = protocol.epoch().as_u64();
        let processed = group
            .process_message(provider, protocol)
            .map_err(|e| state_err("processing", e))?;
        let sender = processed.credential().clone();
        let sender_leaf = match processed.sender() {
            Sender::Member(index) => Some(*index),
            _ => None,
        };
        match processed.into_content() {
            ProcessedMessageContent::ApplicationMessage(app) => Ok(Processed::Application {
                sender: dev_of(&sender)?,
                plaintext: b64(&app.into_bytes()),
            }),
            ProcessedMessageContent::ProposalMessage(_) => Err(MlsError::NotAccepted(
                "proposals are not accepted: sn-mls commits only its own adds and removes".into(),
            )),
            // A message of this device sent back by the delivery service: the sender already
            // holds its effect (DESIGN 4.10.4 answers the sender with the seq). OpenMLS 0.9.2
            // surfaces it from the sender data before touching any ratchet. The result names
            // the epoch the message was sent at, which the group may have left since.
            ProcessedMessageContent::OwnPrivateMessage => Ok(Processed::Own {
                group_id: b64(group.group_id().as_slice()),
                epoch: message_epoch,
            }),
            ProcessedMessageContent::OwnPendingCommit => Ok(Processed::Own {
                group_id: b64(group.group_id().as_slice()),
                epoch: group.epoch().as_u64(),
            }),
            ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
                Err(MlsError::Untrusted("external joins are not used".into()))
            }
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                if let Some(kind) = staged.queued_proposals().find_map(|q| {
                    let kind = q.proposal().proposal_type();
                    (!matches!(
                        kind,
                        ProposalType::Add | ProposalType::Remove | ProposalType::Update
                    ))
                    .then_some(kind)
                }) {
                    return Err(MlsError::Untrusted(format!(
                        "the commit carries a {kind:?} proposal, which sn-mls never accepts"
                    )));
                }
                check_committer_leaf(group, sender_leaf, staged.update_path_leaf_node())?;
                let declaration = declaration
                    .ok_or_else(|| MlsError::State("a commit came without a declaration".into()))?;
                let removed = staged
                    .remove_proposals()
                    .map(|p| member_at(group, p.remove_proposal().removed()))
                    .collect::<Result<Vec<_>, _>>()?;
                let leaves: Vec<LeafNode> = staged
                    .add_proposals()
                    .map(|p| p.add_proposal().key_package().leaf_node().clone())
                    .collect();
                let added = declaration.check(&leaves, &removed)?;
                let evicted = staged.self_removed();
                group
                    .merge_staged_commit(provider, *staged)
                    .map_err(|e| state_err("applying the commit", e))?;
                let epoch = group.epoch().as_u64();
                let group_id = b64(group.group_id().as_slice());
                if evicted {
                    let store = provider.storage();
                    store
                        .raise_high_epoch(group.group_id().as_slice(), epoch)
                        .map_err(|e| state_err("forgetting the group", e))?;
                    group
                        .delete(store)
                        .map_err(|e| state_err("forgetting the group", e))?;
                    store
                        .clear_own_commits(group.group_id().as_slice())
                        .map_err(|e| state_err("forgetting the group", e))?;
                    return Ok(Processed::Evicted { group_id, epoch });
                }
                Ok(Processed::Commit {
                    group_id,
                    epoch,
                    added,
                    removed,
                })
            }
        }
    }

    /// The group's members: [{"user_id","device_id","signature_key"}].
    pub fn members(&self, group_id: &str) -> Result<String, MlsError> {
        let members = self.with_group(group_id, |group| {
            group
                .members()
                .map(|m| {
                    let dev = dev_of(&m.credential)?;
                    Ok(Member {
                        user_id: dev.user_id,
                        device_id: dev.device_id,
                        signature_key: b64(&m.signature_key),
                    })
                })
                .collect::<Result<Vec<_>, MlsError>>()
        })??;
        to_json(&members)
    }

    /// Removes one group's state from this client: what OpenMLS's `MlsGroup::delete` removes
    /// (the tree, the group context, the epoch secrets and message secrets, the own leaf, the
    /// proposals and the current epoch's encryption keys). The client's other groups, its key
    /// packages and its signature key stay. `UnknownGroup` when the client holds no such group.
    pub fn forget_group(&mut self, group_id: &str) -> Result<(), MlsError> {
        let id = group_id_bytes(group_id)?;
        let Self {
            provider, groups, ..
        } = self;
        let store = provider.storage();
        let deleted = atomic(store, "forgetting the group", || {
            let group = group_in(groups, provider, &id)?;
            store
                .raise_high_epoch(&id, group.epoch().as_u64())
                .map_err(|e| state_err("forgetting the group", e))?;
            group
                .delete(store)
                .map_err(|e| state_err("forgetting the group", e))?;
            store
                .clear_own_commits(&id)
                .map_err(|e| state_err("forgetting the group", e))
        });
        groups.remove(&id);
        deleted
    }

    pub fn epoch(&self, group_id: &str) -> Result<u64, MlsError> {
        self.with_group(group_id, |group| group.epoch().as_u64())
    }

    /// The code two users compare to check each other's identity keys against a forked rotation
    /// (DESIGN 4.10.2): 60 digits in 12 groups of five, separated by single spaces.
    ///
    /// It reads the group's leaves of both users. The identity key of each user, the client's
    /// own included, is that user's pin in `pins_json`: no pin, or a directory that shows another
    /// key, is `Untrusted`. The directories only supply certificates. Each leaf's signature key
    /// must carry, in `directories_json`, a certificate that is valid at `now_ms` and verifies
    /// under that key, else `Untrusted`; so does a user with no leaf, or one whose directories
    /// show two identity keys. A device the directory lists and the group does not hold changes
    /// nothing. With `H = SHA-256(b"sn-code-v1" || min(user_id) be8 || identity_key(min) ||
    /// max(user_id) be8 || identity_key(max))` the digits are, for `i` in 0 to 11, the five bytes
    /// `H[2i .. 2i+5]` as a big-endian integer modulo 100,000, zero padded. The two users give the
    /// same code in either order, from either device.
    pub fn security_code(
        &self,
        group_id: &str,
        user_a: &str,
        user_b: &str,
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<String, MlsError> {
        let a = parse_id(user_a, "user_a")?;
        let b = parse_id(user_b, "user_b")?;
        if a == b {
            return Err(MlsError::Input(
                "a security code is between two different users".into(),
            ));
        }
        let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
        let pins: Pins = from_json(pins_json, "pins_json")?;
        let leaves = self.with_group(group_id, |group| {
            group
                .members()
                .map(|m| Ok((dev_of(&m.credential)?, m.signature_key)))
                .collect::<Result<Vec<_>, MlsError>>()
        })??;
        let (low, high) = if a < b { (a, b) } else { (b, a) };
        let mut input = b"sn-code-v1".to_vec();
        for user in [low, high] {
            // Every user, the client's own included, is known by its pin.
            let pin = pins.get(&user.to_string()).ok_or_else(|| {
                MlsError::Untrusted(format!("user {user}: no pinned identity key"))
            })?;
            let pinned = unb64_array::<32>(&pin.identity_key, "a pinned identity key")?;
            let key = certified_identity_key(user, &directories, &leaves, pinned, now_ms)?;
            input.extend_from_slice(&user.to_be_bytes());
            input.extend_from_slice(&key);
        }
        let h = Sha256::digest(&input);
        let mut groups = Vec::with_capacity(12);
        for i in 0..12 {
            let n = h
                .get(2 * i..2 * i + 5)
                .ok_or_else(|| MlsError::State("the digest is short".into()))?
                .iter()
                .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
            groups.push(format!("{:05}", n % 100_000));
        }
        Ok(groups.join(" "))
    }

    /// Runs `f` on the group, from the cache or loaded from the storage without caching it.
    fn with_group<T>(&self, group_id: &str, f: impl FnOnce(&MlsGroup) -> T) -> Result<T, MlsError> {
        let id = group_id_bytes(group_id)?;
        // After an undone change the loaded copy may hold part of it; the storage is the truth.
        if !self.provider.storage().is_stale()
            && let Some(group) = self.groups.get(&id)
        {
            return Ok(f(group));
        }
        let group = MlsGroup::load(self.provider.storage(), &GroupId::from_slice(&id))
            .map_err(|e| state_err("loading the group", e))?
            .ok_or(MlsError::UnknownGroup)?;
        Ok(f(&group))
    }
}

fn member_label(user_id: &str, device_id: &str) -> String {
    format!("user {} device {}", clip(user_id), clip(device_id))
}

/// How strictly a leaf is checked (DESIGN 4.10.2).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaf {
    /// A leaf that is being added: by `add_devices` and `readd_device`, by a receiver of the
    /// commit that adds it, and the joining device's own leaf. Every check applies.
    Added,
    /// A leaf of a member already in the group, seen by a device that joins. The pin, the
    /// certificate's signature under it, the leaf key and the credential are checked; an expired
    /// certificate and a rotation due are tolerated, as the members already in the group
    /// tolerate them.
    Existing,
}

/// The directory checks of DESIGN 4.10.2 for one device, the same for the device that adds a
/// leaf and for every device that receives the commit: the user's directory has the pinned
/// identity key and `rotation_due` false, the device is in it, and its certificate verifies under
/// the pinned key at `now_ms`. Returns the certified signature key. `Untrusted` on any failure.
/// For a [`Leaf::Existing`] the rotation is not looked at, and the certificate is verified at
/// its own issue time, so its signature and its validity span are checked and its expiry is not.
fn certified_device_key(
    user_id: &str,
    device_id: &str,
    directories: &[Directory],
    pins: &Pins,
    now_ms: i64,
    leaf: Leaf,
) -> Result<Vec<u8>, MlsError> {
    let who = member_label(user_id, device_id);
    let untrusted = |why: &str| MlsError::Untrusted(format!("{who}: {why}"));
    credential_identity(user_id, device_id)?;
    let dir = directories
        .iter()
        .find(|d| d.user_id == user_id)
        .ok_or_else(|| untrusted("no directory for the user"))?;
    let pin = pins
        .get(user_id)
        .ok_or_else(|| untrusted("no pinned identity key"))?;
    if pin.identity_key != dir.identity_key || unb64(&dir.identity_key, "identity_key").is_err() {
        return Err(untrusted(
            "the directory's identity key is not the pinned one",
        ));
    }
    if dir.rotation_due && leaf == Leaf::Added {
        return Err(untrusted("the user's identity rotation is due"));
    }
    let device = dir
        .devices
        .iter()
        .find(|d| d.id == device_id)
        .ok_or_else(|| untrusted("the device is not in the directory"))?;
    let identity_key = unb64(&dir.identity_key, "identity_key")?;
    let signature_key = unb64(&device.signature_key, "signature_key")?;
    let certificate = unb64(&device.certificate, "certificate")?;
    if !verify_device_certificate(
        &identity_key,
        user_id,
        device_id,
        &signature_key,
        device.issued_at_ms,
        device.expires_at_ms,
        &certificate,
        match leaf {
            Leaf::Added => now_ms,
            Leaf::Existing => device.issued_at_ms,
        },
    ) {
        return Err(untrusted(
            "the device certificate does not verify under the pinned key at now_ms",
        ));
    }
    Ok(signature_key)
}

/// The leaf checks of DESIGN 4.10.2: the leaf's signature key is the certified device key and its
/// credential is exactly `user_id:device_id`.
fn leaf_matches_device(
    user_id: &str,
    device_id: &str,
    leaf_signature_key: &[u8],
    leaf_identity: &[u8],
    certified: &[u8],
) -> Result<(), MlsError> {
    let who = member_label(user_id, device_id);
    let untrusted = |why: &str| MlsError::Untrusted(format!("{who}: {why}"));
    if leaf_signature_key != certified {
        return Err(untrusted("the leaf's key is not the certified device key"));
    }
    if leaf_identity != credential_identity(user_id, device_id)?.as_slice() {
        return Err(untrusted("the leaf's credential names another device"));
    }
    Ok(())
}

/// The identity key that every leaf of `user` chains to: each leaf's signature key has a
/// device in the user's directory whose certificate verifies under that key at `now_ms`.
fn certified_identity_key(
    user: i64,
    directories: &[Directory],
    leaves: &[(Dev, Vec<u8>)],
    pinned: [u8; 32],
    now_ms: i64,
) -> Result<[u8; 32], MlsError> {
    let name = user.to_string();
    let untrusted = |why: &str| MlsError::Untrusted(format!("user {name}: {why}"));
    let own: Vec<&Directory> = directories.iter().filter(|d| d.user_id == name).collect();
    let first = own
        .first()
        .ok_or_else(|| untrusted("no directory for the user"))?;
    let key: [u8; 32] = unb64_array(&first.identity_key, "identity_key")?;
    for dir in &own {
        if unb64_array::<32>(&dir.identity_key, "identity_key")? != key {
            return Err(untrusted("the directories show two identity keys"));
        }
    }
    if pinned != key {
        return Err(untrusted(
            "the directory's identity key is not the pinned one",
        ));
    }
    let mut seen = false;
    for (dev, signature_key) in leaves.iter().filter(|(d, _)| d.user_id == name) {
        seen = true;
        let certified = own
            .iter()
            .flat_map(|d| d.devices.iter())
            .filter(|d| d.id == dev.device_id)
            .any(|d| {
                let Ok(listed) = unb64(&d.signature_key, "signature_key") else {
                    return false;
                };
                let Ok(certificate) = unb64(&d.certificate, "certificate") else {
                    return false;
                };
                listed == *signature_key
                    && verify_device_certificate(
                        &key,
                        &dev.user_id,
                        &dev.device_id,
                        &listed,
                        d.issued_at_ms,
                        d.expires_at_ms,
                        &certificate,
                        now_ms,
                    )
            });
        if !certified {
            return Err(untrusted(&format!(
                "device {} has no valid certificate under the identity key",
                clip(&dev.device_id)
            )));
        }
    }
    if !seen {
        return Err(untrusted("the group holds no device of the user"));
    }
    Ok(key)
}

/// The checks of DESIGN 4.10.2 for one leaf found in a group, the same the adding side runs on a
/// key package: the device its credential names is certified under its user's pinned identity
/// key at `now_ms` with no rotation due, the leaf's signature key is the certified one and its
/// credential is exactly `user_id:device_id`. Returns the member the leaf is.
fn checked_leaf(
    credential: &Credential,
    signature_key: &[u8],
    directories: &[Directory],
    pins: &Pins,
    now_ms: i64,
    leaf: Leaf,
) -> Result<Member, MlsError> {
    let basic = BasicCredential::try_from(credential.clone())
        .map_err(|_| MlsError::Untrusted("a leaf's credential is not basic".into()))?;
    let (user_id, device_id) = split_identity(basic.identity())?;
    let certified = certified_device_key(&user_id, &device_id, directories, pins, now_ms, leaf)?;
    leaf_matches_device(
        &user_id,
        &device_id,
        signature_key,
        basic.identity(),
        &certified,
    )?;
    Ok(Member {
        user_id,
        device_id,
        signature_key: b64(signature_key),
    })
}

/// The declaration that comes with a received commit (DESIGN 4.10.4): the device ids the
/// committer declared to the delivery service, and the directories, pins and clock the receiver
/// checks each added leaf with.
struct Declaration {
    adds: Vec<i64>,
    removes: Vec<i64>,
    directories: Vec<Directory>,
    pins: Pins,
    now_ms: i64,
}

impl Declaration {
    /// Reads and checks the declaration from the arguments alone, before any message is
    /// processed: `Input` when a list holds an id that is not a canonical decimal, a JSON
    /// argument does not parse, or a declared add is a device no directory of a pinned user
    /// lists.
    fn read(
        declared_adds: &[String],
        declared_removes: &[String],
        directories_json: &str,
        pins_json: &str,
        now_ms: i64,
    ) -> Result<Declaration, MlsError> {
        let adds = sorted_ids(declared_adds.iter().map(String::as_str))?;
        let removes = sorted_ids(declared_removes.iter().map(String::as_str))?;
        let directories: Vec<Directory> = from_json(directories_json, "directories_json")?;
        let pins: Pins = from_json(pins_json, "pins_json")?;
        for id in declared_adds {
            let listed = directories.iter().any(|dir| {
                pins.contains_key(&dir.user_id) && dir.devices.iter().any(|d| d.id == *id)
            });
            if !listed {
                return Err(MlsError::Input(format!(
                    "declared add {}: no directory of a pinned user lists the device",
                    clip(id)
                )));
            }
        }
        Ok(Declaration {
            adds,
            removes,
            directories,
            pins,
            now_ms,
        })
    }

    /// Compares the staged commit's added leaves and removed members with the declared lists as
    /// multisets of device ids, then checks every added leaf. Returns the added members.
    fn check(&self, added: &[LeafNode], removed: &[Member]) -> Result<Vec<Member>, MlsError> {
        let devs = added
            .iter()
            .map(|leaf| dev_of(leaf.credential()))
            .collect::<Result<Vec<_>, _>>()?;
        let actual_adds = sorted_ids(devs.iter().map(|d| d.device_id.as_str()))?;
        let actual_removes = sorted_ids(removed.iter().map(|m| m.device_id.as_str()))?;
        for (what, actual, declared) in [
            ("adds", &actual_adds, &self.adds),
            ("removes", &actual_removes, &self.removes),
        ] {
            if actual != declared {
                return Err(MlsError::Untrusted(format!(
                    "the commit's {what} differ from the declared ones: it holds {}, the declaration {}",
                    list(actual),
                    list(declared)
                )));
            }
        }
        added
            .iter()
            .map(|leaf| {
                checked_leaf(
                    leaf.credential(),
                    leaf.signature_key().as_slice(),
                    &self.directories,
                    &self.pins,
                    self.now_ms,
                    Leaf::Added,
                )
            })
            .collect()
    }
}

/// Canonical device ids, in numeric order.
fn sorted_ids<'a>(ids: impl Iterator<Item = &'a str>) -> Result<Vec<i64>, MlsError> {
    let mut out = ids
        .map(|id| parse_id(id, "a device id"))
        .collect::<Result<Vec<_>, _>>()?;
    out.sort_unstable();
    Ok(out)
}

/// The Welcome's group id and epoch against what the caller expects. `Untrusted` on a mismatch.
fn expect_group(
    id: &[u8],
    epoch: u64,
    expected_id: &[u8],
    expected_epoch: u64,
) -> Result<(), MlsError> {
    if id != expected_id {
        return Err(MlsError::Untrusted(
            "the welcome is for another group than the one expected".into(),
        ));
    }
    if epoch != expected_epoch {
        return Err(MlsError::Untrusted(format!(
            "the welcome's epoch {epoch} is not the expected epoch {expected_epoch}"
        )));
    }
    Ok(())
}

/// Whether every id of `part` is in `whole` at least as often (both sorted).
fn sub_multiset(part: &[i64], whole: &[i64]) -> bool {
    let mut rest = whole.iter();
    part.iter().all(|id| rest.any(|w| w == id))
}

fn list(ids: &[i64]) -> String {
    if ids.len() > 8 {
        return format!("{} devices", ids.len());
    }
    let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
    format!("[{}]", ids.join(", "))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

    use super::*;

    /// A storage write that fails in the middle of a merge leaves the stored state as it was,
    /// whichever write it is, and the merge then succeeds.
    #[test]
    fn storage_failure_mid_merge_rolls_back() {
        let keypair = generate_signature_keypair().unwrap();
        let mut client = MlsClient::create(&keypair, "1", "10").unwrap();
        let group = client.create_group().unwrap();
        client.self_update(&group).unwrap();
        let before = client.save().unwrap();
        let mut failed_after_a_write = 0;
        for n in 1..500 {
            let mut c = MlsClient::load(&before).unwrap();
            c.provider.storage().fail_write(n);
            if c.merge_pending_commit(&group).is_ok() {
                break;
            }
            if n > 1 {
                failed_after_a_write += 1;
            }
            assert!(
                c.save().unwrap() == before,
                "write {n} failed and the merge left part of its writes"
            );
            c.merge_pending_commit(&group).unwrap();
            assert_eq!(c.epoch(&group).unwrap(), 1);
        }
        assert!(failed_after_a_write > 0, "no write after the first failed");
    }
}
