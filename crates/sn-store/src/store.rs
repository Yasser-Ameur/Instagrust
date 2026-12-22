//! The blob store trait and its filesystem implementation (DESIGN 4.2.3, 4.6).
//!
//! Layout under the root: `blobs/ab/cd/<hex>.<ext>`, `staging/` and `work/<job id>/`. Blob files
//! are created only by `put_file`, which links a finished file into `blobs/`, so a partial file
//! never carries a blob name.
//!
//! The store never checks that a blob's bytes match its name. The caller derives the key with
//! `KeyDeriver::key_of_file` (or a `KeyHasher` over the stream) and passes that name.

use std::fs::Metadata;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::BlobName;

/// The longest range `read_range` returns, so one call never holds more than this in memory.
pub const MAX_READ_RANGE: u64 = 8 * 1024 * 1024;

const MAX_STAGING_NAME: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub enum PutOutcome {
    Stored,
    AlreadyPresent,
}

/// `NotFound` is a blob that is not in the store. Everything else is `Io`, including
/// `InvalidInput` for a refused source, prefix, range or planted link. The type implements
/// `Display`, `std::error::Error` and `From<std::io::Error>`.
#[derive(Debug)]
pub enum StoreError {
    NotFound,
    Io(std::io::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound => f.write_str("the blob is not in the store"),
            StoreError::Io(e) => write!(f, "blob store io error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::NotFound => None,
            StoreError::Io(e) => Some(e),
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> StoreError {
        StoreError::Io(e)
    }
}

pub trait BlobStore: Send + Sync + 'static {
    /// Moves a finished file into place under its name. Same name present: deletes src, AlreadyPresent.
    ///
    /// `src` must be a regular file under `staging/` or `work/`, never a symlink, junction or
    /// directory; anything else is `InvalidInput` and nothing is touched. The file is flushed,
    /// hard linked to a temporary name in `staging/` that is checked, that name is hard linked to
    /// the blob name (a link fails when the name exists, where a rename would replace the file),
    /// and the temporary name and `src` are unlinked. After a process crash a blob name never
    /// holds partial bytes. After a power loss on unix the shard directories are flushed too, so
    /// a name that `put_file` returned for survives. On Windows the bytes are flushed before the
    /// link but a directory entry cannot be flushed from std, so after a power loss a name may
    /// be missing (never partial). An interrupted put can leave a staging name that points at
    /// the blob's bytes, which the staging sweep removes (a retry with that name answers
    /// `AlreadyPresent` on unix). On unix a source with other hard links is refused, so a link to
    /// a file outside the store cannot become a blob; Windows cannot count links without unsafe
    /// code, so there a hard link planted in `staging/` or `work/` is not detected.
    ///
    /// The server must be able to open `src` for writing (the put sets its modification time and
    /// flushes it); a source it cannot write is `InvalidInput` with a message that says so, and
    /// is left alone. A source path belongs to one put at a time: of two concurrent puts of the
    /// same path the second may fail, and no wrong answer results.
    ///
    /// The checks look at paths, and the link follows by path: a caller that could swap a
    /// directory between the check and the link already has write access to the store root, which
    /// must be writable only by the server's own account.
    fn put_file<'a>(
        &'a self,
        name: BlobName,
        src: &'a Path,
    ) -> sn_core::BoxFut<'a, Result<PutOutcome, StoreError>>;
    /// The bytes of `range`, with the end clamped to the size of the blob. An empty, reversed or
    /// past-the-end range gives no bytes, a blob that is absent is `NotFound` whatever the
    /// range, and a clamped range longer than `MAX_READ_RANGE` is `InvalidInput`.
    fn read_range<'a>(
        &'a self,
        name: BlobName,
        range: Range<u64>,
    ) -> sn_core::BoxFut<'a, Result<Vec<u8>, StoreError>>;
    fn delete<'a>(&'a self, name: BlobName) -> sn_core::BoxFut<'a, Result<(), StoreError>>; // absent is Ok
    /// Names whose hex starts with `hex_prefix` (at most 64 lower case hex characters, else
    /// `InvalidInput`), ordered by key and then by the stored number of the extension.
    fn list_prefix<'a>(
        &'a self,
        hex_prefix: &'a str,
    ) -> sn_core::BoxFut<'a, Result<Vec<BlobName>, StoreError>>;
    /// `staging/<file_name>` for a name of 1 to 128 characters from `a-z0-9._-` that neither
    /// starts nor ends with a dot and is not a Windows device name (`{upload_id}.part` and
    /// `{random}.tmp` fit). Any other name is not rewritten into something that could collide
    /// with another: it maps to `%` and 32 hex digits of its SHA-256, which no accepted name can
    /// equal, so distinct names never share a path and none escapes `staging/`.
    fn staging_path(&self, file_name: &str) -> PathBuf;
    fn work_dir(&self, job_id: sn_core::Id) -> PathBuf;
    fn blobs_root(&self) -> PathBuf; // for the development media server and Caddy
}

