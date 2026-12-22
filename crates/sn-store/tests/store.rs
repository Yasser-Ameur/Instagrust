#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

mod common;

use std::io::ErrorKind;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use common::{TempDir, link_dir};
use sn_core::Id;
use sn_store::{
    BlobKey, BlobName, BlobStore, Ext, FsStore, KeyDeriver, MAX_READ_RANGE, PutOutcome, StoreError,
    media_url,
};

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 % 253) as u8).collect()
}

struct Fixture {
    _dir: TempDir,
    store: FsStore,
    keys: KeyDeriver,
}

fn fixture() -> Fixture {
    let dir = TempDir::new();
    let store = FsStore::open(&dir.path().join("root")).unwrap();
    Fixture {
        _dir: dir,
        store,
        keys: KeyDeriver::new([5; 32]),
    }
}

impl Fixture {
    /// Writes `data` into staging and returns its path and the name it belongs under.
    fn staged(&self, file: &str, data: &[u8], ext: Ext) -> (PathBuf, BlobName) {
        let path = self.store.staging_path(file);
        std::fs::write(&path, data).unwrap();
        let key = self.keys.key_of_file(&path).unwrap();
        (path, BlobName { key, ext })
    }

    fn files_under(&self, root: &std::path::Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push(path);
                }
            }
        }
        found
    }
}

fn name_with_prefix(prefix: &str, fill: u8, ext: Ext) -> BlobName {
    let mut hex = prefix.to_string();
    while hex.len() < 64 {
        hex.push(char::from(b"0123456789abcdef"[usize::from(fill) % 16]));
    }
    BlobName {
        key: BlobKey::from_hex(&hex).unwrap(),
        ext,
    }
}

fn io_kind(err: StoreError) -> ErrorKind {
    match err {
        StoreError::Io(e) => e.kind(),
        StoreError::NotFound => panic!("expected an io error, got NotFound"),
    }
}

#[test]
fn open_creates_the_layout() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    assert!(root.join("blobs").is_dir());
    assert!(root.join("staging").is_dir());
    assert!(root.join("work").is_dir());
    assert_eq!(f.store.blobs_root(), root.join("blobs"));
    assert_eq!(
        f.store.work_dir(Id::from_i64(42)),
        root.join("work").join("42")
    );
    // Opening an existing store again is fine and keeps its blobs.
    let again = FsStore::open(&root).unwrap();
    assert_eq!(again.blobs_root(), f.store.blobs_root());
}

#[tokio::test]
async fn put_file_atomic_rename() {
    let f = fixture();
    let data = bytes(5000);
    let (src, name) = f.staged("up1.tmp", &data, Ext::Jpg);
    // A handle opened on the source before the put keeps pointing at the same file.
    let mut held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&src)
        .unwrap();
    assert_eq!(
        f.store.put_file(name, &src).await.unwrap(),
        PutOutcome::Stored
    );

    assert!(!src.exists(), "the source is moved, not copied");
    let placed = f.store.blobs_root().join(name.rel_path());
    assert_eq!(std::fs::read(&placed).unwrap(), data);
    // A write through the old handle shows in the blob: one file with two names, then one.
    std::io::Write::write_all(&mut held, b"!").unwrap();
    held.sync_all().unwrap();
    let mut expected = data.clone();
    expected[0] = b'!';
    assert_eq!(
        std::fs::read(&placed).unwrap(),
        expected,
        "same file, not a copy"
    );
    std::fs::write(&placed, &data).unwrap();
    let in_blobs = f.files_under(&f.store.blobs_root());
    assert_eq!(
        in_blobs,
        vec![placed],
        "one file, under its shard directories"
    );
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    assert!(
        f.files_under(&staging).is_empty(),
        "nothing left in staging"
    );
    assert_eq!(f.store.read_range(name, 0..5000).await.unwrap(), data);
}

#[tokio::test]
async fn put_file_creates_a_missing_shard_for_every_ext() {
    let f = fixture();
    for (i, ext) in [Ext::Jpg, Ext::M3u8, Ext::M4s, Ext::Mp4, Ext::Bin, Ext::Tar]
        .into_iter()
        .enumerate()
    {
        let (src, name) = f.staged(&format!("e{i}.tmp"), &bytes(10 + i), ext);
        assert_eq!(
            f.store.put_file(name, &src).await.unwrap(),
            PutOutcome::Stored
        );
        assert!(f.store.blobs_root().join(name.rel_path()).is_file());
    }
}

#[tokio::test]
async fn put_twice_already_present() {
    let f = fixture();
    let data = bytes(300);
    let (first, name) = f.staged("a.tmp", &data, Ext::Bin);
    assert_eq!(
        f.store.put_file(name, &first).await.unwrap(),
        PutOutcome::Stored
    );
    let (second, same) = f.staged("b.tmp", &data, Ext::Bin);
    assert_eq!(same, name);
    assert_eq!(
        f.store.put_file(name, &second).await.unwrap(),
        PutOutcome::AlreadyPresent
    );
    assert!(!second.exists(), "the duplicate source is deleted");
    assert_eq!(f.files_under(&f.store.blobs_root()).len(), 1);
    assert_eq!(f.store.read_range(name, 0..300).await.unwrap(), data);
}

