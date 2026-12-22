//! The head of an uploaded key package (DESIGN 4.10.5): an MLSMessage of wire format
//! mls_key_package (RFC 9420 sections 6, 7.2 and 10) read up to the leaf node's lifetime, so the
//! server can check it belongs to the device that uploads it. Nothing past the lifetime is read,
//! and the package's signature is the adding client's to check (sn-mls `add_devices`).
//!
//! The reader never allocates more than the two fields it returns, which are slices of the
//! input, and it refuses every length that runs past the end of the input, so crafted bytes
//! cannot make it panic, loop or hold memory beyond the input's size (THREAT-MODEL T26).

/// What the server checks of a key package: its cipher suite, the leaf's signature key, the
/// basic credential's identity and the leaf's lifetime in seconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPackageHead {
    pub cipher_suite: u16,
    pub signature_key: Vec<u8>,
    pub identity: Vec<u8>,
    pub not_before: u64,
    pub not_after: u64,
}

/// The largest key package stored, as the `key_packages.key_package` check of migration 0011.
pub const MAX_KEY_PACKAGE_BYTES: usize = 4096;

const MLS10: u16 = 1;
const WIRE_FORMAT_KEY_PACKAGE: u16 = 5;
const CREDENTIAL_BASIC: u16 = 1;
const LEAF_SOURCE_KEY_PACKAGE: u8 = 1;
/// The fields of `Capabilities`: versions, cipher suites, extensions, proposals, credentials.
const CAPABILITY_LISTS: usize = 5;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| "the key package ends early".to_owned())?;
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(u8::from_be_bytes(fixed(self.take(1)?)?))
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(fixed(self.take(2)?)?))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_be_bytes(fixed(self.take(8)?)?))
    }

    /// An `opaque <V>` vector: the variable length of RFC 9420 section 2.1.2, at most 4 bytes
    /// and in its shortest form, then that many bytes.
    fn vector(&mut self) -> Result<&'a [u8], String> {
        let first = self.u8()?;
        let (len, size) = match first >> 6 {
            0 => (u32::from(first & 0x3f), 1),
            1 => (u32::from(first & 0x3f) << 8 | u32::from(self.u8()?), 2),
            2 => {
                let rest: [u8; 3] = fixed(self.take(3)?)?;
                let [a, b, c] = rest;
                (u32::from_be_bytes([first & 0x3f, a, b, c]), 4)
            }
            _ => return Err("a vector length uses the reserved prefix".to_owned()),
        };
        let shortest = match len {
            0..=63 => 1,
            64..=16_383 => 2,
            _ => 4,
        };
        if size != shortest {
            return Err("a vector length is not in its shortest form".to_owned());
        }
        self.take(usize::try_from(len).map_err(|_| "a vector is too long".to_owned())?)
    }
}

fn fixed<const N: usize>(bytes: &[u8]) -> Result<[u8; N], String> {
    <[u8; N]>::try_from(bytes).map_err(|_| "the key package ends early".to_owned())
}

