#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a measurement that fails should fail loudly"
)]

//! Measures `put_file` alone: the files are staged first, only the puts are timed.
//!
//! cargo test --release -p sn-store --test put_throughput -- --ignored --nocapture

mod common;

use std::sync::Arc;
use std::time::Instant;

use common::TempDir;
use sn_store::{BlobName, BlobStore, Ext, FsStore, KeyDeriver};

async fn measure(size: usize, count: usize, threads: usize) -> (f64, f64) {
    let dir = TempDir::new();
    let store = Arc::new(FsStore::open(&dir.path().join("root")).unwrap());
    let keys = KeyDeriver::new([3; 32]);
    let mut staged = Vec::new();
    for i in 0..count {
        let mut data = vec![0x5au8; size];
        data[..8].copy_from_slice(&(i as u64).to_le_bytes());
        let path = store.staging_path(&format!("b{i}.tmp"));
        std::fs::write(&path, &data).unwrap();
        let key = keys.key_of_file(&path).unwrap();
        staged.push((path, BlobName { key, ext: Ext::Bin }));
    }
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for chunk in staged.chunks(count.div_ceil(threads)) {
        let store = Arc::clone(&store);
        let chunk = chunk.to_vec();
        tasks.spawn(async move {
            for (path, name) in chunk {
                store.put_file(name, &path).await.unwrap();
            }
        });
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
    let seconds = started.elapsed().as_secs_f64();
    (seconds * 1000.0 / count as f64, count as f64 / seconds)
}

#[ignore = "a measurement, run on its own: see the command at the top of the file"]
#[tokio::test]
async fn put_throughput() {
    for (size, count) in [(16 * 1024, 400), (1024 * 1024, 200)] {
        for threads in [1, 8] {
            let (ms, per_second) = measure(size, count, threads).await;
            println!(
                "put_file {:>7} bytes, {threads} thread(s): {ms:.2} ms per put, {per_second:.0} puts/s",
                size
            );
        }
    }
}
