//! A group member driven through OpenMLS directly, standing for a modified client: it can send
//! proposals and commits that sn-mls itself never builds.

use super::{DAY, NOW, User, b64};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde_json::{Value, json};

pub const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;

pub struct Raw {
    pub provider: OpenMlsRustCrypto,
    pub signer: SignatureKeyPair,
    pub user_id: String,
    pub device_id: String,
    pub group: Option<MlsGroup>,
    /// The serialized signature key pair, so the same device can act in another group.
    pub keypair: Vec<u8>,
}

pub fn capabilities() -> Capabilities {
    Capabilities::builder()
        .extensions(vec![ExtensionType::LastResort])
        .build()
}

fn signer() -> SignatureKeyPair {
    signer_of(&sn_mls::generate_signature_keypair().unwrap())
}

fn signer_of(pair: &[u8]) -> SignatureKeyPair {
    SignatureKeyPair::from_raw(
        SUITE.signature_algorithm(),
        pair[..32].to_vec(),
        pair[32..].to_vec(),
    )
}

/// A key package for `identity` under a fresh key nobody certified, in base64, with that key.
pub fn uncertified_key_package(identity: &str) -> (KeyPackage, String, Vec<u8>) {
    let provider = OpenMlsRustCrypto::default();
    let signer = signer();
    let credential = CredentialWithKey {
        credential: BasicCredential::new(identity.as_bytes().to_vec()).into(),
        signature_key: signer.public().into(),
    };
    let bundle = KeyPackage::builder()
        .leaf_node_capabilities(capabilities())
        .build(SUITE, &provider, &signer, credential)
        .unwrap();
    let kp = bundle.key_package().clone();
    let bytes = MlsMessageOut::from(kp.clone())
        .tls_serialize_detached()
        .unwrap();
    (kp, b64(&bytes), signer.public().to_vec())
}

impl Raw {
    /// A certified device of `user` whose MLS state is plain OpenMLS. Returns the member, its
    /// Directory device entry and a key package entry for add_devices.
    pub fn new(user: &User, device_id: u64) -> (Raw, Value, Value) {
        let provider = OpenMlsRustCrypto::default();
        let keypair = sn_mls::generate_signature_keypair().unwrap();
        let signer = signer_of(&keypair);
        let device_id = device_id.to_string();
        let identity = format!("{}:{}", user.id, device_id);
        let credential = CredentialWithKey {
            credential: BasicCredential::new(identity.into_bytes()).into(),
            signature_key: signer.public().into(),
        };
        let bundle = KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .build(SUITE, &provider, &signer, credential)
            .unwrap();
        let kp = MlsMessageOut::from(bundle.key_package().clone())
            .tls_serialize_detached()
            .unwrap();
        let (issued, expires) = (NOW - DAY, NOW + 13 * DAY);
        let cert = sn_mls::sign_device_certificate(
            &user.seed,
            &user.id,
            &device_id,
            signer.public(),
            issued,
            expires,
        )
        .unwrap();
        let dir_entry = json!({
            "id": device_id, "signature_key": b64(signer.public()), "certificate": b64(&cert),
            "issued_at_ms": issued, "expires_at_ms": expires,
        });
        let kp_entry =
            json!({ "user_id": user.id, "device_id": device_id, "key_package": b64(&kp) });
        let raw = Raw {
            provider,
            signer,
            user_id: user.id.clone(),
            device_id,
            group: None,
            keypair,
        };
        (raw, dir_entry, kp_entry)
    }

    /// The same device, with its certified key, alone in a new group that reuses `group_b64`'s
    /// id: a fake group only this member can build.
    pub fn fake_group(&self, group_b64: &str) -> Raw {
        let provider = OpenMlsRustCrypto::default();
        let signer = signer_of(&self.keypair);
        let credential = CredentialWithKey {
            credential: BasicCredential::new(
                format!("{}:{}", self.user_id, self.device_id).into_bytes(),
            )
            .into(),
            signature_key: signer.public().into(),
        };
        let group = MlsGroup::builder()
            .with_group_id(GroupId::from_slice(&super::unb64(group_b64)))
            .ciphersuite(SUITE)
            .with_capabilities(capabilities())
            .use_ratchet_tree_extension(true)
            .with_wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .build(&provider, &signer, credential)
            .unwrap();
        Raw {
            provider,
            signer,
            user_id: self.user_id.clone(),
            device_id: self.device_id.clone(),
            group: Some(group),
            keypair: self.keypair.clone(),
        }
    }

    pub fn join(&mut self, welcome_b64: &str) {
        let bytes = super::unb64(welcome_b64);
        let MlsMessageBodyIn::Welcome(welcome) =
            MlsMessageIn::tls_deserialize_exact(bytes.as_slice())
                .unwrap()
                .extract()
        else {
            panic!("not a welcome");
        };
        let config = MlsGroupJoinConfig::builder()
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        let group = StagedWelcome::new_from_welcome(&self.provider, &config, welcome, None)
            .unwrap()
            .into_group(&self.provider)
            .unwrap();
        self.group = Some(group);
    }

