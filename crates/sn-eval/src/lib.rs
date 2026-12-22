//! Offline ranking evaluation (DESIGN 4.8.3, 4.8.4): a global time split of a public dataset or
//! of our own event log, the popularity, recency, `ranked-0` and iALS rankers, NDCG@10, Recall@50
//! and AUC with user bootstrap intervals, and the gate a learned ranker must pass.
//!
//! Everything is deterministic for a given seed: interactions are sorted on every field, ties
//! between equal scores go to the lower item index, and the only randomness (the iALS start and
//! the bootstrap) comes from one seeded generator, so two runs on the same files write the same
//! bytes.

pub mod data;
pub mod eval;
pub mod features;
pub mod gate;
pub mod ials;
pub mod metrics;
pub mod rankers;
pub mod report;
pub mod rng;
pub mod run;
pub mod split;
pub mod synth;
pub mod vectors;

/// The `ranked-0` formula as the feed serves it, compiled from sn-feed's own source file so the
/// evaluated scorer cannot drift from the served one. The file imports nothing, so this adds no
/// dependency on a workspace crate.
#[path = "../../sn-feed/src/score.rs"]
pub mod ranked0;
