//! Visitor passkey ceremonies (sign up and sign in), held by the client.
//!
//! The server keeps nothing per visitor start, so no number of starts, from any number of
//! addresses, can push out another visitor's ceremony. A start seals the ceremony state with
//! AES-256-GCM and gives it to the client as the opaque `challenge_id`; the finish sends it back.
//! The ceremony's kind is the associated data, so a sign in token cannot open as a sign up.
//!
//! Each token carries its sequence number in this sealer and its issue time, in milliseconds of
//! the sealer's own monotonic clock (an `Instant` taken when the sealer is made), so a step of
//! the wall clock can neither reopen nor extend a token; it is refused once `CHALLENGE_TTL` has
//! passed. The nonce is a random 4 byte prefix drawn with the key, followed by the 64 bit
//! sequence number: unique by construction for every token this key seals, never drawn at
//! random.
//!
//! A token also carries its issue time on the wall clock, used only to compare with when the
//! database says a passkey was last used: whether a use came between the start and the finish.
//!
//! The sealer remembers no token. A token's single use is enforced where the ceremony writes:
//! a sign in by the passkey row, which keeps the sealer id and the sequence number of the last
//! token it accepted; a sign up by the primary keys of the user and the credential it creates.
//!
//! The key and the sealer id are drawn at random when the process starts and never leave it, so
//! tokens die with the process, as kept ceremonies did.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Nonce, Payload};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sn_core::{ApiError, ErrorCode};

use crate::challenges::CHALLENGE_TTL;

const PREFIX_BYTES: usize = 4;
const NONCE_BYTES: usize = 12;

/// What a token was started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Signup,
    Login,
}

impl Kind {
    fn label(self) -> &'static [u8] {
        match self {
            Kind::Signup => b"passkey sign up ceremony",
            Kind::Login => b"passkey sign in ceremony",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    seq: u64,
    issued_ms: u64,
    issued_unix_us: i64,
    ceremony: T,
}

/// An opened token: its sequence number in this sealer, its issue time on the sealer's clock,
/// its issue time on the wall clock and the ceremony it carries.
pub(crate) struct Opened<T> {
    pub(crate) seq: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) issued_ms: u64,
    /// Microseconds since 1970 on this host's wall clock, compared with the database's
    /// `last_used_at` of a passkey; never used for expiry.
    pub(crate) issued_unix_us: i64,
    pub(crate) ceremony: T,
}

/// Microseconds since 1970 on the wall clock.
fn unix_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

pub(crate) struct Sealer {
    cipher: Aes256Gcm,
    /// Names this process's sealer in the passkey rows, so a row compares sequence numbers only
    /// with tokens of the same sealer.
    id: i64,
    prefix: [u8; PREFIX_BYTES],
    seq: AtomicU64,
    epoch: Instant,
    /// Added to the clock, so a test can move time on.
    #[cfg(test)]
    skew_ms: AtomicU64,
}

impl Sealer {
    pub(crate) fn new() -> Result<Sealer, String> {
        let mut key = [0u8; 32];
        let mut prefix = [0u8; PREFIX_BYTES];
        let mut id = [0u8; 8];
        getrandom::fill(&mut key)
            .and_then(|()| getrandom::fill(&mut prefix))
            .and_then(|()| getrandom::fill(&mut id))
            .map_err(|e| format!("drawing the ceremony key: {e}"))?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        Ok(Sealer {
            cipher,
            id: i64::from_be_bytes(id),
            prefix,
            seq: AtomicU64::new(0),
            epoch: Instant::now(),
            #[cfg(test)]
            skew_ms: AtomicU64::new(0),
        })
    }

    pub(crate) fn id(&self) -> i64 {
        self.id
    }

    fn now_ms(&self) -> u64 {
        let now = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        #[cfg(test)]
        let now = now.saturating_add(self.skew_ms.load(Ordering::Relaxed));
        now
    }

    fn ttl_ms() -> u64 {
        u64::try_from(CHALLENGE_TTL.as_millis()).unwrap_or(u64::MAX)
    }

    /// Seals `ceremony` of `kind` into a token for the client.
    pub(crate) fn seal<T: Serialize>(&self, kind: Kind, ceremony: T) -> Result<String, ApiError> {
        self.seal_at(kind, ceremony, unix_us())
    }

    /// Seals as `seal` does, as issued at `issued_unix_us` on the wall clock.
    #[cfg(test)]
    pub(crate) fn seal_issued_at<T: Serialize>(
        &self,
        kind: Kind,
        ceremony: T,
        issued_unix_us: i64,
    ) -> String {
        self.seal_at(kind, ceremony, issued_unix_us).unwrap()
    }