#[tokio::test]
async fn put_does_not_replace_a_present_blob() {
    // A name is a promise about content; the store never swaps the bytes under it.
    let f = fixture();
    let (first, name) = f.staged("a.tmp", b"original", Ext::Bin);
    f.store.put_file(name, &first).await.unwrap();
    let other = f.store.staging_path("b.tmp");
    std::fs::write(&other, b"different").unwrap();
    let outcome = f.store.put_file(name, &other).await.unwrap();
    assert_eq!(outcome, PutOutcome::AlreadyPresent);
    assert_eq!(f.store.read_range(name, 0..100).await.unwrap(), b"original");
}

#[tokio::test]
async fn concurrent_puts_of_one_blob_leave_one_file() {
    let f = fixture();
    let data = bytes(70_000);
    let staged: Vec<_> = (0..6)
        .map(|i| f.staged(&format!("c{i}.tmp"), &data, Ext::Mp4))
        .collect();
    let name = staged[0].1;
    let store = &f.store;
    let results = tokio::join!(
        store.put_file(name, &staged[0].0),
        store.put_file(name, &staged[1].0),
        store.put_file(name, &staged[2].0),
        store.put_file(name, &staged[3].0),
        store.put_file(name, &staged[4].0),
        store.put_file(name, &staged[5].0),
    );
    let outcomes = [
        results.0, results.1, results.2, results.3, results.4, results.5,
    ]
    .map(|r| r.expect("every concurrent put succeeds"));
    let stored = outcomes
        .iter()
        .filter(|o| **o == PutOutcome::Stored)
        .count();
    assert_eq!(stored, 1, "exactly one put wins: {outcomes:?}");
    assert_eq!(f.files_under(&f.store.blobs_root()).len(), 1);
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    assert!(f.files_under(&staging).is_empty());
    assert_eq!(f.store.read_range(name, 0..70_000).await.unwrap(), data);
}

#[tokio::test]
async fn put_with_a_missing_source_is_an_io_error_and_stores_nothing() {
    let f = fixture();
    let (src, name) = f.staged("gone.tmp", b"data", Ext::Jpg);
    std::fs::remove_file(&src).unwrap();
    let err = f.store.put_file(name, &src).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::NotFound);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(matches!(
        f.store.read_range(name, 0..4).await,
        Err(StoreError::NotFound)
    ));
}

// A source that resolves inside blobs/ is refused, in whatever spelling, and the blob survives.
#[tokio::test]
async fn put_with_the_blob_path_as_source_keeps_the_blob() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"keep me", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let blobs = f.store.blobs_root();
    let placed = blobs.join(name.rel_path());
    let hex = name.key.to_hex();
    let mut spellings = vec![
        placed.clone(),
        blobs
            .join(&hex[..2])
            .join("..")
            .join(&hex[..2])
            .join(&hex[2..4])
            .join(format!("{hex}.bin")),
        blobs.join("..").join("blobs").join(name.rel_path()),
        blobs.join(".").join(name.rel_path()),
    ];
    if cfg!(windows) {
        let upper = placed.to_str().unwrap().to_uppercase();
        spellings.push(PathBuf::from(upper));
    }
    for alias in spellings {
        let err = f.store.put_file(name, &alias).await.unwrap_err();
        assert_eq!(io_kind(err), ErrorKind::InvalidInput, "{alias:?}");
        assert_eq!(std::fs::read(&placed).unwrap(), b"keep me", "{alias:?}");
    }
}

// A crash between writing the staging file and renaming it leaves only the staging file. No
// partial file carries a blob name, and `list_prefix` ignores stray files in the shards.
#[tokio::test]
async fn crash_before_rename_leaves_nothing_under_the_final_name() {
    let f = fixture();
    let (_partial, name) = f.staged("half.tmp", &bytes(1000), Ext::Jpg);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(matches!(
        f.store.read_range(name, 0..10).await,
        Err(StoreError::NotFound)
    ));
    assert!(f.store.list_prefix("").await.unwrap().is_empty());

    // A temporary file left inside a shard by an interrupted run does not break the listing.
    let (src, stored) = f.staged("ok.tmp", &bytes(10), Ext::Jpg);
    f.store.put_file(stored, &src).await.unwrap();
    let shard = f.store.blobs_root().join(stored.rel_path());
    let shard = shard.parent().unwrap();
    std::fs::write(shard.join("abcdef.tmp"), b"junk").unwrap();
    std::fs::write(shard.join(format!("{}.part", stored.key.to_hex())), b"junk").unwrap();
    std::fs::create_dir(shard.join("not-a-blob")).unwrap();
    std::fs::write(f.store.blobs_root().join("stray.tmp"), b"junk").unwrap();
    std::fs::create_dir(f.store.blobs_root().join("zz")).unwrap();
    assert_eq!(f.store.list_prefix("").await.unwrap(), vec![stored]);
}

#[tokio::test]
async fn read_range_bounds() {
    let f = fixture();
    let data = bytes(100);
    let (src, name) = f.staged("r.tmp", &data, Ext::Mp4);
    f.store.put_file(name, &src).await.unwrap();
    let read = |range: Range<u64>| f.store.read_range(name, range);

    assert_eq!(read(0..100).await.unwrap(), data);
    assert_eq!(read(0..10).await.unwrap(), data[..10]);
    assert_eq!(read(10..20).await.unwrap(), data[10..20]);
    assert_eq!(read(99..100).await.unwrap(), data[99..]);
    // The end is clamped to the size of the blob, never an error.
    assert_eq!(read(95..200).await.unwrap(), data[95..]);
    assert_eq!(read(0..u64::MAX).await.unwrap(), data);
    // Empty ranges, a start at or past the end, and a reversed range give no bytes.
    assert!(read(0..0).await.unwrap().is_empty());
    assert!(read(5..5).await.unwrap().is_empty());
    assert!(read(100..200).await.unwrap().is_empty());
    assert!(read(200..300).await.unwrap().is_empty());
    assert!(read(Range { start: 10, end: 5 }).await.unwrap().is_empty());
    assert!(
        read(Range {
            start: u64::MAX,
            end: 0
        })
        .await
        .unwrap()
        .is_empty()
    );
    // Bounds at the top of u64 cannot overflow.
    assert!(read(u64::MAX..u64::MAX).await.unwrap().is_empty());
    assert!(read((u64::MAX - 1)..u64::MAX).await.unwrap().is_empty());
    assert!(read((i64::MAX as u64)..u64::MAX).await.unwrap().is_empty());
}

