//! The JSON shapes listed under DESIGN 4.2.14. Field order follows the listing. Inputs written
//! by the server accept fields added later; the ones this crate writes are exact.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An entry of key_packages_json.
#[derive(Deserialize)]
pub(crate) struct KeyPackageEntry {
    pub user_id: String,
    pub device_id: String,
    pub key_package: String,
}

/// The Directory shape of DESIGN 4.4.2.
#[derive(Deserialize)]
pub(crate) struct Directory {
    pub user_id: String,
    pub identity_key: String,
    pub identity_seq: i64,
    pub prev_identity_key: Option<String>,
    pub rotation_signature: Option<String>,
    pub rotation_due: bool,
    pub identity_reset_at: Option<String>,
    pub devices: Vec<PublicDevice>,
}

#[derive(Deserialize)]
pub(crate) struct PublicDevice {
    pub id: String,
    pub signature_key: String,
    pub certificate: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

/// One pin: the identity key seen for a user and its seq.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    pub identity_key: String,
    pub seq: i64,
}

/// Pins, keyed by user id; a BTreeMap so the output is written in one order.
pub(crate) type Pins = BTreeMap<String, Pin>;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dev {
    pub user_id: String,
    pub device_id: String,
}

#[derive(Serialize)]
pub(crate) struct Identity {
    pub seed: String,
    pub public: String,
}

/// The escrow fields of IdentityUpload (DESIGN 4.4.2).
#[derive(Serialize)]
pub(crate) struct EscrowUpload {
    pub escrow: String,
    pub escrow_salt: String,
}

#[derive(Serialize)]
pub(crate) struct PinsUpdate {
    pub pins: Pins,
    pub changed: Vec<Change>,
}

#[derive(Serialize)]
pub(crate) struct Change {
    pub user_id: String,
    pub kind: ChangeKind,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChangeKind {
    Rotated,
    Reset,
    Unexplained,
}

#[derive(Serialize)]
pub(crate) struct CommitOut {
    pub commit: String,
    pub welcome: Option<String>,
    pub epoch: u64,
    pub added: Vec<Dev>,
    pub removed: Vec<Dev>,
}

#[derive(Serialize)]
pub(crate) struct Joined {
    pub group_id: String,
    pub epoch: u64,
    pub members: Vec<Member>,
}

#[derive(Serialize)]
pub(crate) struct Encrypted {
    pub mls_message: String,
    pub epoch: u64,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Processed {
    Application {
        sender: Dev,
        plaintext: String,
    },
    /// A received commit that passed every check and was merged: the group it belongs to, the
    /// epoch it made, and each added and removed leaf with its credential and signature key.
    Commit {
        group_id: String,
        epoch: u64,
        added: Vec<Member>,
        removed: Vec<Member>,
    },
    /// A message of this device that the delivery service sent back: nothing changed. A commit
    /// of its own that is still pending is merged by the caller with `merge_pending_commit`.
    /// `epoch` is the epoch an echoed application message was sent at, and the group's current
    /// epoch for an echoed commit.
    Own {
        group_id: String,
        epoch: u64,
    },
    /// A received commit that passed every check and removed this device: the group's state is
    /// forgotten and the epoch it reached is kept, so no Welcome of that epoch or older joins.
    Evicted {
        group_id: String,
        epoch: u64,
    },
}

#[derive(Serialize)]
pub(crate) struct Member {
    pub user_id: String,
    pub device_id: String,
    pub signature_key: String,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

    use super::*;

    /// The shapes written exactly, field order included.
    #[test]
    fn processed_shapes_written_exactly() {
        let dev = Dev {
            user_id: "1".into(),
            device_id: "2".into(),
        };
        let cases = [
            (
                Processed::Application {
                    sender: dev.clone(),
                    plaintext: "aGk=".into(),
                },
                r#"{"kind":"application","sender":{"user_id":"1","device_id":"2"},"plaintext":"aGk="}"#,
            ),
            (
                Processed::Commit {
                    group_id: "Zw==".into(),
                    epoch: 3,
                    added: vec![Member {
                        user_id: "1".into(),
                        device_id: "2".into(),
                        signature_key: "AA==".into(),
                    }],
                    removed: vec![],
                },
                r#"{"kind":"commit","group_id":"Zw==","epoch":3,"added":[{"user_id":"1","device_id":"2","signature_key":"AA=="}],"removed":[]}"#,
            ),
        ];
        for (value, text) in cases {
            assert_eq!(serde_json::to_string(&value).unwrap(), text);
        }
        let out = CommitOut {
            commit: "Yw==".into(),
            welcome: None,
            epoch: 0,
            added: vec![],
            removed: vec![dev],
        };
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            r#"{"commit":"Yw==","welcome":null,"epoch":0,"added":[],"removed":[{"user_id":"1","device_id":"2"}]}"#
        );
        let change = Change {
            user_id: "1".into(),
            kind: ChangeKind::Unexplained,
        };
        assert_eq!(
            serde_json::to_string(&change).unwrap(),
            r#"{"user_id":"1","kind":"unexplained"}"#
        );
    }
}