    fn seal_at<T: Serialize>(
        &self,
        kind: Kind,
        ceremony: T,
        issued_unix_us: i64,
    ) -> Result<String, ApiError> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut nonce = [0u8; NONCE_BYTES];
        nonce[..PREFIX_BYTES].copy_from_slice(&self.prefix);
        nonce[PREFIX_BYTES..].copy_from_slice(&seq.to_be_bytes());
        let envelope = Envelope {
            seq,
            issued_ms: self.now_ms(),
            issued_unix_us,
            ceremony,
        };
        let plain = serde_json::to_vec(&envelope)
            .map_err(|e| ApiError::internal("writing a ceremony token", &e))?;
        let sealed = self
            .cipher
            .encrypt(
                &Nonce::<Aes256Gcm>::from(nonce),
                Payload {
                    msg: &plain,
                    aad: kind.label(),
                },
            )
            .map_err(|_| ApiError::new(ErrorCode::Internal, "sealing a ceremony token failed"))?;
        let mut token = nonce.to_vec();
        token.extend_from_slice(&sealed);
        Ok(URL_SAFE_NO_PAD.encode(token))
    }

    /// Opens a token of `kind`: None when it is not one this process sealed for that kind, was
    /// altered, or is older than `CHALLENGE_TTL` on the sealer's clock.
    pub(crate) fn open<T: DeserializeOwned>(&self, kind: Kind, token: &str) -> Option<Opened<T>> {
        let bytes = URL_SAFE_NO_PAD.decode(token.as_bytes()).ok()?;
        if bytes.len() <= NONCE_BYTES {
            return None;
        }
        let (nonce, sealed) = bytes.split_at(NONCE_BYTES);
        let nonce: [u8; NONCE_BYTES] = nonce.try_into().ok()?;
        let plain = self
            .cipher
            .decrypt(
                &Nonce::<Aes256Gcm>::from(nonce),
                Payload {
                    msg: sealed,
                    aad: kind.label(),
                },
            )
            .ok()?;
        let envelope: Envelope<T> = serde_json::from_slice(&plain).ok()?;
        let age = self.now_ms().checked_sub(envelope.issued_ms)?;
        (age < Self::ttl_ms()).then_some(Opened {
            seq: envelope.seq,
            issued_ms: envelope.issued_ms,
            issued_unix_us: envelope.issued_unix_us,
            ceremony: envelope.ceremony,
        })
    }

    /// Moves the clock `by` into the future, as if that time had gone by.
    #[cfg(test)]
    pub(crate) fn age(&self, by: std::time::Duration) {
        let by = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.skew_ms.fetch_add(by, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_opens_for_its_kind_once_sealed_and_not_after_it_expires() {
        let sealer = Sealer::new().unwrap();
        let token = sealer.seal(Kind::Login, 7_u32).unwrap();
        assert_eq!(sealer.open::<u32>(Kind::Login, &token).unwrap().ceremony, 7);
        assert!(sealer.open::<u32>(Kind::Signup, &token).is_none());
        assert!(
            Sealer::new()
                .unwrap()
                .open::<u32>(Kind::Login, &token)
                .is_none()
        );
        sealer.age(CHALLENGE_TTL);
        assert!(sealer.open::<u32>(Kind::Login, &token).is_none());
    }

    #[test]
    fn token_time_is_the_sealers_own_clock_not_the_wall_clock() {
        let sealer = Sealer::new().unwrap();
        let token = sealer.seal(Kind::Login, 0_u32).unwrap();
        let opened = sealer.open::<u32>(Kind::Login, &token).unwrap();
        // Milliseconds since the sealer was made, not since 1970: a wall clock step moves nothing.
        assert!(opened.issued_ms < 60_000, "{}", opened.issued_ms);
    }

    #[test]
    fn nonces_are_one_prefix_and_a_counter() {
        let sealer = Sealer::new().unwrap();
        let nonce = |token: &str| URL_SAFE_NO_PAD.decode(token).unwrap()[..12].to_vec();
        let first = nonce(&sealer.seal(Kind::Login, 0_u32).unwrap());
        let second = nonce(&sealer.seal(Kind::Signup, 0_u32).unwrap());
        assert_eq!(first[..4], second[..4]);
        let count = |n: &[u8]| u64::from_be_bytes(n[4..].try_into().unwrap());
        assert_eq!(count(&second), count(&first) + 1);
    }
}
