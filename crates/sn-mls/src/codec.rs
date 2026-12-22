//! Small decoders shared by the modules: base64, decimal ids, the credential identity, fixed
//! length keys, bounded JSON, and randomness.

use crate::MlsError;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The largest JSON argument read, 4 MiB: 64 key packages and the directories of 64 users with 8
/// devices each fit many times over.
pub(crate) const MAX_JSON: usize = 4 << 20;

/// The largest base64 MLS message read, 1 MiB: the 512 KiB caps on commits and welcomes of
/// DESIGN 4.10.4 encode to about 683 KiB.
pub(crate) const MAX_MESSAGE_B64: usize = 1 << 20;

pub(crate) fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Decodes standard base64 with padding; `what` names the field in the error.
pub(crate) fn unb64(text: &str, what: &str) -> Result<Vec<u8>, MlsError> {
    STANDARD
        .decode(text)
        .map_err(|_| MlsError::Input(format!("{what} is not base64")))
}

/// Decodes base64 that must hold exactly N bytes.
pub(crate) fn unb64_array<const N: usize>(text: &str, what: &str) -> Result<[u8; N], MlsError> {
    array(&unb64(text, what)?, what)
}

pub(crate) fn array<const N: usize>(bytes: &[u8], what: &str) -> Result<[u8; N], MlsError> {
    bytes
        .try_into()
        .map_err(|_| MlsError::Input(format!("{what} must be {N} bytes")))
}

/// Parses an epoch written as ASCII decimal: `0`, or digits with no sign and no leading zero,
/// within u64. `Input` otherwise. Only the wasm binding takes an epoch as text.
#[cfg(target_arch = "wasm32")]
pub(crate) fn parse_epoch(text: &str) -> Result<u64, MlsError> {
    let canonical = text == "0"
        || (!text.is_empty()
            && text.len() <= 20
            && text.bytes().all(|b| b.is_ascii_digit())
            && !text.starts_with('0'));
    canonical
        .then(|| text.parse::<u64>().ok())
        .flatten()
        .ok_or_else(|| MlsError::Input("expected_epoch is not a decimal epoch".into()))
}

/// Parses an id written as ASCII decimal: digits only, no sign, no leading zero, a positive
/// i64. One id has one spelling, so the credential identity of a device is unique.
pub(crate) fn parse_id(text: &str, what: &str) -> Result<i64, MlsError> {
    let canonical = !text.is_empty()
        && text.len() <= 19
        && text.bytes().all(|b| b.is_ascii_digit())
        && !text.starts_with('0');
    let id = if canonical {
        text.parse::<i64>().ok()
    } else {
        None
    };
    id.ok_or_else(|| MlsError::Input(format!("{what} is not a decimal id")))
}

/// The MLS credential identity of a device: `<user_id>:<device_id>` in ASCII decimal.
pub(crate) fn credential_identity(user_id: &str, device_id: &str) -> Result<Vec<u8>, MlsError> {
    parse_id(user_id, "user_id")?;
    parse_id(device_id, "device_id")?;
    Ok(format!("{user_id}:{device_id}").into_bytes())
}

/// Splits a credential identity back into (user_id, device_id), refusing any other spelling.
pub(crate) fn split_identity(identity: &[u8]) -> Result<(String, String), MlsError> {
    let bad = || MlsError::Untrusted("credential identity is not <user_id>:<device_id>".into());
    let text = std::str::from_utf8(identity).map_err(|_| bad())?;
    let (user_id, device_id) = text.split_once(':').ok_or_else(bad)?;
    parse_id(user_id, "user_id").map_err(|_| bad())?;
    parse_id(device_id, "device_id").map_err(|_| bad())?;
    Ok((user_id.to_owned(), device_id.to_owned()))
}

/// Reads a JSON argument of at most MAX_JSON bytes. serde_json stops at 128 levels of nesting,
/// so deep input is an error, not a stack overflow.
pub(crate) fn from_json<T: serde::de::DeserializeOwned>(
    text: &str,
    what: &str,
) -> Result<T, MlsError> {
    if text.len() > MAX_JSON {
        return Err(MlsError::Input(format!(
            "{what} is larger than {MAX_JSON} bytes"
        )));
    }
    // Only the class and position of the error: serde's own message can quote input values.
    serde_json::from_str(text).map_err(|e| {
        MlsError::Input(format!(
            "{what}: {:?} error at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        ))
    })
}

pub(crate) fn to_json<T: serde::Serialize>(value: &T) -> Result<String, MlsError> {
    serde_json::to_string(value).map_err(|e| MlsError::State(format!("json: {e}")))
}

/// Counts the bytes written to it, for [`to_json_exact`].
struct Count(usize);

impl std::io::Write for Count {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// JSON of a value that holds a secret, written into one buffer sized before writing: no growth
/// of the buffer leaves a copy of a part of it in a freed allocation. The value is serialized
/// twice, once to count and once to write.
pub(crate) fn to_json_exact<T: serde::Serialize>(value: &T) -> Result<String, MlsError> {
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| MlsError::State(format!("json: {e}")))?;
    let mut out = Vec::with_capacity(count.0);
    serde_json::to_writer(&mut out, value).map_err(|e| MlsError::State(format!("json: {e}")))?;
    String::from_utf8(out).map_err(|_| MlsError::State("json: not UTF-8".into()))
}

/// Fills `buf` from the operating system's generator (crypto.getRandomValues in a browser).
pub(crate) fn random(buf: &mut [u8]) -> Result<(), MlsError> {
    getrandom::fill(buf).map_err(|_| MlsError::Crypto("no randomness available".into()))
}

/// At most the first 64 bytes of an input value, cut on a character boundary, for error
/// messages that name it.
pub(crate) fn clip(text: &str) -> &str {
    let mut end = text.len().min(64);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}
