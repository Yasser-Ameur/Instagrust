//! Blob keys and blob names (DESIGN 4.2.3). A parsed name is the only way text from a request
//! becomes a path, so `parse` accepts exactly the canonical form and nothing else.

/// The 32 byte HMAC of a blob's bytes under the server's blob key secret.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BlobKey(pub [u8; 32]);

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Lower case hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 15] {
            out.push(
                HEX_DIGITS
                    .get(usize::from(nibble))
                    .copied()
                    .map_or('0', char::from),
            );
        }
    }
    out
}

impl BlobKey {
    /// 64 lower case hex characters.
    pub fn to_hex(&self) -> String {
        hex(&self.0)
    }

    /// Exactly 64 lower case hex characters; anything else, upper case included, is `None`.
    pub fn from_hex(s: &str) -> Option<BlobKey> {
        let digits = s.as_bytes();
        if digits.len() != 64 {
            return None;
        }
        let mut key = [0u8; 32];
        let (pairs, _) = digits.as_chunks::<2>();
        for (byte, [high, low]) in key.iter_mut().zip(pairs) {
            *byte = (nibble(*high)? << 4) | nibble(*low)?;
        }
        Some(BlobKey(key))
    }
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// The extension of a blob, stored as 1 to 7 in this order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ext {
    Jpg,
    M3u8,
    M4s,
    Mp4,
    Bin,
    Tar,
    /// A photo that has no public address, the photo of an Instant: the media host answers the
    /// 404 of a missing blob for this extension and only the server reads the file.
    Private,
}

impl Ext {
    const ALL: [Ext; 7] = [
        Ext::Jpg,
        Ext::M3u8,
        Ext::M4s,
        Ext::Mp4,
        Ext::Bin,
        Ext::Tar,
        Ext::Private,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Ext::Jpg => "jpg",
            Ext::M3u8 => "m3u8",
            Ext::M4s => "m4s",
            Ext::Mp4 => "mp4",
            Ext::Bin => "bin",
            Ext::Tar => "tar",
            Ext::Private => "priv",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Ext::Jpg => "image/jpeg",
            Ext::M3u8 => "application/vnd.apple.mpegurl",
            Ext::M4s => "video/iso.segment",
            Ext::Mp4 => "video/mp4",
            Ext::Bin => "application/octet-stream",
            Ext::Tar => "application/x-tar",
            Ext::Private => "image/jpeg",
        }
    }

    pub fn as_i16(self) -> i16 {
        match self {
            Ext::Jpg => 1,
            Ext::M3u8 => 2,
            Ext::M4s => 3,
            Ext::Mp4 => 4,
            Ext::Bin => 5,
            Ext::Tar => 6,
            Ext::Private => 7,
        }
    }

    pub fn from_i16(v: i16) -> Option<Ext> {
        Ext::ALL.into_iter().find(|ext| ext.as_i16() == v)
    }

    fn from_str(s: &str) -> Option<Ext> {
        Ext::ALL.into_iter().find(|ext| ext.as_str() == s)
    }
}

/// A blob key and its extension: the name of one file in the store.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BlobName {
    pub key: BlobKey,
    pub ext: Ext,
}

impl BlobName {
    /// `ab/cd/<64 hex>.<ext>`, relative to the blobs directory. Every component is lower case
    /// hex, a dot and a fixed extension, so none is a reserved device name on Windows.
    pub fn rel_path(&self) -> String {
        let hex = self.key.to_hex();
        format!(
            "{}/{}/{hex}.{}",
            hex.get(..2).unwrap_or_default(),
            hex.get(2..4).unwrap_or_default(),
            self.ext.as_str()
        )
    }

    /// `<64 hex>.<ext>` in lower case and nothing else: no path, no case folding, no spaces.
    pub fn parse(s: &str) -> Option<BlobName> {
        let (hex, ext) = s.split_once('.')?;
        Some(BlobName {
            key: BlobKey::from_hex(hex)?,
            ext: Ext::from_str(ext)?,
        })
    }

    /// `<64 hex>.<ext>`, the form `parse` reads.
    pub fn to_api(&self) -> String {
        format!("{}.{}", self.key.to_hex(), self.ext.as_str())
    }
}
