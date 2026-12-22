//! `sn-bench`: dataset seeding and load generation (PERFORMANCE section 4).
//!
//! The binary in `main.rs` only parses the command line and calls into these modules, so the
//! method (the open loop schedule, the Zipf draw, the seed) is covered by ordinary tests.

pub mod chat;
pub mod cli;
pub mod dataset;
pub mod http;
pub mod lemmy;
pub mod load;
pub mod media;
pub mod openloop;
pub mod results;
pub mod rng;
pub mod seed;
pub mod seedrun;
pub mod sqlbase;
pub mod sysproc;
pub mod util;
pub mod ws;
pub mod zipf;
