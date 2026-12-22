//! The OpenMLS storage of a client: the same keys and JSON values as openmls_memory_storage
//! 0.6.0, so a saved state of either reads in the other, but every read returns an error where
//! that crate unwraps. A saved state is data from the local store; a value that does not decode
//! to the type OpenMLS asks for becomes a storage error, never a panic (a trap in WebAssembly).
//!
//! Layout, as in openmls_memory_storage: a key is `label || JSON(key) || version_be16`; a value is
//! the entity's JSON; a list is the JSON array of its items' JSON byte strings.

use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use openmls_traits::storage::{CURRENT_VERSION, StorageProvider, traits};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::RwLock;

const KEY_PACKAGE_LABEL: &[u8] = b"KeyPackage";
const PSK_LABEL: &[u8] = b"Psk";
const ENCRYPTION_KEY_PAIR_LABEL: &[u8] = b"EncryptionKeyPair";
const SIGNATURE_KEY_PAIR_LABEL: &[u8] = b"SignatureKeyPair";
const EPOCH_KEY_PAIRS_LABEL: &[u8] = b"EpochKeyPairs";
const TREE_LABEL: &[u8] = b"Tree";
const GROUP_CONTEXT_LABEL: &[u8] = b"GroupContext";
const INTERIM_TRANSCRIPT_HASH_LABEL: &[u8] = b"InterimTranscriptHash";
const CONFIRMATION_TAG_LABEL: &[u8] = b"ConfirmationTag";
const JOIN_CONFIG_LABEL: &[u8] = b"MlsGroupJoinConfig";
const OWN_LEAF_NODES_LABEL: &[u8] = b"OwnLeafNodes";
const GROUP_STATE_LABEL: &[u8] = b"GroupState";
const QUEUED_PROPOSAL_LABEL: &[u8] = b"QueuedProposal";
const PROPOSAL_QUEUE_REFS_LABEL: &[u8] = b"ProposalQueueRefs";
const OWN_LEAF_NODE_INDEX_LABEL: &[u8] = b"OwnLeafNodeIndex";
const EPOCH_SECRETS_LABEL: &[u8] = b"EpochSecrets";
const RESUMPTION_PSK_STORE_LABEL: &[u8] = b"ResumptionPsk";
const MESSAGE_SECRETS_LABEL: &[u8] = b"MessageSecrets";
/// sn-mls's own record, not OpenMLS's: the highest epoch this client held of a group, kept after
/// the group is forgotten or replaced, so no Welcome of that epoch or older is accepted again.
const HIGH_EPOCH_LABEL: &[u8] = b"SnHighEpoch";
/// sn-mls's own record: the SHA-256 of each of the last commits this client built in a group,
/// so the delivery service's echo of one is recognised after the commit was merged.
const OWN_COMMIT_LABEL: &[u8] = b"SnOwnCommit";
/// How many own commit digests a group keeps.
const OWN_COMMITS_KEPT: usize = 8;

