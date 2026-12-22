//! A ustar writer for the export archive (DESIGN 4.2.16).
//!
//! Only what the export needs: regular files, a name of at most 100 bytes in the name field
//! (the prefix field stays empty), and a size of at most 8 GiB less one byte, which the 11 octal
//! digits of the size field hold. Every name is checked before a byte is written, so a name that
//! could leave the folder an archive is unpacked into never reaches the archive.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::Path;

const BLOCK: usize = 512;
const NAME_MAX: usize = 100;
/// The largest value the 11 octal digits of a size or time field hold.
const FIELD_MAX: u64 = 0o77_777_777_777;

pub struct TarWriter<W: Write> {
    inner: W,
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, message.to_owned())
}

/// A name an extractor can place under its destination folder and nowhere else: relative, made
/// of non empty components that are neither `.` nor `..`, with no backslash, no drive letter
/// colon and no control character (which also refuses NUL, newline and DEL).
pub(crate) fn check_name(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > NAME_MAX {
        return Err(invalid("a tar name is 1 to 100 bytes"));
    }
    if path
        .chars()
        .any(|c| c.is_control() || c == '\\' || c == ':')
    {
        return Err(invalid(
            "a tar name holds no control character, backslash or colon",
        ));
    }
    if path.starts_with('/') {
        return Err(invalid("a tar name is relative"));
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid("a tar name has no empty, . or .. component"));
    }
    Ok(())
}

/// `bytes` at offset `at` of the header.
fn set(h: &mut [u8; BLOCK], at: usize, bytes: &[u8]) {
    for (slot, byte) in h.iter_mut().skip(at).zip(bytes) {
        *slot = *byte;
    }
}

/// `value` as `len - 1` octal digits and a NUL, in the `len` bytes at `at`.
fn put_octal(h: &mut [u8; BLOCK], at: usize, len: usize, value: u64) {
    let digits = len - 1;
    let mut text = format!("{value:0digits$o}").into_bytes();
    text.push(0);
    set(h, at, &text);
}

fn header(path: &str, size: u64, mtime: u64) -> Result<[u8; BLOCK]> {
    check_name(path)?;
    if size > FIELD_MAX {
        return Err(invalid("a tar entry holds at most 8 GiB less one byte"));
    }
    if mtime > FIELD_MAX {
        return Err(invalid("a tar time is at most 11 octal digits"));
    }
    let mut h = [0u8; BLOCK];
    set(&mut h, 0, path.as_bytes());
    set(&mut h, 100, b"0000644\0");
    set(&mut h, 108, b"0000000\0");
    set(&mut h, 116, b"0000000\0");
    put_octal(&mut h, 124, 12, size);
    put_octal(&mut h, 136, 12, mtime);
    // The checksum is taken with its own field read as eight spaces.
    set(&mut h, 148, b"        ");
    set(&mut h, 156, b"0");
    set(&mut h, 257, b"ustar\0");
    set(&mut h, 263, b"00");
    let sum: u64 = h.iter().map(|b| u64::from(*b)).sum();
    put_octal(&mut h, 148, 7, sum);
    set(&mut h, 155, b" ");
    Ok(h)
}

/// The zero bytes that fill the last block of an entry of `size` bytes.
fn pad<W: Write>(w: &mut W, size: u64) -> Result<()> {
    let rest = usize::try_from(size % BLOCK as u64).unwrap_or(0);
    if rest == 0 {
        return Ok(());
    }
    w.write_all(&vec![0u8; BLOCK - rest])
}

impl<W: Write> TarWriter<W> {
    pub fn new(w: W) -> TarWriter<W> {
        TarWriter { inner: w }
    }

    /// One regular file of `data`, modified at `mtime` (seconds since the Unix epoch).
    pub fn append(&mut self, path: &str, data: &[u8], mtime: u64) -> Result<()> {
        let size = data.len() as u64;
        let h = header(path, size, mtime)?;
        self.inner.write_all(&h)?;
        self.inner.write_all(data)?;
        pad(&mut self.inner, size)
    }

    /// One regular file read from `file`, streamed in pieces of 64 KiB. The file is opened and
    /// measured before the header is written, so a file that is missing or not a regular file
    /// leaves the archive untouched; one that changes length while it is copied is an error and
    /// ends the archive's usefulness, so the caller drops the whole archive.
    pub fn append_file(&mut self, path: &str, file: &Path, mtime: u64) -> Result<()> {
        check_name(path)?;
        let mut f = std::fs::File::open(file)?;
        let meta = f.metadata()?;
        if !meta.is_file() {
            return Err(invalid("a tar entry is read from a regular file"));
        }
        let size = meta.len();
        let h = header(path, size, mtime)?;
        self.inner.write_all(&h)?;
        let mut left = size;
        let mut piece = vec![0u8; 64 * 1024];
        while left > 0 {
            let want = usize::try_from(left).map_or(piece.len(), |l| l.min(piece.len()));
            let Some(buf) = piece.get_mut(..want) else {
                return Err(invalid("a tar piece is out of range"));
            };
            let got = f.read(buf)?;
            if got == 0 {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "the file is shorter than it was when its header was written",
                ));
            }
            let Some(done) = buf.get(..got) else {
                return Err(invalid("a tar piece is out of range"));
            };
            self.inner.write_all(done)?;
            left -= got as u64;
        }
        pad(&mut self.inner, size)
    }

    /// The two zero blocks that end an archive; returns the writer.
    pub fn finish(mut self) -> Result<W> {
        self.inner.write_all(&[0u8; 2 * BLOCK])?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}