#[tokio::test]
async fn read_range_of_an_empty_and_an_absent_blob() {
    let f = fixture();
    let (src, empty) = f.staged("e.tmp", b"", Ext::Bin);
    f.store.put_file(empty, &src).await.unwrap();
    assert!(f.store.read_range(empty, 0..10).await.unwrap().is_empty());
    assert!(f.store.read_range(empty, 0..0).await.unwrap().is_empty());

    let absent = name_with_prefix("abcd", 1, Ext::Jpg);
    // Even an empty range answers NotFound for a blob that is not there.
    for range in [0..10u64, 0..0, 5..5] {
        assert!(matches!(
            f.store.read_range(absent, range).await,
            Err(StoreError::NotFound)
        ));
    }
}

#[tokio::test]
async fn delete_removes_and_absent_is_ok() {
    let f = fixture();
    let (src, name) = f.staged("d.tmp", b"bye", Ext::Tar);
    f.store.delete(name).await.unwrap();
    f.store.put_file(name, &src).await.unwrap();
    f.store.delete(name).await.unwrap();
    assert!(matches!(
        f.store.read_range(name, 0..3).await,
        Err(StoreError::NotFound)
    ));
    f.store.delete(name).await.unwrap();
    // The same bytes can be stored again after a delete.
    let (again, same) = f.staged("d2.tmp", b"bye", Ext::Tar);
    assert_eq!(same, name);
    assert_eq!(
        f.store.put_file(name, &again).await.unwrap(),
        PutOutcome::Stored
    );
}

#[tokio::test]
async fn list_prefix() {
    let f = fixture();
    let names = [
        name_with_prefix("abcd1234", 1, Ext::Jpg),
        name_with_prefix("abcd1234", 2, Ext::Mp4),
        name_with_prefix("abcd5678", 3, Ext::Jpg),
        name_with_prefix("ab99", 4, Ext::Bin),
        name_with_prefix("a000", 5, Ext::Tar),
        name_with_prefix("ffff", 6, Ext::M4s),
    ];
    // One key under two more extensions: the order is by key, then by the stored number of the
    // extension (jpg 1, mp4 4, bin 5), which differs from the order of the extension texts.
    let extras = [
        BlobName {
            key: names[0].key,
            ext: Ext::Bin,
        },
        BlobName {
            key: names[0].key,
            ext: Ext::Mp4,
        },
    ];
    for (i, name) in names.iter().chain(extras.iter()).enumerate() {
        let src = f.store.staging_path(&format!("l{i}.tmp"));
        std::fs::write(&src, bytes(i + 1)).unwrap();
        assert_eq!(
            f.store.put_file(*name, &src).await.unwrap(),
            PutOutcome::Stored
        );
    }
    let list = |prefix: &'static str| {
        let store = &f.store;
        async move {
            let mut found = store.list_prefix(prefix).await.unwrap();
            found.sort_by_key(|n| n.to_api());
            found
        }
    };
    let expect = |want: &[BlobName]| {
        let mut want = want.to_vec();
        want.sort_by_key(|n| n.to_api());
        want
    };

    let with_extras = |part: &[BlobName]| [part, &extras[..]].concat();
    assert_eq!(list("").await, expect(&with_extras(&names)));
    assert_eq!(list("a").await, expect(&with_extras(&names[..5])));
    assert_eq!(list("ab").await, expect(&with_extras(&names[..4])));
    assert_eq!(list("abc").await, expect(&with_extras(&names[..3])));
    assert_eq!(list("abcd").await, expect(&with_extras(&names[..3])));
    assert_eq!(list("abcd1").await, expect(&with_extras(&names[..2])));
    assert_eq!(list("abcd5").await, expect(&names[2..3]));
    assert_eq!(list("ab9").await, expect(&names[3..4]));
    assert_eq!(list("f").await, expect(&names[5..]));
    assert!(list("b").await.is_empty());
    assert!(list("abce").await.is_empty());
    assert!(list("ffffe").await.is_empty());
    let full = names[1].key.to_hex();
    let found = f.store.list_prefix(&full).await.unwrap();
    assert_eq!(found, vec![names[1]]);
    // The result is ordered, so a sweep can compare it with a sorted table.
    let all = f.store.list_prefix("").await.unwrap();
    let mut sorted = all.clone();
    sorted.sort_by_key(|n| (n.key.0, n.ext.as_i16()));
    assert_eq!(all, sorted);
    let same_key: Vec<Ext> = all
        .iter()
        .filter(|n| n.key == names[0].key)
        .map(|n| n.ext)
        .collect();
    assert_eq!(same_key, [Ext::Jpg, Ext::Mp4, Ext::Bin]);
}