#[derive(Clone)]
struct Dirs {
    root: PathBuf,
    blobs: PathBuf,
    staging: PathBuf,
    work: PathBuf,
}

pub struct FsStore {
    dirs: Dirs,
}

impl FsStore {
    /// Creates `blobs/`, `staging/` and `work/` under `root` when they are missing. Refuses
    /// (`InvalidInput`) a root whose first level shard directories include a symlink or a
    /// Windows reparse point such as a junction, since a planted link would lead blob reads and
    /// writes out of the store.
    pub fn open(root: &Path) -> std::io::Result<FsStore> {
        for dir in ["blobs", "staging", "work"] {
            let path = root.join(dir);
            std::fs::create_dir_all(&path)?;
            if is_link(&path) {
                return Err(planted_link(&path));
            }
        }
        // Only the first level is walked: the levels below are checked by every operation.
        remove_leftover_temporaries(&root.join("staging"));
        for entry in std::fs::read_dir(root.join("blobs"))? {
            let path = entry?.path();
            if is_link(&path) {
                return Err(planted_link(&path));
            }
        }
        Ok(FsStore {
            dirs: Dirs {
                root: root.to_path_buf(),
                blobs: root.join("blobs").canonicalize()?,
                staging: root.join("staging").canonicalize()?,
                work: root.join("work").canonicalize()?,
            },
        })
    }

    fn blob_path(&self, name: BlobName) -> PathBuf {
        self.dirs.root.join("blobs").join(name.rel_path())
    }
}

/// The URL of a blob on the media host: the prefix followed by the relative path.
pub fn media_url(public_media_prefix: &str, name: BlobName) -> String {
    format!("{public_media_prefix}{}", name.rel_path())
}

impl BlobStore for FsStore {
    fn put_file<'a>(
        &'a self,
        name: BlobName,
        src: &'a Path,
    ) -> sn_core::BoxFut<'a, Result<PutOutcome, StoreError>> {
        let dest = self.blob_path(name);
        let dirs = self.dirs.clone();
        let src = src.to_path_buf();
        Box::pin(blocking(move || put_blocking(&dirs, &src, &dest)))
    }

    fn read_range<'a>(
        &'a self,
        name: BlobName,
        range: Range<u64>,
    ) -> sn_core::BoxFut<'a, Result<Vec<u8>, StoreError>> {
        let path = self.blob_path(name);
        Box::pin(blocking(move || read_blocking(&path, range)))
    }

    fn delete<'a>(&'a self, name: BlobName) -> sn_core::BoxFut<'a, Result<(), StoreError>> {
        let path = self.blob_path(name);
        Box::pin(blocking(move || {
            if !shards_exist(&path)? {
                return Ok(());
            }
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        }))
    }

    fn list_prefix<'a>(
        &'a self,
        hex_prefix: &'a str,
    ) -> sn_core::BoxFut<'a, Result<Vec<BlobName>, StoreError>> {
        let valid = hex_prefix.len() <= 64 && hex_prefix.bytes().all(is_hex_digit);
        let blobs = self.dirs.root.join("blobs");
        let prefix = hex_prefix.to_string();
        Box::pin(async move {
            if !valid {
                return Err(StoreError::Io(std::io::Error::new(
                    ErrorKind::InvalidInput,
                    "a blob prefix is at most 64 lower case hex characters",
                )));
            }
            blocking(move || list_blocking(&blobs, &prefix)).await
        })
    }

    fn staging_path(&self, file_name: &str) -> PathBuf {
        let leaf = if is_plain_staging_name(file_name) {
            file_name.to_string()
        } else {
            let digest = Sha256::digest(file_name.as_bytes());
            format!(
                "%{}",
                crate::name::hex(digest.get(..16).unwrap_or_default())
            )
        };
        self.dirs.root.join("staging").join(leaf)
    }

    fn work_dir(&self, job_id: sn_core::Id) -> PathBuf {
        self.dirs.root.join("work").join(job_id.to_string())
    }

    fn blobs_root(&self) -> PathBuf {
        self.dirs.root.join("blobs")
    }
}