/// Reads an MLSMessage of wire format mls_key_package up to the leaf node's lifetime. Refuses
/// input over [`MAX_KEY_PACKAGE_BYTES`], another protocol version or wire format, a credential
/// other than basic, and a leaf node whose source is not a key package.
pub fn parse_key_package_head(bytes: &[u8]) -> Result<KeyPackageHead, String> {
    if bytes.len() > MAX_KEY_PACKAGE_BYTES {
        return Err(format!(
            "a key package is at most {MAX_KEY_PACKAGE_BYTES} bytes"
        ));
    }
    let mut r = Reader(bytes);
    if r.u16()? != MLS10 {
        return Err("the message is not MLS 1.0".to_owned());
    }
    if r.u16()? != WIRE_FORMAT_KEY_PACKAGE {
        return Err("the message is not a key package".to_owned());
    }
    // KeyPackage: version, cipher_suite, init_key, then the leaf node.
    if r.u16()? != MLS10 {
        return Err("the key package is not MLS 1.0".to_owned());
    }
    let cipher_suite = r.u16()?;
    r.vector()?; // init_key
    // LeafNode: encryption_key, signature_key, credential, capabilities, leaf_node_source.
    r.vector()?;
    let signature_key = r.vector()?.to_vec();
    if r.u16()? != CREDENTIAL_BASIC {
        return Err("the credential is not basic".to_owned());
    }
    let identity = r.vector()?.to_vec();
    for _ in 0..CAPABILITY_LISTS {
        r.vector()?;
    }
    if r.u8()? != LEAF_SOURCE_KEY_PACKAGE {
        return Err("the leaf node does not come from a key package".to_owned());
    }
    let not_before = r.u64()?;
    let not_after = r.u64()?;
    Ok(KeyPackageHead {
        cipher_suite,
        signature_key,
        identity,
        not_before,
        not_after,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "unit tests fail loudly"
)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use proptest::prelude::*;

    /// Key packages made by the native sn-mls for device 77 of user 42: one-time ones, then the
    /// last-resort one, with the device's public signature key.
    fn packages() -> (Vec<Vec<u8>>, Vec<u8>) {
        let pair = sn_mls::generate_signature_keypair().unwrap();
        let public = sn_mls::signature_public_key(&pair).unwrap();
        let mut client = sn_mls::MlsClient::create(&pair, "42", "77").unwrap();
        let list: Vec<String> = serde_json::from_str(&client.new_key_packages(3).unwrap()).unwrap();
        let last: String =
            serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
        let mut all: Vec<Vec<u8>> = list.iter().map(|p| STANDARD.decode(p).unwrap()).collect();
        all.push(STANDARD.decode(last).unwrap());
        (all, public)
    }

    #[test]
    fn reads_what_sn_mls_makes() {
        let (all, public) = packages();
        let now = u64::try_from(crate::now_ms() / 1000).unwrap();
        for bytes in &all {
            let head = parse_key_package_head(bytes).unwrap();
            assert_eq!(head.cipher_suite, sn_mls::CIPHERSUITE);
            assert_eq!(head.signature_key, public);
            assert_eq!(head.identity, b"42:77");
            assert!(head.not_before <= now && now <= head.not_after, "{head:?}");
        }
    }

    /// Every prefix of a real package is refused, and so is a package over the cap.
    #[test]
    fn truncated_and_oversized_refused() {
        let (all, _) = packages();
        let bytes = &all[0];
        // The head ends at the lifetime: a prefix shorter than the head is refused, one that
        // holds it parses to the same head.
        let whole = parse_key_package_head(bytes).unwrap();
        for end in 0..bytes.len() {
            match parse_key_package_head(&bytes[..end]) {
                Ok(head) => assert_eq!(head, whole),
                Err(e) => assert_eq!(e, "the key package ends early"),
            }
        }
        assert!(parse_key_package_head(&[]).is_err());
        let mut big = bytes.clone();
        big.resize(MAX_KEY_PACKAGE_BYTES + 1, 0);
        assert!(parse_key_package_head(&big).is_err());
    }

    #[test]
    fn lengths_must_be_shortest_and_unreserved() {
        // Version, wire format, version, suite, then an init key of length 0 spelled in 2 bytes.
        let mut long = vec![0, 1, 0, 5, 0, 1, 0, 1, 0x40, 0x00];
        long.extend_from_slice(&[0u8; 64]);
        assert_eq!(
            parse_key_package_head(&long).unwrap_err(),
            "a vector length is not in its shortest form"
        );
        let reserved = [0, 1, 0, 5, 0, 1, 0, 1, 0xc0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            parse_key_package_head(&reserved).unwrap_err(),
            "a vector length uses the reserved prefix"
        );
        // A 4 byte length near 2^30 with nothing behind it ends early, allocating nothing.
        let huge = [0, 1, 0, 5, 0, 1, 0, 1, 0xbf, 0xff, 0xff, 0xff];
        assert_eq!(
            parse_key_package_head(&huge).unwrap_err(),
            "the key package ends early"
        );
    }

    #[test]
    fn other_messages_refused() {
        let (all, _) = packages();
        let mut wire = all[0].clone();
        wire[3] = 1; // a public message
        assert!(parse_key_package_head(&wire).is_err());
        let mut version = all[0].clone();
        version[1] = 2;
        assert!(parse_key_package_head(&version).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        /// Arbitrary bytes never panic.
        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..5000)) {
            let _ = parse_key_package_head(&bytes);
        }

        /// A real package with any byte changed and cut anywhere never panics.
        #[test]
        fn mutated_packages_never_panic(at in 0usize..4096, value in any::<u8>(), cut in 0usize..4096) {
            static REAL: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
            let mut bytes = REAL.get_or_init(|| packages().0.remove(0)).clone();
            let at = at % bytes.len();
            bytes[at] = value;
            bytes.truncate(cut.max(at + 1));
            let _ = parse_key_package_head(&bytes);
        }
    }
}