#[tokio::test]
async fn hostile_prefixes_are_refused_before_touching_the_disk() {
    let f = fixture();
    // Outside the blobs directory there is a file that a traversal would reach.
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    std::fs::write(root.join("blob_key.secret"), [1u8; 32]).unwrap();
    let before: Vec<PathBuf> = f.files_under(&root);
    let long = "a".repeat(65);
    let hostile = [
        "..",
        "../",
        "../staging",
        "a/../..",
        "ab/cd",
        "/",
        "/etc",
        "\\",
        "..\\",
        "C:",
        "C:\\",
        "ab\\cd",
        "a\0",
        "\0",
        "AB",
        "aB",
        "g",
        "0x",
        " a",
        "a ",
        "a.",
        "ab.jpg",
        "\u{e9}",
        &long,
    ];
    for prefix in hostile {
        let err = f.store.list_prefix(prefix).await.unwrap_err();
        assert_eq!(io_kind(err), ErrorKind::InvalidInput, "{prefix:?}");
    }
    assert_eq!(f.files_under(&root), before);
    // A prefix as long as a key is accepted.
    assert!(
        f.store
            .list_prefix(&"a".repeat(64))
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn staging_paths_stay_inside_staging() {
    let f = fixture();
    let staging = f
        .store
        .staging_path("up_123.part")
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(staging.ends_with("staging"));
    assert_eq!(
        f.store.staging_path("up_123.part"),
        staging.join("up_123.part")
    );
    assert_eq!(
        f.store.staging_path("9f3a-77.tmp"),
        staging.join("9f3a-77.tmp")
    );

    let long = "x".repeat(10_000);
    let long_a = format!("{}a", "x".repeat(200));
    let long_b = format!("{}b", "x".repeat(200));
    let hostile = [
        "",
        ".",
        "..",
        "../x",
        "..\\x",
        "a/b",
        "a\\b",
        "a_b",
        "/etc/passwd",
        "\\\\server\\share",
        "C:\\x",
        "C:x",
        "x:stream",
        "a\0b",
        "a\nb",
        "CON",
        "con.tmp",
        "NUL",
        "Aux.part",
        "COM1",
        "lpt9.tmp",
        "x.",
        "x ",
        " x",
        "...",
        ".hidden",
        "_hidden",
        "Up_1.part",
        "UP_1.PART",
        "a",
        "A",
        ".x",
        "_x",
        "caf\u{e9}",
        "a<b>c|d?e*f\"g",
        &long,
        &long_a,
        &long_b,
    ];
    let mut seen = std::collections::HashSet::new();
    for file in hostile {
        let path = f.store.staging_path(file);
        assert_eq!(path.parent(), Some(staging.as_path()), "{file:?}");
        let leaf = path.file_name().unwrap().to_str().unwrap().to_string();
        assert!(
            !leaf.is_empty() && leaf.len() <= 128,
            "{file:?} gave {leaf:?}"
        );
        // A name is either accepted as it is, or replaced by a hash marked with a percent sign,
        // which no accepted name contains. Two names never share a path.
        let accepted = leaf == file;
        if accepted {
            assert!(
                leaf.chars().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || c == '.'
                    || c == '-'
                    || c == '_'),
                "{file:?}"
            );
            assert!(!leaf.starts_with('.') && !leaf.ends_with('.'), "{leaf:?}");
        } else {
            assert!(
                leaf.starts_with('%') && leaf[1..].chars().all(|c| c.is_ascii_hexdigit()),
                "{file:?} gave {leaf:?}"
            );
        }
        assert!(seen.insert(leaf.clone()), "{file:?} shares {leaf:?}");
        let stem = leaf.split('.').next().unwrap().to_ascii_uppercase();
        assert!(
            !["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()),
            "{leaf:?}"
        );
        assert!(
            !((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4),
            "{leaf:?}"
        );
        // The operating system accepts what the store hands out.
        std::fs::write(&path, b"x").unwrap();
        assert!(path.is_file(), "{file:?}");
    }
    // Names that fit the rule are kept, so the callers of DESIGN get the paths they expect.
    for ok in [
        "a_b",
        "_hidden",
        "_x",
        "x.y.z",
        "up_1.part",
        "9f3a0c.tmp",
        &"y".repeat(128),
    ] {
        assert_eq!(f.store.staging_path(ok), staging.join(ok), "{ok:?}");
    }
    assert_ne!(
        f.store.staging_path(&"y".repeat(129)),
        staging.join("y".repeat(129))
    );
}

#[test]
fn media_url_is_prefix_plus_rel_path() {
    let name = name_with_prefix("abcd", 7, Ext::M3u8);
    assert_eq!(
        media_url("https://media.example.org/m/", name),
        format!("https://media.example.org/m/{}", name.rel_path())
    );
    assert_eq!(media_url("", name), name.rel_path());
}

#[tokio::test]
async fn usable_as_a_trait_object() {
    let f = fixture();
    let (src, name) = f.staged("t.tmp", b"dyn", Ext::Bin);
    let store: Arc<dyn BlobStore> = Arc::new(f.store);
    assert_eq!(
        store.put_file(name, &src).await.unwrap(),
        PutOutcome::Stored
    );
    assert_eq!(store.read_range(name, 0..3).await.unwrap(), b"dyn");
    assert_eq!(store.list_prefix("").await.unwrap(), vec![name]);
}

fn outside_link(f: &Fixture, link: &std::path::Path) -> TempDir {
    let outside = TempDir::new();
    assert!(link_dir(link, outside.path()), "the directory link is made");
    let _ = f;
    outside
}

#[tokio::test]
async fn directory_source_is_refused() {
    let f = fixture();
    let dir = f.store.staging_path("a-directory");
    std::fs::create_dir(&dir).unwrap();
    let name = name_with_prefix("abcd", 1, Ext::Bin);
    let err = f.store.put_file(name, &dir).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(dir.is_dir(), "the refused source is left alone");
}

#[tokio::test]
async fn source_outside_staging_and_work_is_refused() {
    let f = fixture();
    let name = name_with_prefix("abcd", 1, Ext::Bin);
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    std::fs::write(root.join("blob_key.secret"), [9u8; 32]).unwrap();
    let elsewhere = TempDir::new();
    std::fs::write(elsewhere.path().join("f"), b"x").unwrap();
    for src in [root.join("blob_key.secret"), elsewhere.path().join("f")] {
        let err = f.store.put_file(name, &src).await.unwrap_err();
        assert_eq!(io_kind(err), ErrorKind::InvalidInput, "{src:?}");
        assert!(src.exists());
    }
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    // A job's work directory is a valid place for a finished output.
    let out = f.store.work_dir(Id::from_i64(7)).join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("r.jpg"), b"rendition").unwrap();
    let key = f.keys.key_of_file(&out.join("r.jpg")).unwrap();
    let name = BlobName { key, ext: Ext::Jpg };
    assert_eq!(
        f.store.put_file(name, &out.join("r.jpg")).await.unwrap(),
        PutOutcome::Stored
    );
}

#[cfg(windows)]
#[tokio::test]
async fn junction_source_is_refused() {
    let f = fixture();
    let target = TempDir::new();
    std::fs::write(target.path().join("secret"), b"not a blob").unwrap();
    let junction = f.store.staging_path("junction");
    assert!(link_dir(&junction, target.path()));
    let name = name_with_prefix("abcd", 1, Ext::Bin);
    // The junction itself, and a file reached through it.
    for src in [junction.clone(), junction.join("secret")] {
        let err = f.store.put_file(name, &src).await.unwrap_err();
        assert_eq!(io_kind(err), ErrorKind::InvalidInput, "{src:?}");
    }
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(target.path().join("secret").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_source_is_refused() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    let secret = root.join("blob_key.secret");
    std::fs::write(&secret, [7u8; 32]).unwrap();
    let link = f.store.staging_path("planted");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    // The key is derived through the link, as a caller that trusts the file would do.
    let key = f.keys.key_of_file(&link).unwrap();
    let name = BlobName { key, ext: Ext::Bin };
    let err = f.store.put_file(name, &link).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(secret.exists());
}

#[tokio::test]
async fn read_range_length_is_capped() {
    let f = fixture();
    let max = usize::try_from(MAX_READ_RANGE).unwrap();
    assert_eq!(MAX_READ_RANGE, 8 * 1024 * 1024);
    let data = bytes(max + 1);
    let (src, name) = f.staged("big.tmp", &data, Ext::Mp4);
    f.store.put_file(name, &src).await.unwrap();
    // Exactly the maximum is fine, anywhere in the blob.
    assert!(f.store.read_range(name, 0..MAX_READ_RANGE).await.unwrap() == data[..max]);
    assert!(
        f.store
            .read_range(name, 1..MAX_READ_RANGE + 1)
            .await
            .unwrap()
            == data[1..]
    );
    // One byte more is refused, and so is a request for everything.
    for range in [0..MAX_READ_RANGE + 1, 0..u64::MAX] {
        let err = f.store.read_range(name, range).await.unwrap_err();
        assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    }
    // A huge end on a small blob is clamped first, so it is not refused.
    let (src, small) = f.staged("small.tmp", b"tiny", Ext::Bin);
    f.store.put_file(small, &src).await.unwrap();
    assert_eq!(
        f.store.read_range(small, 0..u64::MAX).await.unwrap(),
        b"tiny"
    );
}

#[tokio::test]
async fn planted_shard_link_is_never_followed() {
    let f = fixture();
    let blobs = f.store.blobs_root();
    let name = name_with_prefix("abcd", 1, Ext::Jpg);
    let hex = name.key.to_hex();
    let outside = outside_link(&f, &blobs.join("ab"));
    // A file outside, at the place a followed link would reach.
    std::fs::create_dir(outside.path().join("cd")).unwrap();
    let victim = outside.path().join("cd").join(format!("{hex}.jpg"));
    std::fs::write(&victim, b"outside").unwrap();

    let src = f.store.staging_path("p.tmp");
    std::fs::write(&src, b"payload").unwrap();
    let err = f.store.put_file(name, &src).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(src.exists(), "a refused put keeps its source");
    let err = f.store.read_range(name, 0..10).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    let err = f.store.delete(name).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert_eq!(std::fs::read(&victim).unwrap(), b"outside");
    assert!(
        f.store.list_prefix("").await.unwrap().is_empty(),
        "the link is not listed"
    );
    assert_eq!(f.files_under(outside.path()), vec![victim]);
}

#[tokio::test]
async fn planted_second_level_link_is_never_followed() {
    let f = fixture();
    let blobs = f.store.blobs_root();
    let name = name_with_prefix("abcd", 1, Ext::Jpg);
    std::fs::create_dir(blobs.join("ab")).unwrap();
    let outside = outside_link(&f, &blobs.join("ab").join("cd"));
    let src = f.store.staging_path("p.tmp");
    std::fs::write(&src, b"payload").unwrap();
    let err = f.store.put_file(name, &src).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(f.files_under(outside.path()).is_empty());
    let err = f.store.read_range(name, 0..1).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
}

#[test]
fn open_refuses_a_planted_shard_link() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    let _outside = outside_link(&f, &f.store.blobs_root().join("ff"));
    let err = FsStore::open(&root).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
}

#[test]
fn open_refuses_a_link_at_blobs_staging_or_work() {
    for dir in ["blobs", "staging", "work"] {
        let f = fixture();
        let root = f.store.blobs_root().parent().unwrap().to_path_buf();
        std::fs::remove_dir(root.join(dir)).unwrap();
        let outside = TempDir::new();
        assert!(link_dir(&root.join(dir), outside.path()));
        let err = FsStore::open(&root).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InvalidInput, "{dir}");
        assert!(f.files_under(outside.path()).is_empty());
    }
}

#[tokio::test]
async fn blobs_swapped_for_a_link_after_open_is_refused_per_operation() {
    let f = fixture();
    let blobs = f.store.blobs_root();
    let name = name_with_prefix("abcd", 1, Ext::Jpg);
    let src = f.store.staging_path("p.tmp");
    std::fs::write(&src, b"payload").unwrap();
    std::fs::remove_dir(&blobs).unwrap();
    let outside = TempDir::new();
    assert!(link_dir(&blobs, outside.path()));
    let victim = outside.path().join("ab").join("cd").join(name.to_api());
    std::fs::create_dir_all(victim.parent().unwrap()).unwrap();
    std::fs::write(&victim, b"outside").unwrap();

    for result in [
        f.store.put_file(name, &src).await.map(|_| ()),
        f.store.read_range(name, 0..9).await.map(|_| ()),
        f.store.delete(name).await,
        f.store.list_prefix("").await.map(|_| ()),
    ] {
        assert_eq!(io_kind(result.unwrap_err()), ErrorKind::InvalidInput);
    }
    assert!(src.exists());
    assert_eq!(std::fs::read(&victim).unwrap(), b"outside");
    assert_eq!(f.files_under(outside.path()), vec![victim]);
}

#[tokio::test]
async fn staging_swapped_for_a_link_does_not_yield_sources() {
    let f = fixture();
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    std::fs::remove_dir(&staging).unwrap();
    let outside = TempDir::new();
    assert!(link_dir(&staging, outside.path()));
    std::fs::write(outside.path().join("f.tmp"), b"planted").unwrap();
    let name = name_with_prefix("abcd", 1, Ext::Bin);
    let err = f
        .store
        .put_file(name, &staging.join("f.tmp"))
        .await
        .unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert!(outside.path().join("f.tmp").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn hard_linked_source_is_refused() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    let secret = root.join("blob_key.secret");
    std::fs::write(&secret, [7u8; 32]).unwrap();
    let planted = f.store.staging_path("planted");
    std::fs::hard_link(&secret, &planted).unwrap();
    let key = f.keys.key_of_file(&planted).unwrap();
    let name = BlobName { key, ext: Ext::Bin };
    let err = f.store.put_file(name, &planted).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert_eq!(std::fs::read(&secret).unwrap(), [7u8; 32]);
}

#[cfg(unix)]
#[tokio::test]
async fn staging_name_left_linked_to_the_blob_is_already_present() {
    // An interrupted put leaves the staging name and the blob as two names of one file; a retry
    // finishes the job instead of failing.
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let placed = f.store.blobs_root().join(name.rel_path());
    let left = f.store.staging_path("left.tmp");
    std::fs::hard_link(&placed, &left).unwrap();
    assert_eq!(
        f.store.put_file(name, &left).await.unwrap(),
        PutOutcome::AlreadyPresent
    );
    assert!(!left.exists(), "only the staging name is removed");
    assert_eq!(std::fs::read(&placed).unwrap(), b"bytes", "the blob stays");
}

// The shortcut for a leftover staging name must never remove a blob: the blob's own path is a
// source outside staging and work, so it is refused whatever else links to the file.
#[cfg(unix)]
#[tokio::test]
async fn blob_path_as_source_with_a_leftover_name_keeps_both() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let placed = f.store.blobs_root().join(name.rel_path());
    let left = f.store.staging_path("left.tmp");
    std::fs::hard_link(&placed, &left).unwrap();
    let err = f.store.put_file(name, &placed).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert_eq!(std::fs::read(&placed).unwrap(), b"bytes");
    assert_eq!(std::fs::read(&left).unwrap(), b"bytes");
}

// A hard link to a blob that lives outside the store is a source outside staging and work.
#[cfg(unix)]
#[tokio::test]
async fn hard_link_to_a_blob_from_outside_the_store_is_refused() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let placed = f.store.blobs_root().join(name.rel_path());
    let elsewhere = TempDir::new();
    let outside = elsewhere.path().join("alias");
    std::fs::hard_link(&placed, &outside).unwrap();
    let err = f.store.put_file(name, &outside).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);
    assert_eq!(std::fs::read(&placed).unwrap(), b"bytes");
    assert_eq!(std::fs::read(&outside).unwrap(), b"bytes");
}