    pub fn group(&mut self) -> &mut MlsGroup {
        self.group.as_mut().unwrap()
    }

    /// Processes a commit or message from the group and merges a commit.
    pub fn process(&mut self, message_b64: &str) {
        let bytes = super::unb64(message_b64);
        let message = MlsMessageIn::tls_deserialize_exact(bytes.as_slice()).unwrap();
        let provider = &self.provider;
        let group = self.group.as_mut().unwrap();
        let processed = group
            .process_message(provider, message.try_into_protocol_message().unwrap())
            .unwrap();
        if let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() {
            group.merge_staged_commit(provider, *staged).unwrap();
        }
    }

    /// A commit with no proposals whose UpdatePath installs a new leaf: under another credential
    /// identity when `identity` is given, under a fresh signature key when `rotate` is set. The
    /// commit stays pending in this member's own group.
    pub fn path_commit(&mut self, identity: Option<&str>, rotate: bool) -> String {
        let new_signer = signer();
        let identity = identity
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}:{}", self.user_id, self.device_id));
        let keyed = if rotate { &new_signer } else { &self.signer };
        let credential_with_key = CredentialWithKey {
            credential: BasicCredential::new(identity.into_bytes()).into(),
            signature_key: keyed.public().into(),
        };
        let params = LeafNodeParameters::builder()
            .with_credential_with_key(credential_with_key.clone())
            .build();
        let provider = &self.provider;
        let group = self.group.as_mut().unwrap();
        let builder = group
            .commit_builder()
            .leaf_node_parameters(params)
            .load_psks(provider.storage())
            .unwrap();
        let bundle = if rotate {
            builder
                .build_with_new_signer(
                    provider.rand(),
                    provider.crypto(),
                    &self.signer,
                    NewSignerBundle {
                        signer: &new_signer,
                        credential_with_key,
                    },
                    |_| true,
                )
                .unwrap()
        } else {
            builder
                .build(provider.rand(), provider.crypto(), &self.signer, |_| true)
                .unwrap()
        };
        let bundle = bundle.stage_commit(provider).unwrap();
        out_b64(bundle.commit())
    }

    /// A commit of these adds and removes, left pending in this member's group; returns the
    /// commit and its Welcome in base64 (empty when the commit adds nothing).
    pub fn commit_with(
        &mut self,
        adds: Vec<KeyPackage>,
        removes: Vec<LeafNodeIndex>,
    ) -> (String, String) {
        let provider = &self.provider;
        let group = self.group.as_mut().unwrap();
        let bundle = group
            .commit_builder()
            .propose_adds(adds)
            .propose_removals(removes)
            .load_psks(provider.storage())
            .unwrap()
            .build(provider.rand(), provider.crypto(), &self.signer, |_| true)
            .unwrap()
            .stage_commit(provider)
            .unwrap();
        // A commit without adds has no Welcome: the empty string stands for none.
        let welcome = bundle
            .to_welcome_msg()
            .map(|w| out_b64(&w))
            .unwrap_or_default();
        (out_b64(bundle.commit()), welcome)
    }

    /// Drops this member's pending commit.
    pub fn clear(&mut self) {
        let provider = &self.provider;
        self.group
            .as_mut()
            .unwrap()
            .clear_pending_commit(provider.storage())
            .unwrap();
    }

    /// Merges this member's pending commit.
    pub fn merge(&mut self) {
        let provider = &self.provider;
        self.group
            .as_mut()
            .unwrap()
            .merge_pending_commit(provider)
            .unwrap();
    }

    pub fn leaf_of(&self, identity: &str) -> LeafNodeIndex {
        self.group
            .as_ref()
            .unwrap()
            .members()
            .find(|m| {
                BasicCredential::try_from(m.credential.clone())
                    .is_ok_and(|b| b.identity() == identity.as_bytes())
            })
            .map(|m| m.index)
            .unwrap()
    }
}

/// The KeyPackage inside a base64 MLSMessage, as a key package entry carries it.
pub fn key_package(b64: &str) -> KeyPackage {
    let bytes = super::unb64(b64);
    let MlsMessageBodyIn::KeyPackage(package) =
        MlsMessageIn::tls_deserialize_exact(bytes.as_slice())
            .unwrap()
            .extract()
    else {
        panic!("not a key package");
    };
    package
        .validate(
            OpenMlsRustCrypto::default().crypto(),
            ProtocolVersion::Mls10,
        )
        .unwrap()
}

pub fn out_b64(message: &MlsMessageOut) -> String {
    b64(&message.tls_serialize_detached().unwrap())
}
