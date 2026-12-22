//! Stage 2 ranking (DESIGN 4.2.18, 4.8.5): candidates from the nearest items of a viewer's
//! vector, a scorer per event, the value model that combines them, and the author rerank.
//!
//! Nothing here is reachable from the running server until the server wires it behind the gate
//! of DESIGN 4.8.4. The crate holds no clock, no random source and no global state, and it
//! writes nothing anywhere: a viewer's vector is read from a file the caller names, used for one
//! call and not kept beyond the loaded set.

mod ranker;
mod retrieval;
mod scorer;
mod value;
mod vectors;

pub use ranker::{Candidate, EventScorers, Ranked, Ranker, diversify};
#[cfg(feature = "hnsw")]
pub use retrieval::HnswIndex;
pub use retrieval::{ExactIndex, ItemIndex, Nearest, Neighbour, Retriever, SCAN_CHUNK};
pub use scorer::{LightGbmModel, MAX_MODEL_BYTES, MAX_MODEL_LINE_BYTES, Objective, Scorer};
pub use value::{Event, MAX_WEIGHT, ValueModel};
pub use vectors::{MAX_DIM, MAX_VECTOR_FILE_BYTES, VectorSet};

/// What went wrong, with a sentence that names the cause. The text is for logs and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RankError {
    Vectors(String),
    Model(String),
    Config(String),
    Input(String),
    Io(String),
    /// The files are older than the operator says they are kept.
    Stale(String),
}

impl std::fmt::Display for RankError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, text) = match self {
            RankError::Vectors(t) => ("vectors", t),
            RankError::Model(t) => ("model", t),
            RankError::Config(t) => ("config", t),
            RankError::Input(t) => ("input", t),
            RankError::Io(t) => ("io", t),
            RankError::Stale(t) => ("stale", t),
        };
        write!(f, "{kind}: {text}")
    }
}

impl std::error::Error for RankError {}