// A crash can leave the intermediate link of a put in staging. Opening the store removes it, and
// only it: the blob and the source are other names of the same file.
#[tokio::test]
async fn open_removes_leftover_put_temporaries() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let placed = f.store.blobs_root().join(name.rel_path());
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    // The state after a crash between the final link and the removal of the temporary name:
    // the source, the temporary name and the blob are three names of one file.
    let left = f.store.staging_path("left.tmp");
    std::fs::hard_link(&placed, &left).unwrap();
    let temporary = staging.join(".put-0123456789abcdef");
    std::fs::hard_link(&placed, &temporary).unwrap();
    // A temporary name younger than the bound may belong to a put in flight in another handle.
    // It is a link to a file of its own, so that ageing the other one leaves it young.
    let young = f.store.staging_path("young.tmp");
    std::fs::write(&young, b"young").unwrap();
    let fresh = staging.join(".put-fedcba9876543210");
    std::fs::hard_link(&young, &fresh).unwrap();
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options()
        .write(true)
        .open(&temporary)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();
    // A name more than the bound in the future (a clock set back) is stale too; one within the
    // bound is not.
    let set_time = |path: &std::path::Path, time: std::time::SystemTime| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    let day_ahead = std::time::SystemTime::now() + std::time::Duration::from_secs(7200);
    let soon = std::time::SystemTime::now() + std::time::Duration::from_secs(1800);
    let future_file = f.store.staging_path("future.tmp");
    std::fs::write(&future_file, b"future").unwrap();
    let future = staging.join(".put-1111111111111111");
    std::fs::hard_link(&future_file, &future).unwrap();
    set_time(&future_file, day_ahead);
    let near_file = f.store.staging_path("near.tmp");
    std::fs::write(&near_file, b"near").unwrap();
    let near = staging.join(".put-2222222222222222");
    std::fs::hard_link(&near_file, &near).unwrap();
    set_time(&near_file, soon);
    let keep = [
        ".put-0123456789abcde",
        ".put-0123456789abcdef0",
        ".put-0123456789abcdeg",
        "put-0123456789abcdef",
        "x.put-0123456789abcdef",
    ];
    for file in keep {
        std::fs::write(staging.join(file), b"not ours").unwrap();
    }
    let root = staging.parent().unwrap().to_path_buf();
    let reopened = FsStore::open(&root).unwrap();
    assert!(
        !temporary.exists(),
        "a temporary name older than the bound is removed"
    );
    assert!(
        fresh.exists(),
        "a temporary name younger than the bound is kept"
    );
    assert!(
        !future.exists(),
        "a temporary name far in the future is removed"
    );
    assert!(
        near.exists(),
        "a temporary name slightly in the future is kept"
    );
    for file in keep {
        assert!(staging.join(file).exists(), "{file}");
    }
    assert_eq!(
        std::fs::read(&placed).unwrap(),
        b"bytes",
        "the blob is untouched"
    );
    assert!(left.exists(), "the source is untouched");
    // The retry of the interrupted put finishes: only the source is removed.
    assert_eq!(
        reopened.put_file(name, &left).await.unwrap(),
        PutOutcome::AlreadyPresent
    );
    assert!(!left.exists());
    assert_eq!(reopened.read_range(name, 0..9).await.unwrap(), b"bytes");
}