/// A storage failure: the text names the kind of failure, never a stored value.
#[derive(Debug)]
pub(crate) struct StoreError(&'static str);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for StoreError {}

type Map = HashMap<Vec<u8>, Vec<u8>>;

/// Stored entries as (key, value) pairs.
pub(crate) type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// Every stored value of one client, keyed as described in the module documentation.
#[derive(Default)]
pub(crate) struct Store {
    values: RwLock<Map>,
    /// While an undoable operation runs: each changed key with the value it had before (None
    /// when it was absent), first change only, so the operation can be rolled back exactly.
    journal: RwLock<Option<Journal>>,
    /// Set when a change was undone: the groups a client keeps loaded may hold part of it, so
    /// the client drops them before it uses one again.
    stale: std::sync::atomic::AtomicBool,
    /// Native test builds only: when above 0, the write that many writes from now fails, once.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    fail_at: std::sync::atomic::AtomicUsize,
}

type Journal = Vec<(Vec<u8>, Option<Vec<u8>>)>;

fn json<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, StoreError> {
    serde_json::to_vec(value).map_err(|_| StoreError("a value does not encode"))
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, StoreError> {
    serde_json::from_slice(bytes).map_err(|_| StoreError("a stored value does not decode"))
}

/// `label || key || version`, the storage key of openmls_memory_storage.
fn full_key(label: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(label.len() + key.len() + 2);
    out.extend_from_slice(label);
    out.extend_from_slice(key);
    out.extend_from_slice(&CURRENT_VERSION.to_be_bytes());
    out
}

fn epoch_key_pairs_id(
    group_id: &impl Serialize,
    epoch: &impl Serialize,
    leaf_index: u32,
) -> Result<Vec<u8>, StoreError> {
    let mut key = json(group_id)?;
    key.extend_from_slice(&json(epoch)?);
    key.extend_from_slice(&json(&leaf_index)?);
    Ok(key)
}

impl Store {
    fn read_map(&self) -> Result<std::sync::RwLockReadGuard<'_, Map>, StoreError> {
        self.values
            .read()
            .map_err(|_| StoreError("the storage lock is poisoned"))
    }

    fn write_map(&self) -> Result<std::sync::RwLockWriteGuard<'_, Map>, StoreError> {
        self.values
            .write()
            .map_err(|_| StoreError("the storage lock is poisoned"))
    }

    /// Native test builds only: the `n`th write from now fails, once.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn fail_write(&self, n: usize) {
        self.fail_at.store(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// Records the current value of `key` in the journal, if one is open.
    fn note(&self, map: &Map, key: &[u8]) -> Result<(), StoreError> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        {
            use std::sync::atomic::Ordering::SeqCst;
            match self.fail_at.load(SeqCst) {
                0 => {}
                1 => {
                    self.fail_at.store(0, SeqCst);
                    return Err(StoreError("an injected storage failure"));
                }
                n => self.fail_at.store(n - 1, SeqCst),
            }
        }
        let mut journal = self
            .journal
            .write()
            .map_err(|_| StoreError("the storage lock is poisoned"))?;
        if let Some(entries) = journal.as_mut()
            && !entries.iter().any(|(k, _)| k == key)
        {
            entries.push((key.to_vec(), map.get(key).cloned()));
        }
        Ok(())
    }

    fn put(&self, label: &[u8], key: &[u8], value: Vec<u8>) -> Result<(), StoreError> {
        let full = full_key(label, key);
        let mut map = self.write_map()?;
        self.note(&map, &full)?;
        map.insert(full, value);
        Ok(())
    }

    fn get<V: DeserializeOwned>(&self, label: &[u8], key: &[u8]) -> Result<Option<V>, StoreError> {
        match self.read_map()?.get(&full_key(label, key)) {
            Some(bytes) => decode(bytes).map(Some),
            None => Ok(None),
        }
    }

    fn del(&self, label: &[u8], key: &[u8]) -> Result<(), StoreError> {
        let full = full_key(label, key);
        let mut map = self.write_map()?;
        self.note(&map, &full)?;
        map.remove(&full);
        Ok(())
    }

    fn get_list<V: DeserializeOwned>(
        &self,
        label: &[u8],
        key: &[u8],
    ) -> Result<Vec<V>, StoreError> {
        let items: Vec<Vec<u8>> = match self.read_map()?.get(&full_key(label, key)) {
            Some(bytes) => decode(bytes)?,
            None => return Ok(Vec::new()),
        };
        items.iter().map(|item| decode(item)).collect()
    }

    /// Changes the list under `label || key` with `f`, creating it empty when absent.
    fn edit_list(
        &self,
        label: &[u8],
        key: &[u8],
        f: impl FnOnce(&mut Vec<Vec<u8>>),
    ) -> Result<(), StoreError> {
        let full = full_key(label, key);
        let mut map = self.write_map()?;
        self.note(&map, &full)?;
        let slot = map.entry(full).or_insert_with(|| b"[]".to_vec());
        let mut items: Vec<Vec<u8>> = decode(slot)?;
        f(&mut items);
        *slot = json(&items)?;
        Ok(())
    }

    /// Every stored entry, for `MlsClient::save`.
    pub(crate) fn entries(&self) -> Result<Entries, StoreError> {
        let mut entries: Entries = self
            .read_map()?
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        entries.sort();
        Ok(entries)
    }

    /// Adds one entry read from a saved state.
    pub(crate) fn insert(&self, key: Vec<u8>, value: Vec<u8>) -> Result<(), StoreError> {
        self.write_map()?.insert(key, value);
        Ok(())
    }

    /// The highest epoch of the group this client recorded, if any.
    pub(crate) fn high_epoch(&self, group_id: &[u8]) -> Result<Option<u64>, StoreError> {
        self.get(HIGH_EPOCH_LABEL, group_id)
    }

    /// Records `epoch` as the highest epoch of the group, unless a higher one is recorded.
    pub(crate) fn raise_high_epoch(&self, group_id: &[u8], epoch: u64) -> Result<(), StoreError> {
        if self.high_epoch(group_id)?.is_some_and(|held| held >= epoch) {
            return Ok(());
        }
        self.put(HIGH_EPOCH_LABEL, group_id, json(&epoch)?)
    }

    /// The digests of the last [`OWN_COMMITS_KEPT`] commits this client built in the group,
    /// oldest first.
    pub(crate) fn own_commits(&self, group_id: &[u8]) -> Result<Vec<Vec<u8>>, StoreError> {
        Ok(self.get(OWN_COMMIT_LABEL, group_id)?.unwrap_or_default())
    }

    /// Records the digest of a commit this client built, dropping the oldest beyond
    /// [`OWN_COMMITS_KEPT`].
    pub(crate) fn push_own_commit(&self, group_id: &[u8], digest: &[u8]) -> Result<(), StoreError> {
        let mut digests = self.own_commits(group_id)?;
        digests.push(digest.to_vec());
        let extra = digests.len().saturating_sub(OWN_COMMITS_KEPT);
        digests.drain(..extra);
        self.put(OWN_COMMIT_LABEL, group_id, json(&digests)?)
    }

    /// Drops the digest of the newest own commit: the one a cleared pending commit recorded.
    pub(crate) fn pop_own_commit(&self, group_id: &[u8]) -> Result<(), StoreError> {
        let mut digests = self.own_commits(group_id)?;
        if digests.pop().is_none() {
            return Ok(());
        }
        if digests.is_empty() {
            return self.del(OWN_COMMIT_LABEL, group_id);
        }
        self.put(OWN_COMMIT_LABEL, group_id, json(&digests)?)
    }

    /// Drops every own commit digest of the group, with its state.
    pub(crate) fn clear_own_commits(&self, group_id: &[u8]) -> Result<(), StoreError> {
        self.del(OWN_COMMIT_LABEL, group_id)
    }

    /// Starts one change of the storage, recorded so it can be undone whole: the returned guard
    /// keeps it with [`Change::commit`], and undoes it on [`Change::rollback`] and whenever it
    /// drops uncommitted (an early return, an unwinding panic). A change still open when the next
    /// one begins is undone first. The cost is one copy of each value the change writes, not of
    /// the whole store.
    pub(crate) fn begin(&self) -> Result<Change<'_>, StoreError> {
        let open = self
            .journal
            .read()
            .map_err(|_| StoreError("the storage lock is poisoned"))?
            .is_some();
        if open {
            self.undo()?;
        }
        *self
            .journal
            .write()
            .map_err(|_| StoreError("the storage lock is poisoned"))? = Some(Vec::new());
        Ok(Change {
            store: self,
            open: true,
        })
    }

    /// Whether a change was undone since the last call; clears the mark.
    pub(crate) fn take_stale(&self) -> bool {
        self.stale.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a change was undone and the loaded groups were not dropped yet.
    pub(crate) fn is_stale(&self) -> bool {
        self.stale.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Closes the journal and keeps the changes.
    fn close(&self) -> Result<(), StoreError> {
        *self
            .journal
            .write()
            .map_err(|_| StoreError("the storage lock is poisoned"))? = None;
        Ok(())
    }

    /// Undoes every change recorded in the journal, closes it, and marks the loaded groups stale.
    fn undo(&self) -> Result<(), StoreError> {
        self.stale.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut map = self.write_map()?;
        let entries = self
            .journal
            .write()
            .map_err(|_| StoreError("the storage lock is poisoned"))?
            .take()
            .unwrap_or_default();
        for (key, before) in entries.into_iter().rev() {
            match before {
                Some(value) => map.insert(key, value),
                None => map.remove(&key),
            };
        }
        Ok(())
    }
}

/// One open change of a [`Store`]; see [`Store::begin`].
pub(crate) struct Change<'a> {
    store: &'a Store,
    open: bool,
}

