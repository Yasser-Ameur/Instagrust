//! The blob key secret and the keyed hash that turns bytes into a blob key (DESIGN 4.2.3).

use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::BlobKey;

const SECRET_LEN: usize = 32;
const READ_SIZE: usize = 64 * 1024;

/// Holds the blob key secret. Two secrets give two keys for the same bytes, so a client cannot
/// probe whether the server holds a known file.
pub struct KeyDeriver {
    secret: [u8; SECRET_LEN],
}

impl KeyDeriver {
    pub fn new(secret: [u8; 32]) -> KeyDeriver {
        KeyDeriver { secret }
    }

    /// Reads the 32 byte secret at `path`, or creates it from the system random source. A file of
    /// any other length is `InvalidData` and is left alone. On unix the file is created with mode
    /// 0600, and an existing file that group or others can access is refused with
    /// `PermissionDenied` rather than used. Windows has no such mode, so the file takes the access
    /// list of its directory.
    ///
    /// The secret is written to a temporary file first and linked into place, which fails if the
    /// name exists. A reader therefore never sees a short file, and callers that race all end up
    /// with the same secret.
    pub fn load_or_create(path: &Path) -> std::io::Result<KeyDeriver> {
        match read_secret(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            other => return other.map(KeyDeriver::new),
        }
        remove_stale_temporaries(path);
        let mut secret = [0u8; SECRET_LEN];
        getrandom::fill(&mut secret).map_err(std::io::Error::other)?;
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).map_err(std::io::Error::other)?;
        let mut tmp_name = path.as_os_str().to_owned();
        tmp_name.push(format!(".{}.tmp", crate::name::hex(&suffix)));
        let tmp = std::path::PathBuf::from(tmp_name);
        write_new(&tmp, &secret)?;
        let linked = std::fs::hard_link(&tmp, path);
        let _ = std::fs::remove_file(&tmp);
        match linked {
            Ok(()) => Ok(KeyDeriver::new(secret)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                read_secret(path).map(KeyDeriver::new)
            }
            Err(e) => Err(e),
        }
    }

    pub fn hasher(&self) -> KeyHasher {
        KeyHasher {
            mac: new_mac(&self.secret),
        }
    }

    /// The key of the file at `path`, read in 64 KiB pieces.
    pub fn key_of_file(&self, path: &Path) -> std::io::Result<BlobKey> {
        let mut file = std::fs::File::open(path)?;
        let mut hasher = self.hasher();
        let mut buf = vec![0u8; READ_SIZE];
        loop {
            match file.read(&mut buf) {
                Ok(0) => return Ok(hasher.finish()),
                Ok(n) => hasher.update(buf.get(..n).unwrap_or_default()),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// An HMAC-SHA256 in progress.
pub struct KeyHasher {
    mac: Hmac<Sha256>,
}

impl KeyHasher {
    pub fn update(&mut self, bytes: &[u8]) {
        self.mac.update(bytes);
    }

    pub fn finish(self) -> BlobKey {
        BlobKey(self.mac.finalize().into_bytes().into())
    }
}

fn new_mac(secret: &[u8; SECRET_LEN]) -> Hmac<Sha256> {
    // HMAC pads a key shorter than the 64 byte block with zeros, so giving the padded block
    // directly is the same keyed hash and needs no fallible constructor.
    let mut block = [0u8; 64];
    block.iter_mut().zip(secret).for_each(|(b, s)| *b = *s);
    <Hmac<Sha256> as KeyInit>::new(&block.into())
}

/// Temporary files older than this are leftovers of a crashed creator; younger ones may belong to
/// a creator that is still running. The blob store's temporary links use the same bound.
pub(crate) const STALE_TEMPORARY_AFTER: std::time::Duration = std::time::Duration::from_secs(3600);

/// Removes `<name>.<16 hex digits>.tmp` files beside `path` that are older than `STALE_TEMPORARY_AFTER`. Failures
/// are ignored: a leftover is harmless, the next creation tries again.
fn remove_stale_temporaries(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{name}.");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !is_temporary_name(file_name, &prefix) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > STALE_TEMPORARY_AFTER);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The shape of the temporary file `load_or_create` makes: the prefix, 16 lower case hex digits
/// and `.tmp`. Any other file that merely resembles it is not ours to remove.
fn is_temporary_name(file_name: &str, prefix: &str) -> bool {
    file_name
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|digits| {
            digits.len() == 16
                && digits
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn read_secret(path: &Path) -> std::io::Result<[u8; SECRET_LEN]> {
    let mut file = std::fs::File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "the blob key secret can be read by group or others; set its mode to 0600",
            ));
        }
    }
    let mut bytes = Vec::with_capacity(SECRET_LEN + 1);
    Read::take(&mut file, SECRET_LEN as u64 + 1).read_to_end(&mut bytes)?;
    <[u8; SECRET_LEN]>::try_from(bytes).map_err(|_| {
        std::io::Error::new(
            ErrorKind::InvalidData,
            "the blob key secret is not 32 bytes",
        )
    })
}

fn write_new(path: &Path, secret: &[u8; SECRET_LEN]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(secret)?;
    file.sync_all()
}