#[tokio::test]
async fn a_put_leaves_no_temporary_name_in_any_outcome() {
    let f = fixture();
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    let temporaries = || {
        std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".put-"))
            .count()
    };
    let (a, name) = f.staged("a.tmp", b"same", Ext::Bin);
    let (b, _) = f.staged("b.tmp", b"same", Ext::Bin);
    assert_eq!(
        f.store.put_file(name, &a).await.unwrap(),
        PutOutcome::Stored
    );
    assert_eq!(temporaries(), 0);
    assert_eq!(
        f.store.put_file(name, &b).await.unwrap(),
        PutOutcome::AlreadyPresent
    );
    assert_eq!(temporaries(), 0);
    let missing = f.store.staging_path("gone.tmp");
    f.store.put_file(name, &missing).await.unwrap_err();
    assert_eq!(temporaries(), 0);
}

// A second handle on the same root, in this process or another, must not break puts in flight.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opening_the_store_while_puts_run_loses_none() {
    let dir = TempDir::new();
    let root = dir.path().join("root");
    let store = std::sync::Arc::new(FsStore::open(&root).unwrap());
    let keys = KeyDeriver::new([4; 32]);
    let mut jobs = Vec::new();
    for thread in 0..8u32 {
        let mut staged = Vec::new();
        for n in 0..40u32 {
            let data = format!("blob {thread} {n}").repeat(500).into_bytes();
            let path = store.staging_path(&format!("t{thread}n{n}.tmp"));
            std::fs::write(&path, &data).unwrap();
            let key = keys.key_of_file(&path).unwrap();
            staged.push((path, BlobName { key, ext: Ext::Bin }, data));
        }
        let store = std::sync::Arc::clone(&store);
        jobs.push(tokio::spawn(async move {
            let mut failures = Vec::new();
            for (path, name, data) in staged {
                match store.put_file(name, &path).await {
                    Ok(_) => {
                        let read = store.read_range(name, 0..MAX_READ_RANGE).await.unwrap();
                        assert!(read == data, "wrong content");
                    }
                    Err(e) => failures.push(e.to_string()),
                }
            }
            failures
        }));
    }
    let opener = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            (0..200).filter(|_| FsStore::open(&root).is_err()).count()
        })
    };
    let mut failures = Vec::new();
    for job in jobs {
        failures.extend(job.await.unwrap());
    }
    assert_eq!(opener.await.unwrap(), 0, "no open failed");
    assert!(failures.is_empty(), "failed puts: {failures:?}");
}