async fn blocking<T, F>(work: F) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, StoreError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(e) => Err(StoreError::Io(std::io::Error::other(e))),
    }
}

fn invalid(message: &'static str) -> StoreError {
    StoreError::Io(std::io::Error::new(ErrorKind::InvalidInput, message))
}

fn planted_link(path: &Path) -> std::io::Error {
    std::io::Error::new(
        ErrorKind::InvalidInput,
        format!("{} is a link inside the blob store", path.display()),
    )
}

/// A Windows reparse point (junction, symlink, mount point); never true elsewhere.
fn is_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_type().is_symlink() || is_reparse(&meta))
}

/// Whether the shard directory `dir` exists as a real directory. A link, a reparse point or a
/// file in its place is `InvalidInput`.
fn shard_dir_exists(dir: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !is_reparse(&meta) => {
            Ok(true)
        }
        Ok(_) => Err(planted_link(dir)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Checks `blobs/` and both shard directories of the blob at `path`. True when all exist.
fn shards_exist(path: &Path) -> std::io::Result<bool> {
    let Some(second) = path.parent() else {
        return Ok(false);
    };
    let Some(first) = second.parent() else {
        return Ok(false);
    };
    let Some(blobs) = first.parent() else {
        return Ok(false);
    };
    Ok(shard_dir_exists(blobs)? && shard_dir_exists(first)? && shard_dir_exists(second)?)
}

/// Creates `dir` if it is missing, checking before and after that it is a real directory.
/// True when this call created it.
fn ensure_shard_dir(dir: &Path) -> std::io::Result<bool> {
    if shard_dir_exists(dir)? {
        return Ok(false);
    }
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => shard_dir_exists(dir).map(|_| false),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// Where a put source lives, judged by the canonical path of its directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourcePlace {
    StagingOrWork,
    InsideBlobs,
    Elsewhere,
}

#[derive(PartialEq, Eq, Debug)]
enum SourceDecision {
    /// Flush the source and link it to the blob name, after removing the temporary names that
    /// were counted as other names of the source.
    Link,
    /// The source is another name of the blob itself, left by an interrupted put: remove the
    /// counted temporary names and the source and answer `AlreadyPresent`.
    AlreadyPresent,
    Refuse(&'static str),
}

/// The decision about a put source from four facts, so that every platform applies one rule.
/// `link_count` is the number of names of the source file (1 where the platform cannot say),
/// `same_file_as_blob` whether the source is the very file at the blob name, and
/// `leftover_temporaries` how many `.put-` names in `staging/` are the same file as the source.
/// A source anywhere but `staging/` and `work/` is refused first, so the shortcut for a leftover
/// name can never remove a blob or a hard link to a file outside the store. Under them a source
/// with other names is accepted only when every other name is known: the blob itself or a
/// temporary name of an interrupted put. The file then has no name outside the store, and a
/// planted `.put-` link to a foreign file leaves the foreign name uncounted, so it is refused.
fn decide_source(
    place: SourcePlace,
    link_count: u64,
    same_file_as_blob: bool,
    leftover_temporaries: u64,
) -> SourceDecision {
    match place {
        SourcePlace::InsideBlobs => {
            SourceDecision::Refuse("a blob source must not be inside blobs")
        }
        SourcePlace::Elsewhere => {
            SourceDecision::Refuse("a blob source must be under staging or work")
        }
        SourcePlace::StagingOrWork if link_count <= 1 => SourceDecision::Link,
        SourcePlace::StagingOrWork => {
            let known = leftover_temporaries.saturating_add(u64::from(same_file_as_blob));
            if link_count - 1 != known {
                SourceDecision::Refuse("a blob source must not have other hard links")
            } else if same_file_as_blob {
                SourceDecision::AlreadyPresent
            } else {
                SourceDecision::Link
            }
        }
    }
}

fn place_of(parent: &Path, dirs: &Dirs) -> SourcePlace {
    if parent.starts_with(&dirs.staging) || parent.starts_with(&dirs.work) {
        SourcePlace::StagingOrWork
    } else if parent.starts_with(&dirs.blobs) {
        SourcePlace::InsideBlobs
    } else {
        SourcePlace::Elsewhere
    }
}

/// The link count of the source and whether it is the file at `dest`. Windows is not covered:
/// std exposes the count there only through an unstable interface and the workspace forbids
/// unsafe code, so there a hard link planted in `staging/` or `work/` is not detected.
#[cfg(unix)]
fn link_facts(meta: &Metadata, dest: &Path) -> (u64, bool) {
    let same = std::fs::symlink_metadata(dest).is_ok_and(|blob| is_same_file(&blob, meta));
    (std::os::unix::fs::MetadataExt::nlink(meta), same)
}

#[cfg(not(unix))]
fn link_facts(_meta: &Metadata, _dest: &Path) -> (u64, bool) {
    (1, false)
}

#[cfg(unix)]
fn is_same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// The `.put-` names in `staging/` that are the same file as the source (other than the source
/// itself). Windows cannot read the link count or the identity, so it finds none.
#[cfg(unix)]
fn leftover_temporaries(dirs: &Dirs, src: &Path, meta: &Metadata) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dirs.root.join("staging")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(is_temporary_put_name)
        })
        .filter(|entry| Some(entry.file_name().as_os_str()) != src.file_name())
        .filter(|entry| {
            std::fs::symlink_metadata(entry.path())
                .is_ok_and(|m| m.is_file() && is_same_file(&m, meta))
        })
        .map(|entry| entry.path())
        .collect()
}

