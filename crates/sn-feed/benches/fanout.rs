//! PERFORMANCE P3, in process: one post fanned out to an author's 10,000 followers whose
//! timelines are all in memory, and sustained timeline inserts per second on one core.
//!
//! `cargo bench -p sn-feed --bench fanout` (release). No network, no database.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a bench fails loudly"
)]

use std::sync::{Arc, Mutex};
use std::time::Instant;

use roaring::RoaringBitmap;
use sn_feed::Store;
use sn_feed::timeline::{Entry, Timeline};

const FOLLOWERS: u32 = 10_000;
const CAPACITY: usize = 300;
const ROUNDS: usize = 2_000;

fn main() {
    let cache = moka::sync::Cache::builder()
        .max_capacity(1 << 30)
        .weigher(|_: &u32, _: &Arc<Mutex<Timeline>>| 7_400);
    let store: Store<u32> = Store::new(cache);
    let epoch = std::sync::atomic::AtomicU64::new(0);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    // Every follower's timeline built and full, as for active viewers.
    let followers: RoaringBitmap = (1..=FOLLOWERS).map(|d| d * 3).collect();
    for d in &followers {
        rt.block_on(store.get_or_build(d, &epoch, || async {
            let mut t = Timeline::new(CAPACITY);
            for i in 0..CAPACITY as i64 {
                t.insert(Entry {
                    feed_id: i * 10,
                    post_id: i,
                    author_id: 7,
                });
            }
            Ok(t)
        }))
        .unwrap();
    }
    let mut samples = Vec::with_capacity(ROUNDS);
    let mut inserts = 0u64;
    let started = Instant::now();
    for r in 0..ROUNDS {
        let feed_id = 1_000_000 + i64::try_from(r).unwrap();
        let e = Entry {
            feed_id,
            post_id: feed_id,
            author_id: 9,
        };
        let t = Instant::now();
        inserts += store.deliver_many(followers.iter(), e);
        samples.push(t.elapsed());
    }
    let total = started.elapsed();
    samples.sort();
    let at = |q: f64| samples[((samples.len() as f64 - 1.0) * q) as usize];
    assert_eq!(
        inserts,
        u64::from(FOLLOWERS) * ROUNDS as u64,
        "every timeline took every post"
    );
    println!(
        "fanout of one post to {FOLLOWERS} timelines in memory, {ROUNDS} rounds: p50 {:?}, p99 {:?}, max {:?}",
        at(0.5),
        at(0.99),
        samples[samples.len() - 1]
    );
    println!(
        "sustained: {:.0} timeline inserts per second on one core",
        inserts as f64 / total.as_secs_f64()
    );
}