fn put_temporaries(f: &Fixture) -> Vec<PathBuf> {
    let staging = f.store.staging_path("x").parent().unwrap().to_path_buf();
    std::fs::read_dir(staging)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".put-"))
        .map(|e| e.path())
        .collect()
}

// A crash after the first link leaves the source with a young temporary name beside it. The
// retry removes that name and goes on, instead of being refused for up to an hour.
#[tokio::test]
async fn retry_after_a_crash_before_the_final_link_proceeds() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    let staging = src.parent().unwrap().to_path_buf();
    std::fs::hard_link(&src, staging.join(".put-0123456789abcdef")).unwrap();
    assert_eq!(
        f.store.put_file(name, &src).await.unwrap(),
        PutOutcome::Stored
    );
    if cfg!(unix) {
        assert!(
            put_temporaries(&f).is_empty(),
            "the leftover is removed by its own retry"
        );
    }
    assert_eq!(f.store.read_range(name, 0..9).await.unwrap(), b"bytes");
    assert!(!src.exists());
}

// A crash after the final link leaves the source, a young temporary name and the blob as three
// names of one file. The retry removes the temporary name and the source and keeps the blob.
#[tokio::test]
async fn retry_after_a_crash_after_the_final_link_is_already_present() {
    let f = fixture();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    f.store.put_file(name, &src).await.unwrap();
    let placed = f.store.blobs_root().join(name.rel_path());
    let left = f.store.staging_path("left.tmp");
    std::fs::hard_link(&placed, &left).unwrap();
    let staging = left.parent().unwrap().to_path_buf();
    std::fs::hard_link(&placed, staging.join(".put-0123456789abcdef")).unwrap();
    assert_eq!(
        f.store.put_file(name, &left).await.unwrap(),
        PutOutcome::AlreadyPresent
    );
    if cfg!(unix) {
        assert!(put_temporaries(&f).is_empty());
    }
    assert!(!left.exists());
    assert_eq!(std::fs::read(&placed).unwrap(), b"bytes");
}

