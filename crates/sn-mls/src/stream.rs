//! STREAM encryption over AES-256-GCM (DESIGN 4.10.9), for attachments, history archives and
//! backups. A stream starts with 16 random bytes, its salt, drawn by the sealer; the chunks are
//! sealed under `derive_key(key, salt, "sn stream v1")`. The plaintext is cut into 65,536 byte
//! chunks; chunk `i` is sealed with the nonce `[0u8; 7] || u32_be(i) || [last as u8]` and empty
//! associated data, and the sealed chunks follow the salt one after the other. The final chunk
//! holds 1 to 65,536 bytes, or 0 for an empty plaintext, so a stream of n bytes is
//! 16 + n + 16 x max(1, ceil(n / 65,536)) bytes. Truncation, reordering, a dropped or duplicated
//! final chunk, a cut or missing salt and a chunk taken from another stream all fail to open.
//!
//! Keys: because every stream draws its own salt, sealing twice under one key (an archive sent
//! again after a network error, under a key derived the same way) gives unrelated ciphertexts.
//! Callers have no salt to manage.
//!
//! Two interfaces give the same format. [`StreamSealer`] and [`StreamOpener`] take the stream in
//! pieces of any size and hold at most one chunk and a piece of the next, so a stream of any
//! length needs a few chunks of memory. [`seal`] and [`open`] are thin wrappers that take and
//! return whole buffers, so they need the input and the output in memory at once.

use crate::MlsError;
use crate::codec::random;
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut as _, KeyInit as _, Nonce, Tag};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroize as _;

pub const CHUNK: usize = 65_536;
/// The random salt at the start of every stream.
pub const SALT: usize = 16;
const TAG: usize = 16;
const SEALED: usize = CHUNK + TAG;

/// A fresh random 32 byte key.
#[allow(
    clippy::expect_used,
    reason = "the signature has no error path, and a key from a failed generator must never be used"
)]
pub fn random_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    random(&mut key).expect("the operating system's random generator failed");
    key
}

/// HKDF-SHA256 of `ikm` with `salt`, expanded with `info` to 32 bytes.
#[allow(
    clippy::expect_used,
    reason = "HKDF-SHA256 expands to at most 8,160 bytes, so 32 bytes cannot fail"
)]
pub fn derive_key(ikm: &[u8], salt: &[u8], info: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info.as_bytes(), &mut out)
        .expect("32 bytes is within the HKDF-SHA256 output limit");
    out
}

fn nonce(index: u32, last: bool) -> Nonce<Aes256Gcm> {
    let [a, b, c, d] = index.to_be_bytes();
    Nonce::<Aes256Gcm>::from([0, 0, 0, 0, 0, 0, 0, a, b, c, d, u8::from(last)])
}

/// The key of one stream: the caller's key with the stream's salt.
fn stream_cipher(key: &[u8; 32], salt: &[u8; SALT]) -> Aes256Gcm {
    let mut subkey = derive_key(key, salt, "sn stream v1");
    let cipher = Aes256Gcm::new(&subkey.into());
    subkey.fill(0);
    cipher
}

fn crypto_err() -> MlsError {
    MlsError::Crypto("the stream does not open".into())
}

/// Seals a stream piece by piece. `update` returns the chunks that are complete and known not to
/// be last; `finish` seals what remains as the final chunk. The output is byte for byte what
/// [`seal`] gives for the concatenated input.
pub struct StreamSealer {
    cipher: Aes256Gcm,
    /// The salt, until the first output carries it.
    salt: Option<[u8; SALT]>,
    index: u32,
    /// Plaintext not yet sealed: at most one chunk, held back until more input proves it is not
    /// the final one. Its capacity is one chunk from the start, so it never grows, and it is
    /// zeroed, spare capacity included, each time it is emptied and when the sealer drops.
    pending: Vec<u8>,
}

impl Drop for StreamSealer {
    fn drop(&mut self) {
        self.pending.zeroize();
    }
}

