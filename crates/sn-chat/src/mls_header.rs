//! The framing of an MLS message (RFC 9420 section 6), read far enough to route it.
//!
//! The server never reads a message, but it must know the group a message is for, its epoch and
//! its content type: those decide the lock it takes, the epoch check and the size cap. They sit
//! in clear in a `PrivateMessage` (wire format 2, the only one the group configuration of
//! DESIGN 4.10.1 produces) and in a `PublicMessage` (wire format 1). This parser reads those
//! fields and nothing else. It does not depend on OpenMLS.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    Public = 1,
    Private = 2,
    Welcome = 3,
    GroupInfo = 4,
    KeyPackage = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    Application = 1,
    Proposal = 2,
    Commit = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MlsHeader {
    pub wire_format: WireFormat,
    pub group_id: Vec<u8>,
    pub epoch: u64,
    pub content_type: ContentType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderError {
    Truncated,
    BadVersion(u16),
    BadWireFormat(u16),
    BadContentType(u8),
    BadSender(u8),
    VarintTooLong,
    NotAGroupMessage,
    TooLarge,
}

/// The most bytes `parse` takes.
pub const MAX_INPUT: usize = 512 * 1024;

/// A cursor over the input. Every read is checked, so nothing here indexes or panics.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], HeaderError> {
        let (head, tail) = self
            .rest
            .split_at_checked(n)
            .ok_or(HeaderError::Truncated)?;
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, HeaderError> {
        self.take(1)?.first().copied().ok_or(HeaderError::Truncated)
    }

    fn u16(&mut self) -> Result<u16, HeaderError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes(
            b.try_into().map_err(|_| HeaderError::Truncated)?,
        ))
    }

    fn u64(&mut self) -> Result<u64, HeaderError> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes(
            b.try_into().map_err(|_| HeaderError::Truncated)?,
        ))
    }

    /// The variable length integer of RFC 9420 section 2.1.2: the top two bits of the first byte
    /// give the width (1, 2 or 4 bytes), the prefix `11` is not allowed, and so is a value that
    /// the next width down could have held.
    fn varint(&mut self) -> Result<usize, HeaderError> {
        let first = self.u8()?;
        let (width, mut value) = match first >> 6 {
            0 => (1usize, u64::from(first & 0x3F)),
            1 => (2, u64::from(first & 0x3F)),
            2 => (4, u64::from(first & 0x3F)),
            _ => return Err(HeaderError::VarintTooLong),
        };
        for byte in self.take(width - 1)? {
            value = (value << 8) | u64::from(*byte);
        }
        let minimal = match width {
            1 => true,
            2 => value >= 64,
            _ => value >= 16_384,
        };
        if !minimal {
            return Err(HeaderError::VarintTooLong);
        }
        usize::try_from(value).map_err(|_| HeaderError::VarintTooLong)
    }

    /// A `opaque x<V>`: the length, then that many bytes.
    fn vector(&mut self) -> Result<&'a [u8], HeaderError> {
        let n = self.varint()?;
        self.take(n)
    }
}

fn wire_format_of(code: u16) -> Result<WireFormat, HeaderError> {
    match code {
        1 => Ok(WireFormat::Public),
        2 => Ok(WireFormat::Private),
        3 => Ok(WireFormat::Welcome),
        4 => Ok(WireFormat::GroupInfo),
        5 => Ok(WireFormat::KeyPackage),
        other => Err(HeaderError::BadWireFormat(other)),
    }
}

fn content_type_of(code: u8) -> Result<ContentType, HeaderError> {
    match code {
        1 => Ok(ContentType::Application),
        2 => Ok(ContentType::Proposal),
        3 => Ok(ContentType::Commit),
        other => Err(HeaderError::BadContentType(other)),
    }
}

/// The protocol version (`mls10`, 1) and the wire format of an `MLSMessage`, and nothing more.
fn frame(r: &mut Reader<'_>) -> Result<WireFormat, HeaderError> {
    let version = r.u16()?;
    if version != 1 {
        return Err(HeaderError::BadVersion(version));
    }
    wire_format_of(r.u16()?)
}

/// The wire format of an `MLSMessage`: how a Welcome is told from a group message without
/// reading it.
pub fn wire_format(bytes: &[u8]) -> Result<WireFormat, HeaderError> {
    if bytes.len() > MAX_INPUT {
        return Err(HeaderError::TooLarge);
    }
    frame(&mut Reader { rest: bytes })
}

/// Reads only the RFC 9420 section 6 framing of a group message: version, wire format, group id,
/// epoch and content type. For a `PrivateMessage` these are the first fields; for a
/// `PublicMessage` they follow the sender, whose type is checked and whose body is skipped.
/// A Welcome, a GroupInfo and a KeyPackage are not group messages. The input may be a prefix of
/// the message as long as it holds these fields. At most 512 KiB.
pub fn parse(bytes: &[u8]) -> Result<MlsHeader, HeaderError> {
    if bytes.len() > MAX_INPUT {
        return Err(HeaderError::TooLarge);
    }
    let mut r = Reader { rest: bytes };
    let wire_format = frame(&mut r)?;
    match wire_format {
        WireFormat::Private => {
            let group_id = r.vector()?.to_vec();
            let epoch = r.u64()?;
            let content_type = content_type_of(r.u8()?)?;
            Ok(MlsHeader {
                wire_format,
                group_id,
                epoch,
                content_type,
            })
        }
        WireFormat::Public => {
            let group_id = r.vector()?.to_vec();
            let epoch = r.u64()?;
            match r.u8()? {
                1 | 2 => {
                    r.take(4)?; // leaf index or sender index
                }
                3 | 4 => {}
                other => return Err(HeaderError::BadSender(other)),
            }
            r.vector()?; // authenticated data
            let content_type = content_type_of(r.u8()?)?;
            Ok(MlsHeader {
                wire_format,
                group_id,
                epoch,
                content_type,
            })
        }
        WireFormat::Welcome | WireFormat::GroupInfo | WireFormat::KeyPackage => {
            Err(HeaderError::NotAGroupMessage)
        }
    }
}