impl Change<'_> {
    /// Keeps every write of the change.
    pub(crate) fn commit(mut self) -> Result<(), StoreError> {
        self.open = false;
        self.store.close()
    }

    /// Undoes every write of the change.
    pub(crate) fn rollback(mut self) -> Result<(), StoreError> {
        self.open = false;
        self.store.undo()
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        if self.open {
            // Nothing can report the error here; a failed undo leaves the journal open, and the
            // next begin undoes it again.
            let _ = self.store.undo();
        }
    }
}

impl StorageProvider<CURRENT_VERSION> for Store {
    type Error = StoreError;

    fn write_mls_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        config: &MlsGroupJoinConfig,
    ) -> Result<(), StoreError> {
        self.put(JOIN_CONFIG_LABEL, &json(group_id)?, json(config)?)
    }

    fn append_own_leaf_node<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        leaf_node: &LeafNode,
    ) -> Result<(), StoreError> {
        let item = json(leaf_node)?;
        self.edit_list(OWN_LEAF_NODES_LABEL, &json(group_id)?, |l| l.push(item))
    }

    fn queue_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
        proposal: &QueuedProposal,
    ) -> Result<(), StoreError> {
        self.put(
            QUEUED_PROPOSAL_LABEL,
            &json(&(group_id, proposal_ref))?,
            json(proposal)?,
        )?;
        let item = json(proposal_ref)?;
        self.edit_list(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?, |l| {
            l.push(item)
        })
    }

    fn write_tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        tree: &TreeSync,
    ) -> Result<(), StoreError> {
        self.put(TREE_LABEL, &json(group_id)?, json(tree)?)
    }

    fn write_interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        interim_transcript_hash: &InterimTranscriptHash,
    ) -> Result<(), StoreError> {
        self.put(
            INTERIM_TRANSCRIPT_HASH_LABEL,
            &json(group_id)?,
            json(interim_transcript_hash)?,
        )
    }

    fn write_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_context: &GroupContext,
    ) -> Result<(), StoreError> {
        self.put(GROUP_CONTEXT_LABEL, &json(group_id)?, json(group_context)?)
    }

    fn write_confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        confirmation_tag: &ConfirmationTag,
    ) -> Result<(), StoreError> {
        self.put(
            CONFIRMATION_TAG_LABEL,
            &json(group_id)?,
            json(confirmation_tag)?,
        )
    }

    fn write_group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_state: &GroupState,
    ) -> Result<(), StoreError> {
        self.put(GROUP_STATE_LABEL, &json(group_id)?, json(group_state)?)
    }

    fn write_message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        message_secrets: &MessageSecrets,
    ) -> Result<(), StoreError> {
        self.put(
            MESSAGE_SECRETS_LABEL,
            &json(group_id)?,
            json(message_secrets)?,
        )
    }

    fn write_resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        resumption_psk_store: &ResumptionPskStore,
    ) -> Result<(), StoreError> {
        self.put(
            RESUMPTION_PSK_STORE_LABEL,
            &json(group_id)?,
            json(resumption_psk_store)?,
        )
    }

    fn write_own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        own_leaf_index: &LeafNodeIndex,
    ) -> Result<(), StoreError> {
        self.put(
            OWN_LEAF_NODE_INDEX_LABEL,
            &json(group_id)?,
            json(own_leaf_index)?,
        )
    }

    fn write_group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_epoch_secrets: &GroupEpochSecrets,
    ) -> Result<(), StoreError> {
        self.put(
            EPOCH_SECRETS_LABEL,
            &json(group_id)?,
            json(group_epoch_secrets)?,
        )
    }

    fn write_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
        signature_key_pair: &SignatureKeyPair,
    ) -> Result<(), StoreError> {
        self.put(
            SIGNATURE_KEY_PAIR_LABEL,
            &json(public_key)?,
            json(signature_key_pair)?,
        )
    }

    fn write_encryption_key_pair<
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
        key_pair: &HpkeKeyPair,
    ) -> Result<(), StoreError> {
        self.put(
            ENCRYPTION_KEY_PAIR_LABEL,
            &json(public_key)?,
            json(key_pair)?,
        )
    }

    fn write_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
        key_pairs: &[HpkeKeyPair],
    ) -> Result<(), StoreError> {
        let key = epoch_key_pairs_id(group_id, epoch, leaf_index)?;
        self.put(EPOCH_KEY_PAIRS_LABEL, &key, json(key_pairs)?)
    }

    fn write_key_package<
        HashReference: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &HashReference,
        key_package: &KeyPackage,
    ) -> Result<(), StoreError> {
        self.put(KEY_PACKAGE_LABEL, &json(hash_ref)?, json(key_package)?)
    }

    fn write_psk<
        PskId: traits::PskId<CURRENT_VERSION>,
        PskBundle: traits::PskBundle<CURRENT_VERSION>,
    >(
        &self,
        psk_id: &PskId,
        psk: &PskBundle,
    ) -> Result<(), StoreError> {
        self.put(PSK_LABEL, &json(psk_id)?, json(psk)?)
    }

    fn mls_group_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<MlsGroupJoinConfig>, StoreError> {
        self.get(JOIN_CONFIG_LABEL, &json(group_id)?)
    }

    fn own_leaf_nodes<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<LeafNode>, StoreError> {
        self.get_list(OWN_LEAF_NODES_LABEL, &json(group_id)?)
    }

    fn queued_proposal_refs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<ProposalRef>, StoreError> {
        self.get_list(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?)
    }

    fn queued_proposals<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<(ProposalRef, QueuedProposal)>, StoreError> {
        let refs: Vec<ProposalRef> = self.get_list(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?)?;
        refs.into_iter()
            .map(|proposal_ref| {
                let proposal = self
                    .get(QUEUED_PROPOSAL_LABEL, &json(&(group_id, &proposal_ref))?)?
                    .ok_or(StoreError("a queued proposal is missing"))?;
                Ok((proposal_ref, proposal))
            })
            .collect()
    }

    fn tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<TreeSync>, StoreError> {
        self.get(TREE_LABEL, &json(group_id)?)
    }

    fn group_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupContext>, StoreError> {
        self.get(GROUP_CONTEXT_LABEL, &json(group_id)?)
    }

    fn interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<InterimTranscriptHash>, StoreError> {
        self.get(INTERIM_TRANSCRIPT_HASH_LABEL, &json(group_id)?)
    }

    fn confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<ConfirmationTag>, StoreError> {
        self.get(CONFIRMATION_TAG_LABEL, &json(group_id)?)
    }

    fn group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupState>, StoreError> {
        self.get(GROUP_STATE_LABEL, &json(group_id)?)
    }

    fn message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<MessageSecrets>, StoreError> {
        self.get(MESSAGE_SECRETS_LABEL, &json(group_id)?)
    }

    fn resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<ResumptionPskStore>, StoreError> {
        self.get(RESUMPTION_PSK_STORE_LABEL, &json(group_id)?)
    }

    fn own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<LeafNodeIndex>, StoreError> {
        self.get(OWN_LEAF_NODE_INDEX_LABEL, &json(group_id)?)
    }

    fn group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupEpochSecrets>, StoreError> {
        self.get(EPOCH_SECRETS_LABEL, &json(group_id)?)
    }

    fn signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> Result<Option<SignatureKeyPair>, StoreError> {
        self.get(SIGNATURE_KEY_PAIR_LABEL, &json(public_key)?)
    }

    fn encryption_key_pair<
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
    ) -> Result<Option<HpkeKeyPair>, StoreError> {
        self.get(ENCRYPTION_KEY_PAIR_LABEL, &json(public_key)?)
    }

    fn encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> Result<Vec<HpkeKeyPair>, StoreError> {
        let key = epoch_key_pairs_id(group_id, epoch, leaf_index)?;
        Ok(self.get(EPOCH_KEY_PAIRS_LABEL, &key)?.unwrap_or_default())
    }

    fn key_package<
        KeyPackageRef: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> Result<Option<KeyPackage>, StoreError> {
        self.get(KEY_PACKAGE_LABEL, &json(hash_ref)?)
    }

    fn psk<PskBundle: traits::PskBundle<CURRENT_VERSION>, PskId: traits::PskId<CURRENT_VERSION>>(
        &self,
        psk_id: &PskId,
    ) -> Result<Option<PskBundle>, StoreError> {
        self.get(PSK_LABEL, &json(psk_id)?)
    }

    fn remove_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
    ) -> Result<(), StoreError> {
        let item = json(proposal_ref)?;
        self.edit_list(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?, |l| {
            if let Some(at) = l.iter().position(|x| *x == item) {
                l.remove(at);
            }
        })?;
        self.del(QUEUED_PROPOSAL_LABEL, &json(&(group_id, proposal_ref))?)
    }

    fn delete_own_leaf_nodes<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(OWN_LEAF_NODES_LABEL, &json(group_id)?)
    }

    fn delete_group_config<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(JOIN_CONFIG_LABEL, &json(group_id)?)
    }

    fn delete_tree<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(TREE_LABEL, &json(group_id)?)
    }

    fn delete_confirmation_tag<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(CONFIRMATION_TAG_LABEL, &json(group_id)?)
    }

    fn delete_group_state<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(GROUP_STATE_LABEL, &json(group_id)?)
    }

    fn delete_context<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(GROUP_CONTEXT_LABEL, &json(group_id)?)
    }

    fn delete_interim_transcript_hash<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(INTERIM_TRANSCRIPT_HASH_LABEL, &json(group_id)?)
    }

    fn delete_message_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(MESSAGE_SECRETS_LABEL, &json(group_id)?)
    }

    fn delete_all_resumption_psk_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(RESUMPTION_PSK_STORE_LABEL, &json(group_id)?)
    }

    fn delete_own_leaf_index<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(OWN_LEAF_NODE_INDEX_LABEL, &json(group_id)?)
    }

    fn delete_group_epoch_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        self.del(EPOCH_SECRETS_LABEL, &json(group_id)?)
    }

    fn clear_proposal_queue<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<(), StoreError> {
        let refs: Vec<ProposalRef> = self.get_list(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?)?;
        for proposal_ref in refs {
            self.del(QUEUED_PROPOSAL_LABEL, &json(&(group_id, proposal_ref))?)?;
        }
        self.del(PROPOSAL_QUEUE_REFS_LABEL, &json(group_id)?)
    }

    fn delete_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> Result<(), StoreError> {
        self.del(SIGNATURE_KEY_PAIR_LABEL, &json(public_key)?)
    }

    fn delete_encryption_key_pair<EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>>(
        &self,
        public_key: &EncryptionKey,
    ) -> Result<(), StoreError> {
        self.del(ENCRYPTION_KEY_PAIR_LABEL, &json(public_key)?)
    }

    fn delete_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> Result<(), StoreError> {
        self.del(
            EPOCH_KEY_PAIRS_LABEL,
            &epoch_key_pairs_id(group_id, epoch, leaf_index)?,
        )
    }

    fn delete_key_package<KeyPackageRef: traits::HashReference<CURRENT_VERSION>>(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> Result<(), StoreError> {
        self.del(KEY_PACKAGE_LABEL, &json(hash_ref)?)
    }

    fn delete_psk<PskKey: traits::PskId<CURRENT_VERSION>>(
        &self,
        psk_id: &PskKey,
    ) -> Result<(), StoreError> {
        self.del(PSK_LABEL, &json(psk_id)?)
    }
}