impl StreamSealer {
    /// A sealer for one stream under `key`, with a fresh salt; the key may seal other streams.
    #[allow(
        clippy::expect_used,
        reason = "the signature has no error path, and a stream without a fresh salt must never be sealed"
    )]
    pub fn new(key: [u8; 32]) -> StreamSealer {
        let mut salt = [0u8; SALT];
        random(&mut salt).expect("the operating system's random generator failed");
        StreamSealer {
            cipher: stream_cipher(&key, &salt),
            salt: Some(salt),
            index: 0,
            pending: Vec::with_capacity(CHUNK),
        }
    }

    /// Writes the salt to `out` if no output has carried it yet.
    fn emit_salt(&mut self, out: &mut Vec<u8>) {
        if let Some(salt) = self.salt.take() {
            out.extend_from_slice(&salt);
        }
    }

    /// Seals the pending chunk, flagged last or not, and appends it to `out`.
    fn seal_pending(&mut self, last: bool, out: &mut Vec<u8>) -> Result<(), MlsError> {
        let start = out.len();
        out.extend_from_slice(&self.pending);
        let body = out
            .get_mut(start..)
            .ok_or_else(|| MlsError::State("stream buffer".into()))?;
        let tag =
            match self
                .cipher
                .encrypt_inout_detached(&nonce(self.index, last), b"", body.into())
            {
                Ok(tag) => tag,
                Err(_) => {
                    // The copy in `out` is still plaintext.
                    body.zeroize();
                    return Err(MlsError::Crypto("a chunk did not seal".into()));
                }
            };
        out.extend_from_slice(&tag);
        self.pending.zeroize();
        self.index = self
            .index
            .checked_add(1)
            .ok_or_else(|| MlsError::Input("a stream holds fewer than 2^32 chunks".into()))?;
        Ok(())
    }

    /// Seals the complete chunks of `plaintext` into `out`, holding the last one back.
    fn feed(&mut self, plaintext: &[u8], out: &mut Vec<u8>) -> Result<(), MlsError> {
        self.emit_salt(out);
        let mut rest = plaintext;
        while !rest.is_empty() {
            if self.pending.len() == CHUNK {
                // More input follows a full chunk, so that chunk is not the last.
                self.seal_pending(false, out)?;
            }
            let room = CHUNK - self.pending.len();
            let (now, later) = rest.split_at(room.min(rest.len()));
            self.pending.extend_from_slice(now);
            rest = later;
        }
        Ok(())
    }

    /// Takes the next piece of plaintext, of any length, and returns the sealed chunks it
    /// completed (possibly none).
    pub fn update(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, MlsError> {
        let mut out =
            Vec::with_capacity(SALT + (self.pending.len() + plaintext.len()) / CHUNK * SEALED);
        self.feed(plaintext, &mut out)?;
        Ok(out)
    }

    /// Takes the last piece of plaintext and returns the remaining sealed chunks, the final one
    /// flagged last.
    pub fn finish(mut self, last: &[u8]) -> Result<Vec<u8>, MlsError> {
        let mut out = Vec::with_capacity(SALT + self.pending.len() + last.len() + 2 * TAG);
        self.feed(last, &mut out)?;
        self.seal_pending(true, &mut out)?;
        Ok(out)
    }
}

/// Opens a stream piece by piece. The plaintext of a chunk is returned once a later byte proves
/// the chunk is not the last: it is authentic, but the stream is not proven complete until
/// [`StreamOpener::finish`] returns `Ok`. A caller that writes chunks to disk as they come must
/// discard them all if `finish` fails or never runs.
pub struct StreamOpener {
    /// The caller's key until the salt is read, then zeros.
    key: [u8; 32],
    /// The salt bytes read so far.
    salt: Vec<u8>,
    /// The stream's cipher, once the salt is complete.
    cipher: Option<Aes256Gcm>,
    index: u32,
    /// Ciphertext not yet opened: at most one sealed chunk and a piece of the next.
    pending: Vec<u8>,
    /// Set by any failure: the opener then refuses everything.
    failed: bool,
}

impl StreamOpener {
    pub fn new(key: [u8; 32]) -> StreamOpener {
        StreamOpener {
            key,
            salt: Vec::with_capacity(SALT),
            cipher: None,
            index: 0,
            pending: Vec::with_capacity(SEALED + 1),
            failed: false,
        }
    }

    /// Opens the first `len` bytes of the pending ciphertext as chunk `index` and appends the
    /// plaintext to `out`.
    fn open_front(&mut self, len: usize, last: bool, out: &mut Vec<u8>) -> Result<(), MlsError> {
        if !(TAG..=SEALED).contains(&len) || len > self.pending.len() {
            return Err(crypto_err());
        }
        let cipher = self.cipher.as_ref().ok_or_else(crypto_err)?;
        let (chunk, _) = self.pending.split_at(len);
        let (body, tag) = chunk.split_at(len - TAG);
        let tag = Tag::<Aes256Gcm>::try_from(tag).map_err(|_| crypto_err())?;
        let start = out.len();
        out.extend_from_slice(body);
        let opened = match out.get_mut(start..) {
            Some(buf) => {
                cipher.decrypt_inout_detached(&nonce(self.index, last), b"", buf.into(), &tag)
            }
            None => return Err(crypto_err()),
        };
        if opened.is_err() {
            if let Some(buf) = out.get_mut(start..) {
                buf.fill(0);
            }
            out.truncate(start);
            return Err(crypto_err());
        }
        self.pending.drain(..len);
        self.index = self.index.checked_add(1).ok_or_else(crypto_err)?;
        Ok(())
    }