// A name in the shape of a temporary name that is a link to a foreign file does not make the
// source acceptable: the foreign name stays uncounted.
#[cfg(unix)]
#[tokio::test]
async fn planted_temporary_names_do_not_launder_a_foreign_link() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    let secret = root.join("blob_key.secret");
    std::fs::write(&secret, [7u8; 32]).unwrap();
    let staging = root.join("staging");
    let name = name_with_prefix("abcd", 1, Ext::Bin);

    // The source is a link to the secret and a planted temporary name is a link to it too: the
    // secret has a third name outside staging, so the count does not add up.
    let source = f.store.staging_path("planted");
    std::fs::hard_link(&secret, &source).unwrap();
    std::fs::hard_link(&secret, staging.join(".put-aaaaaaaaaaaaaaaa")).unwrap();
    let err = f.store.put_file(name, &source).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);

    // A planted temporary name that is some other file does not count for the source.
    std::fs::remove_file(staging.join(".put-aaaaaaaaaaaaaaaa")).unwrap();
    std::fs::write(staging.join(".put-bbbbbbbbbbbbbbbb"), b"other").unwrap();
    let err = f.store.put_file(name, &source).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);

    // A foreign link to the source and a temporary name of the same file: two other names, one
    // of them unknown.
    let outside = TempDir::new();
    let foreign = f.store.staging_path("foreign");
    std::fs::write(&foreign, b"x").unwrap();
    std::fs::hard_link(&foreign, outside.path().join("alias")).unwrap();
    std::fs::hard_link(&foreign, staging.join(".put-cccccccccccccccc")).unwrap();
    let err = f.store.put_file(name, &foreign).await.unwrap_err();
    assert_eq!(io_kind(err), ErrorKind::InvalidInput);

    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    assert_eq!(std::fs::read(&secret).unwrap(), [7u8; 32]);
    assert!(
        staging.join(".put-cccccccccccccccc").exists(),
        "nothing is removed on a refusal"
    );
}

// A planted temporary name that is a link to the secret, beside an independent source, is
// ignored: the source has one name.
#[cfg(unix)]
#[tokio::test]
async fn a_planted_temporary_name_does_not_affect_an_ordinary_put() {
    let f = fixture();
    let root = f.store.blobs_root().parent().unwrap().to_path_buf();
    let secret = root.join("blob_key.secret");
    std::fs::write(&secret, [7u8; 32]).unwrap();
    std::fs::hard_link(&secret, root.join("staging").join(".put-dddddddddddddddd")).unwrap();
    let (src, name) = f.staged("a.tmp", b"bytes", Ext::Bin);
    assert_eq!(
        f.store.put_file(name, &src).await.unwrap(),
        PutOutcome::Stored
    );
    assert_eq!(std::fs::read(&secret).unwrap(), [7u8; 32]);
}

// A source the server cannot open for writing fails with a message that names the requirement,
// not a bare "Access is denied", and is left alone.
#[tokio::test]
async fn read_only_source_is_refused_with_a_clear_error() {
    let f = fixture();
    let (src, name) = f.staged("ro.tmp", b"bytes", Ext::Bin);
    let mut permissions = std::fs::metadata(&src).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&src, permissions.clone()).unwrap();
    let err = f.store.put_file(name, &src).await.unwrap_err();
    let StoreError::Io(error) = err else {
        panic!("expected an io error");
    };
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(error.to_string().contains("writable"), "{error}");
    assert!(src.exists());
    assert!(f.files_under(&f.store.blobs_root()).is_empty());
    #[allow(
        clippy::permissions_set_readonly_false,
        reason = "the file is removed with its directory afterwards"
    )]
    permissions.set_readonly(false);
    std::fs::set_permissions(&src, permissions).unwrap();
}