#[cfg(not(unix))]
fn leftover_temporaries(_dirs: &Dirs, _src: &Path, _meta: &Metadata) -> Vec<PathBuf> {
    Vec::new()
}

/// Whether the temporary name is a link to the file that was checked: the same file, with
/// exactly the source name and the temporary name. Where file identity and link counts are not
/// readable the answer is true, and the regular file check is all there is.
fn link_is_the_checked_file(placed: &Metadata, checked: &Metadata) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::nlink(placed) == 2 && is_same_file(placed, checked)
    }
    #[cfg(not(unix))]
    {
        let _ = (placed, checked);
        true
    }
}

/// A name in `staging/` for the intermediate link of one put. Blob parsing rejects it, and
/// `staging_path` never produces a name that starts with a dot.
fn temporary_name(dirs: &Dirs) -> std::io::Result<PathBuf> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(std::io::Error::other)?;
    Ok(dirs
        .root
        .join("staging")
        .join(format!("{TEMP_PREFIX}{}", crate::name::hex(&random))))
}

const TEMP_PREFIX: &str = ".put-";

fn is_temporary_put_name(file_name: &str) -> bool {
    file_name.strip_prefix(TEMP_PREFIX).is_some_and(|digits| {
        digits.len() == 16
            && digits
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Whether a modification time is more than `STALE_TEMPORARY_AFTER` away from now, in the past or,
/// after a clock was set back, in the future.
fn is_stale(modified: std::time::SystemTime) -> bool {
    let distance = match modified.elapsed() {
        Ok(age) => age,
        Err(ahead) => ahead.duration(),
    };
    distance > crate::keys::STALE_TEMPORARY_AFTER
}

/// Removes the intermediate links a crashed put left in `staging/`, when they are more than
/// `STALE_TEMPORARY_AFTER` old (or that far ahead of the clock) by modification time (a put sets the time of its source to now, so a
/// link of a put in flight is young). Only the temporary name goes; the blob and the source are
/// other names of the same file and stay. A younger leftover is recognised and removed by the
/// retry of its own put.
fn remove_leftover_temporaries(staging: &Path) {
    let Ok(entries) = std::fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_str()
            .is_some_and(is_temporary_put_name)
        {
            continue;
        }
        let stale = std::fs::symlink_metadata(entry.path())
            .and_then(|m| m.modified())
            .is_ok_and(is_stale);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Flushes `blobs/` and the shard directories of a blob, so an answer for a file that is already
/// there cannot be undone by a power loss that the first put did not survive.
#[cfg(unix)]
fn sync_shards(second: &Path, first: &Path) -> std::io::Result<()> {
    sync_dir(second)?;
    sync_dir(first)?;
    match first.parent() {
        Some(blobs) => sync_dir(blobs),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_shards(_second: &Path, _first: &Path) -> std::io::Result<()> {
    Ok(())
}

fn put_blocking(dirs: &Dirs, src: &Path, dest: &Path) -> Result<PutOutcome, StoreError> {
    put_checked(dirs, src, dest, &|| {})
}

/// `between` runs after the source was checked and before it is linked, which is where a test
/// swaps the source.
fn put_checked(
    dirs: &Dirs,
    src: &Path,
    dest: &Path,
    between: &dyn Fn(),
) -> Result<PutOutcome, StoreError> {
    let (Some(second), Some(first)) = (dest.parent(), dest.parent().and_then(Path::parent)) else {
        return Err(invalid("a blob name has two shard directories"));
    };
    let meta = std::fs::symlink_metadata(src)?;
    if !meta.is_file() || is_reparse(&meta) {
        return Err(invalid("a blob source must be a regular file"));
    }
    let parent = match src.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.canonicalize()?,
        _ => return Err(invalid("a blob source needs a directory")),
    };
    let (link_count, same_file) = link_facts(&meta, dest);
    let temporaries = if link_count > 1 {
        leftover_temporaries(dirs, src, &meta)
    } else {
        Vec::new()
    };
    let decision = decide_source(
        place_of(&parent, dirs),
        link_count,
        same_file,
        temporaries.len() as u64,
    );
    match decision {
        SourceDecision::Refuse(reason) => return Err(invalid(reason)),
        SourceDecision::AlreadyPresent => {
            sync_shards(second, first)?;
            for temporary in &temporaries {
                let _ = std::fs::remove_file(temporary);
            }
            let _ = std::fs::remove_file(src);
            return Ok(PutOutcome::AlreadyPresent);
        }
        SourceDecision::Link => {
            for temporary in &temporaries {
                let _ = std::fs::remove_file(temporary);
            }
        }
    }
    // The bytes reach the disk before the name exists, so a power loss cannot leave a name with
    // missing contents.
    // The modification time is set to now first, so that the temporary name made below, which is
    // a link to this file, is young and `open` of another handle leaves it alone.
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(src) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return Err(invalid(
                "a blob source must be writable by the server: the put sets its modification time and flushes it",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    file.set_modified(std::time::SystemTime::now())?;
    file.sync_all()?;
    drop(file);

    if let Some(blobs) = first.parent() {
        ensure_shard_dir(blobs)?;
    }
    let created_first = ensure_shard_dir(first)?;
    let created_second = ensure_shard_dir(second)?;
    between();
    // Two steps, so that nothing but the verified file is ever linked under a blob name: the
    // source is linked to a temporary name, which is checked, and only that name is linked to
    // the blob name. A foreign file swapped in for the source is refused at the temporary name,
    // and nothing is ever unlinked from a blob name.
    let temporary = temporary_name(dirs)?;
    std::fs::hard_link(src, &temporary)?;
    let outcome = link_verified(&temporary, dest, &meta);
    let _ = std::fs::remove_file(&temporary);
    let outcome = outcome?;
    #[cfg(unix)]
    if outcome == PutOutcome::Stored {
        sync_dir(second)?;
        if created_second {
            sync_dir(first)?;
        }
        if let (true, Some(blobs)) = (created_first, first.parent()) {
            sync_dir(blobs)?;
        }
    } else {
        sync_shards(second, first)?;
    }
    let _ = (created_first, created_second);
    // The blob is in place either way. A source that cannot be removed now is only a leftover in
    // staging, which the sweep removes.
    let _ = std::fs::remove_file(src);
    Ok(outcome)
}

/// Checks the temporary link and links it to the blob name. A link fails when the name exists.
fn link_verified(
    temporary: &Path,
    dest: &Path,
    checked: &Metadata,
) -> Result<PutOutcome, StoreError> {
    let placed = std::fs::symlink_metadata(temporary)?;
    if !placed.is_file() || is_reparse(&placed) || !link_is_the_checked_file(&placed, checked) {
        return Err(invalid("a blob source changed while it was put"));
    }
    match std::fs::hard_link(temporary, dest) {
        Ok(()) => Ok(PutOutcome::Stored),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(PutOutcome::AlreadyPresent),
        Err(e) => Err(e.into()),
    }
}

fn read_blocking(path: &Path, range: Range<u64>) -> Result<Vec<u8>, StoreError> {
    if !shards_exist(path)? {
        return Err(StoreError::NotFound);
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !is_reparse(&meta) => {}
        Ok(_) => return Err(invalid("a blob file is not a regular file")),
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(StoreError::NotFound),
        Err(e) => return Err(e.into()),
    }
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(StoreError::NotFound),
        Err(e) => return Err(e.into()),
    };
    let end = range.end.min(file.metadata()?.len());
    if range.start >= end {
        return Ok(Vec::new());
    }
    let length = end - range.start;
    if length > MAX_READ_RANGE {
        return Err(invalid("a read range is at most 8 MiB"));
    }
    file.seek(SeekFrom::Start(range.start))?;
    let mut out = Vec::new();
    file.take(length).read_to_end(&mut out)?;
    Ok(out)
}

fn is_hex_digit(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn list_blocking(blobs: &Path, prefix: &str) -> Result<Vec<BlobName>, StoreError> {
    if !shard_dir_exists(blobs)? {
        return Ok(Vec::new());
    }
    let first = prefix.get(..prefix.len().min(2)).unwrap_or_default();
    let second = prefix.get(2..prefix.len().min(4)).unwrap_or_default();
    let mut found = Vec::new();
    for (shard, dir) in shard_dirs(blobs, first)? {
        for (shard2, dir2) in shard_dirs(&dir, second)? {
            for entry in std::fs::read_dir(&dir2)? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().and_then(BlobName::parse) else {
                    continue;
                };
                let hex = name.key.to_hex();
                let placed =
                    hex.get(..2) == Some(shard.as_str()) && hex.get(2..4) == Some(shard2.as_str());
                if placed && hex.starts_with(prefix) {
                    found.push(name);
                }
            }
        }
    }
    found.sort_by_key(|name| (name.key.0, name.ext.as_i16()));
    Ok(found)
}

/// The real two character hex subdirectories of `dir` whose names are compatible with the part
/// of the prefix that falls on this level: a one character part must be the first digit, a two
/// character part the whole name, and an empty part matches every directory. Links are skipped.
fn shard_dirs(dir: &Path, part: &str) -> Result<Vec<(String, PathBuf)>, StoreError> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.len() == 2
            && name.bytes().all(is_hex_digit)
            && name.starts_with(part)
            && shard_dir_exists(&entry.path()).unwrap_or(false)
        {
            dirs.push((name, entry.path()));
        }
    }
    Ok(dirs)
}

fn is_plain_staging_name(file_name: &str) -> bool {
    !file_name.is_empty()
        && file_name.len() <= MAX_STAGING_NAME
        && file_name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && !file_name.starts_with('.')
        && !file_name.ends_with('.')
        && !is_device_name(file_name)
}

/// Windows refuses these as file names whatever the extension: CON, PRN, AUX, NUL, COM and LPT
/// followed by a digit.
fn is_device_name(file_name: &str) -> bool {
    let stem = file_name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_decisions_by_place_link_count_and_identity() {
        use SourceDecision::{AlreadyPresent, Link};
        use SourcePlace::{Elsewhere, InsideBlobs, StagingOrWork};
        let refuse = |d: SourceDecision| matches!(d, SourceDecision::Refuse(_));
        // (link count, same file as the blob, leftover temporary names) and the decision.
        let table = [
            (1, false, 0, Link),
            (0, false, 0, Link),
            (1, true, 0, Link),
            // The blob and the source: a put that crashed after the final link.
            (2, true, 0, AlreadyPresent),
            // The source and one temporary name: a crash after the first link.
            (2, false, 1, Link),
            // The source, the blob and a temporary name: a crash after the final link.
            (3, true, 1, AlreadyPresent),
            (3, false, 2, Link),
            (4, true, 2, AlreadyPresent),
        ];
        for (links, same, temporaries, want) in table {
            let got = decide_source(StagingOrWork, links, same, temporaries);
            assert_eq!(got, want, "{links} {same} {temporaries}");
        }
        // A name that is neither the blob nor a leftover temporary name is foreign.
        let foreign = [
            (2, false, 0),
            (3, true, 0),
            (3, false, 0),
            (3, false, 1),
            (4, true, 1),
            (2, true, 1),
            (3, true, 2),
            (9, false, 2),
            (u64::MAX, false, 0),
            (u64::MAX, true, u64::MAX),
        ];
        for (links, same, temporaries) in foreign {
            let got = decide_source(StagingOrWork, links, same, temporaries);
            assert!(refuse(got), "{links} {same} {temporaries}");
        }
        // Outside staging and work nothing is accepted, whatever the other facts say: the
        // blob's own path with a leftover name beside it, or a link to a blob from outside.
        for place in [InsideBlobs, Elsewhere] {
            for links in [0, 1, 2, 3, u64::MAX] {
                for same in [false, true] {
                    for temporaries in [0, 1, 2] {
                        let got = decide_source(place, links, same, temporaries);
                        assert!(refuse(got), "{place:?} {links} {same} {temporaries}");
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    struct Scratch(PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new() -> Scratch {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let dir =
                std::env::temp_dir().join(format!("sn-store-unit-{}", crate::name::hex(&random)));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // A source replaced between the check and the link is refused and its link removed, whether
    // it became another regular file or a symlink.
    #[cfg(unix)]
    fn refuses_a_swapped_source(swap: impl Fn(&Path, &Path)) {
        use crate::{BlobKey, Ext};
        let scratch = Scratch::new();
        let store = FsStore::open(&scratch.0.join("root")).unwrap();
        let name = BlobName {
            key: BlobKey([1; 32]),
            ext: Ext::Bin,
        };
        let dest = store.blob_path(name);
        let src = store.staging_path("a.tmp");
        let other = store.staging_path("b.tmp");
        std::fs::write(&src, b"checked").unwrap();
        std::fs::write(&other, b"swapped in").unwrap();
        let err = put_checked(&store.dirs, &src, &dest, &|| swap(&src, &other)).unwrap_err();
        assert!(matches!(&err, StoreError::Io(e) if e.kind() == ErrorKind::InvalidInput));
        assert!(
            !dest.exists(),
            "the swapped file never appeared under the blob name"
        );
        let staging = store.blobs_root().parent().unwrap().join("staging");
        let left = std::fs::read_dir(staging).unwrap().flatten();
        let left = left.filter(|e| e.file_name().to_string_lossy().starts_with(".put-"));
        assert_eq!(left.count(), 0, "no temporary name is left");
    }

    #[cfg(unix)]
    #[test]
    fn a_source_replaced_by_another_file_before_the_link_is_refused() {
        refuses_a_swapped_source(|src, other| std::fs::rename(other, src).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_source_replaced_by_a_symlink_before_the_link_is_refused() {
        refuses_a_swapped_source(|src, other| {
            std::fs::remove_file(src).unwrap();
            std::os::unix::fs::symlink(other, src).unwrap();
        });
    }

    // A source that vanishes before the link fails the put and leaves nothing behind, on every
    // platform.
    #[test]
    fn a_source_removed_before_the_link_leaves_nothing() {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("sn-store-unit-{}", crate::name::hex(&random)));
        let store = FsStore::open(&dir.join("root")).unwrap();
        let name = BlobName {
            key: crate::BlobKey([2; 32]),
            ext: crate::Ext::Bin,
        };
        let src = store.staging_path("a.tmp");
        std::fs::write(&src, b"data").unwrap();
        let dest = store.blob_path(name);
        let err = put_checked(&store.dirs, &src, &dest, &|| {
            std::fs::remove_file(&src).unwrap();
        })
        .unwrap_err();
        assert!(matches!(err, StoreError::Io(_)));
        assert!(!dest.exists());
        assert_eq!(
            std::fs::read_dir(dir.join("root").join("staging"))
                .unwrap()
                .count(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