    fn guard<T>(&mut self, result: Result<T, MlsError>) -> Result<T, MlsError> {
        if result.is_err() {
            self.failed = true;
            self.pending.clear();
        }
        result
    }

    /// Opens into `out` every chunk of `ciphertext` that later bytes prove is not the last.
    fn feed(&mut self, ciphertext: &[u8], out: &mut Vec<u8>) -> Result<(), MlsError> {
        if self.failed {
            return Err(crypto_err());
        }
        let mut rest = ciphertext;
        if self.cipher.is_none() {
            let (salt, later) = rest.split_at((SALT - self.salt.len()).min(rest.len()));
            self.salt.extend_from_slice(salt);
            rest = later;
            if let Ok(salt) = <[u8; SALT]>::try_from(self.salt.as_slice()) {
                self.cipher = Some(stream_cipher(&self.key, &salt));
                self.key.fill(0);
            }
        }
        let mut result = Ok(());
        while result.is_ok() && !rest.is_empty() {
            if self.pending.len() > SEALED {
                // Bytes after a full sealed chunk: that chunk is a middle one.
                result = self.open_front(SEALED, false, out);
                continue;
            }
            let room = SEALED + 1 - self.pending.len();
            let (now, later) = rest.split_at(room.min(rest.len()));
            self.pending.extend_from_slice(now);
            rest = later;
        }
        if result.is_ok() && self.pending.len() > SEALED {
            result = self.open_front(SEALED, false, out);
        }
        self.guard(result)
    }

    /// Takes the next piece of ciphertext, of any length, and returns the plaintext of the
    /// chunks it proved are not the last.
    pub fn update(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, MlsError> {
        let mut out = Vec::with_capacity((self.pending.len() + ciphertext.len()) / SEALED * CHUNK);
        self.feed(ciphertext, &mut out)?;
        Ok(out)
    }

    /// Takes the last piece of ciphertext and returns the remaining plaintext, after checking
    /// that the stream ends with its final chunk. Only an `Ok` here proves the stream complete.
    pub fn finish(mut self, last: &[u8]) -> Result<Vec<u8>, MlsError> {
        let mut out = Vec::with_capacity(self.pending.len() + last.len());
        self.feed(last, &mut out)?;
        let len = self.pending.len();
        let result = self.open_front(len, true, &mut out);
        self.guard(result).map(|()| out)
    }
}

/// Seals `plaintext` under `key` with a fresh salt.
#[allow(
    clippy::expect_used,
    reason = "sealing fails only past 2^32 chunks (256 TiB), which no buffer in memory reaches; the signature has no error path"
)]
pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
    let chunks = plaintext.len().div_ceil(CHUNK).max(1);
    let mut out = Vec::with_capacity(SALT + plaintext.len() + chunks * TAG);
    let mut sealer = StreamSealer::new(*key);
    sealer
        .feed(plaintext, &mut out)
        .expect("fewer than 2^32 chunks");
    sealer
        .seal_pending(true, &mut out)
        .expect("fewer than 2^32 chunks");
    out
}

/// Opens a sealed stream; any change, cut, reordering or extension fails with `Crypto`, and no
/// unauthenticated plaintext is returned.
pub fn open(key: &[u8; 32], ciphertext: &[u8]) -> Result<Vec<u8>, MlsError> {
    let body = ciphertext.len().checked_sub(SALT).ok_or_else(crypto_err)?;
    let chunks = body.div_ceil(SEALED).max(1);
    let plain_len = body.checked_sub(chunks * TAG).ok_or_else(crypto_err)?;
    let mut opener = StreamOpener::new(*key);
    let mut out = Vec::with_capacity(plain_len);
    let result = opener.feed(ciphertext, &mut out).and_then(|()| {
        let len = opener.pending.len();
        opener.open_front(len, true, &mut out)
    });
    if let Err(e) = result {
        out.fill(0);
        return Err(e);
    }
    Ok(out)
}
