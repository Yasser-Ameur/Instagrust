#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

mod common;

use common::{TempDir, reference_hmac};
use sn_store::KeyDeriver;
use std::io::ErrorKind;

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn blob_key_is_keyed() {
    let data = bytes(1000);
    let a = KeyDeriver::new([1; 32]);
    let b = KeyDeriver::new([2; 32]);
    let key = |d: &KeyDeriver| {
        let mut h = d.hasher();
        h.update(&data);
        h.finish()
    };
    assert_ne!(key(&a), key(&b), "two secrets must give two keys");
    assert_eq!(key(&a), key(&a), "one secret gives one key");
    assert_eq!(key(&a).0, reference_hmac(&[1; 32], &data));
    assert_eq!(key(&b).0, reference_hmac(&[2; 32], &data));
    let plain: [u8; 32] = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&data).into()
    };
    assert_ne!(key(&a).0, plain, "the key is not the bare digest");
}

#[test]
fn hasher_is_incremental() {
    let data = bytes(10_000);
    let d = KeyDeriver::new([7; 32]);
    let mut whole = d.hasher();
    whole.update(&data);
    let mut pieces = d.hasher();
    for chunk in data.chunks(333) {
        pieces.update(chunk);
    }
    pieces.update(&[]);
    assert_eq!(whole.finish(), pieces.finish());
}

#[test]
fn key_of_file_matches_hasher_over_the_bytes() {
    let dir = TempDir::new();
    let d = KeyDeriver::new([9; 32]);
    // Empty, below, at, and above the 64 KiB read size, and an odd size across several reads.
    for len in [0usize, 1, 65_535, 65_536, 65_537, 200_001] {
        let data = bytes(len);
        let path = dir.path().join(format!("f{len}"));
        std::fs::write(&path, &data).unwrap();
        assert_eq!(
            d.key_of_file(&path).unwrap().0,
            reference_hmac(&[9; 32], &data),
            "{len}"
        );
    }
}

#[test]
fn key_of_file_missing_is_not_found() {
    let dir = TempDir::new();
    let d = KeyDeriver::new([9; 32]);
    let err = d.key_of_file(&dir.path().join("absent")).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[test]
fn load_or_create_keeps_one_secret() {
    let dir = TempDir::new();
    let path = dir.path().join("blob_key.secret");
    let first = KeyDeriver::load_or_create(&path).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 32);
    let second = KeyDeriver::load_or_create(&path).unwrap();
    let key = |d: &KeyDeriver| {
        let mut h = d.hasher();
        h.update(b"x");
        h.finish()
    };
    assert_eq!(key(&first), key(&second));
    let secret = std::fs::read(&path).unwrap();
    let mut array = [0u8; 32];
    array.copy_from_slice(&secret);
    assert_eq!(key(&first).0, reference_hmac(&array, b"x"));
    assert_ne!(array, [0u8; 32], "the secret is random");
}

#[test]
fn load_or_create_refuses_a_file_of_the_wrong_length() {
    let dir = TempDir::new();
    for len in [0usize, 31, 33, 64] {
        let path = dir.path().join(format!("s{len}"));
        std::fs::write(&path, bytes(len)).unwrap();
        // Owner only, so on unix the length check is what refuses it, not the mode check.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let err = KeyDeriver::load_or_create(&path).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{len}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes(len), "left untouched");
    }
}

#[test]
fn load_or_create_races_to_one_secret() {
    let dir = TempDir::new();
    let path = dir.path().join("blob_key.secret");
    let keys: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let d = KeyDeriver::load_or_create(&path).unwrap();
                    let mut h = d.hasher();
                    h.update(b"race");
                    h.finish()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(
        keys.windows(2).all(|w| w[0] == w[1]),
        "every caller sees one secret"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        leftovers.len(),
        1,
        "no temporary file remains: {leftovers:?}"
    );
}

#[cfg(unix)]
fn key_of(d: &KeyDeriver) -> sn_store::BlobKey {
    let mut h = d.hasher();
    h.update(b"x");
    h.finish()
}

#[test]
fn stale_temporary_files_are_removed_and_fresh_ones_kept() {
    let dir = TempDir::new();
    let path = dir.path().join("blob_key.secret");
    let stale = dir.path().join("blob_key.secret.0011223344556677.tmp");
    let fresh = dir.path().join("blob_key.secret.8899aabbccddeeff.tmp");
    let other = dir.path().join("other.0011223344556677.tmp");
    // Old files that are not in the shape of the temporary file this crate creates stay.
    let lookalikes = [
        "blob_key.secret.mybackup.tmp",
        "blob_key.secret.001122334455667.tmp",
        "blob_key.secret.00112233445566778.tmp",
        "blob_key.secret.0011223344556677AB.tmp",
        "blob_key.secret.001122334455667G.tmp",
        "blob_key.secret.0011223344556677",
        "blob_key.secret.0011223344556677.tmp.old",
        "blob_key.secret.0011223344556677.bak",
    ]
    .map(|n| dir.path().join(n));
    for file in [&stale, &fresh, &other]
        .into_iter()
        .chain(lookalikes.iter())
    {
        std::fs::write(file, b"left by a crash").unwrap();
    }
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    for file in [&stale, &other].into_iter().chain(lookalikes.iter()) {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(two_hours_ago)
            .unwrap();
    }
    KeyDeriver::load_or_create(&path).unwrap();
    assert!(
        !stale.exists(),
        "an old temporary file of this secret is removed"
    );
    assert!(
        fresh.exists(),
        "a recent one may belong to a racing creator"
    );
    assert!(other.exists(), "files of other names are never touched");
    for file in &lookalikes {
        assert!(
            file.exists(),
            "{file:?} is not a temporary file of this crate"
        );
    }
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 32);
}

#[cfg(unix)]
#[test]
fn secret_file_created_0600() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = TempDir::new();

    // The losing racers of a creation race read a file that is also 0600.
    let raced = dir.path().join("raced.secret");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| KeyDeriver::load_or_create(&raced).unwrap());
        }
    });
    assert_eq!(mode(&raced), 0o600);

    // An existing file at 0600 or 0400 is accepted and not changed.
    let first = KeyDeriver::load_or_create(&raced).unwrap();
    assert_eq!(mode(&raced), 0o600);
    std::fs::set_permissions(&raced, std::fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(
        key_of(&KeyDeriver::load_or_create(&raced).unwrap()),
        key_of(&first)
    );
    assert_eq!(mode(&raced), 0o400);

    // A file readable by group or others is refused with a clear error and left as it is.
    for wide in [0o640, 0o604, 0o644, 0o660, 0o666, 0o700 | 0o007] {
        let path = dir.path().join(format!("wide{wide:o}.secret"));
        std::fs::write(&path, [3u8; 32]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(wide)).unwrap();
        let err = KeyDeriver::load_or_create(&path).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{wide:o}");
        assert!(err.to_string().contains("0600"), "{err}");
        assert_eq!(mode(&path), wide, "left untouched");
    }
}