/// The OpenMLS provider of a client: RustCrypto for cryptography and randomness, [`Store`] for
/// state.
#[derive(Default)]
pub(crate) struct Provider {
    crypto: RustCrypto,
    store: Store,
}

impl OpenMlsProvider for Provider {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = Store;

    fn storage(&self) -> &Store {
        &self.store
    }

    fn crypto(&self) -> &RustCrypto {
        &self.crypto
    }

    fn rand(&self) -> &RustCrypto {
        &self.crypto
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "a failed unwrap fails the test"
    )]

    use super::*;
    use openmls::prelude::{GroupContext, GroupId, KeyPackageBundle, LeafNode};
    use openmls::treesync::TreeSync;
    use proptest::prelude::*;

    /// A change that drops uncommitted, as on an early return or an unwinding panic, is undone,
    /// and so is a change left open when the next one begins; a committed one stays.
    #[test]
    fn an_uncommitted_change_is_undone() {
        let store = Store::default();
        store.put(TREE_LABEL, b"k", b"1".to_vec()).unwrap();
        {
            let _change = store.begin().unwrap();
            store.put(TREE_LABEL, b"k", b"2".to_vec()).unwrap();
            store.put(TREE_LABEL, b"new", b"3".to_vec()).unwrap();
        }
        assert_eq!(store.get::<u8>(TREE_LABEL, b"k").unwrap(), Some(1));
        assert_eq!(store.get::<u8>(TREE_LABEL, b"new").unwrap(), None);
        assert!(store.take_stale());

        let leaked = store.begin().unwrap();
        store.put(TREE_LABEL, b"k", b"4".to_vec()).unwrap();
        std::mem::forget(leaked);
        let change = store.begin().unwrap();
        assert_eq!(store.get::<u8>(TREE_LABEL, b"k").unwrap(), Some(1));
        store.put(TREE_LABEL, b"k", b"5".to_vec()).unwrap();
        change.commit().unwrap();
        assert_eq!(store.get::<u8>(TREE_LABEL, b"k").unwrap(), Some(5));

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _change = store.begin().unwrap();
            store.put(TREE_LABEL, b"k", b"6".to_vec()).unwrap();
            panic!("mid change");
        }));
        assert!(panicked.is_err());
        assert_eq!(store.get::<u8>(TREE_LABEL, b"k").unwrap(), Some(5));
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 2_000, ..ProptestConfig::default() })]

        /// Any stored bytes, read as the types OpenMLS asks for, give an error or a value, never
        /// a panic: random bytes, and JSON-like text that reaches the typed decoders.
        #[test]
        fn reads_of_hostile_values_never_panic(
            value in proptest::collection::vec(any::<u8>(), 0..400),
            json_value in "[\\[\\]{}0-9a-z\":,. -]{0,200}",
        ) {
            let store = Store::default();
            let group = GroupId::from_slice(b"group");
            let key = json(&group).unwrap();
            for bytes in [value, json_value.into_bytes()] {
                for label in [TREE_LABEL, GROUP_CONTEXT_LABEL, OWN_LEAF_NODES_LABEL, KEY_PACKAGE_LABEL,
                              GROUP_STATE_LABEL, CONFIRMATION_TAG_LABEL, OWN_LEAF_NODE_INDEX_LABEL] {
                    store.put(label, &key, bytes.clone()).unwrap();
                }
                let _ = store.tree::<GroupId, TreeSync>(&group);
                let _ = store.group_context::<GroupId, GroupContext>(&group);
                let _ = store.own_leaf_nodes::<GroupId, LeafNode>(&group);
                let _ = store.get::<KeyPackageBundle>(KEY_PACKAGE_LABEL, &key);
                let _ = store.get::<openmls::prelude::ConfirmationTag>(CONFIRMATION_TAG_LABEL, &key);
                let _ = store.get::<openmls::prelude::LeafNodeIndex>(OWN_LEAF_NODE_INDEX_LABEL, &key);
                let _ = store.edit_list(OWN_LEAF_NODES_LABEL, &key, |l| l.push(vec![1]));
            }
        }
    }

    /// A list whose items are not the type asked for is an error.
    #[test]
    fn list_items_are_checked() {
        let store = Store::default();
        let group = GroupId::from_slice(b"g");
        let key = json(&group).unwrap();
        store
            .put(OWN_LEAF_NODES_LABEL, &key, b"[[49]]".to_vec())
            .unwrap();
        assert!(store.own_leaf_nodes::<GroupId, LeafNode>(&group).is_err());
        store
            .put(OWN_LEAF_NODES_LABEL, &key, b"{".to_vec())
            .unwrap();
        assert!(store.own_leaf_nodes::<GroupId, LeafNode>(&group).is_err());
        assert!(
            store
                .edit_list(OWN_LEAF_NODES_LABEL, &key, |l| l.push(vec![1]))
                .is_err()
        );
    }
}
