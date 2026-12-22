//! Nearest items of a viewer's vector (DESIGN 4.8.5).

use crate::vectors::usable;
use crate::{RankError, VectorSet};
#[cfg(feature = "hnsw")]
use hnsw_rs::prelude::{DistCosine, Hnsw};
use sn_core::Id;
use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, Ordering as Flag};

/// How many rows an exact scan reads between two looks at its stop flag: a stopped scan does at
/// most this much more work.
pub const SCAN_CHUNK: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbour {
    pub id: Id,
    pub similarity: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Nearest {
    pub neighbours: Vec<Neighbour>,
    pub exact: bool,
}

pub trait ItemIndex: Send + Sync {
    fn nearest(&self, query: &[f32], k: usize) -> Nearest;
    /// `nearest`, giving up with no neighbours once `stop` is set, which an index that reads
    /// every row looks at every `SCAN_CHUNK` rows.
    fn nearest_until(&self, query: &[f32], k: usize, _stop: &AtomicBool) -> Nearest {
        self.nearest(query, k)
    }
    fn len(&self) -> usize;
    fn dim(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Cosine similarity of two vectors of one length, in f64 and in a fixed order of operations,
/// so the same pair always gives the same number.
fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let (mut dot, mut na, mut nb) = (0.0f64, 0.0f64, 0.0f64);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// Highest similarity first, equal similarities to the lower id.
fn order(a: &Neighbour, b: &Neighbour) -> Ordering {
    b.similarity.total_cmp(&a.similarity).then(a.id.cmp(&b.id))
}

pub struct ExactIndex {
    items: VectorSet,
}

impl ExactIndex {
    pub fn new(items: VectorSet) -> ExactIndex {
        ExactIndex { items }
    }

    fn scan(&self, query: &[f32], k: usize, stop: Option<&AtomicBool>) -> Vec<Neighbour> {
        if k == 0 || !usable(query, self.items.dim()) {
            return Vec::new();
        }
        let mut all: Vec<Neighbour> = Vec::with_capacity(self.items.len());
        for (n, (id, row)) in self.items.rows().enumerate() {
            if n % SCAN_CHUNK == 0 && stop.is_some_and(|s| s.load(Flag::Relaxed)) {
                return Vec::new();
            }
            all.push(Neighbour {
                id,
                similarity: cosine(query, row),
            });
        }
        let k = k.min(all.len());
        if k < all.len() {
            all.select_nth_unstable_by(k, order);
            all.truncate(k);
        }
        all.sort_unstable_by(order);
        all
    }
}

impl ItemIndex for ExactIndex {
    fn nearest(&self, query: &[f32], k: usize) -> Nearest {
        Nearest {
            neighbours: self.scan(query, k, None),
            exact: true,
        }
    }
    fn nearest_until(&self, query: &[f32], k: usize, stop: &AtomicBool) -> Nearest {
        Nearest {
            neighbours: self.scan(query, k, Some(stop)),
            exact: true,
        }
    }
    fn len(&self) -> usize {
        self.items.len()
    }
    fn dim(&self) -> usize {
        self.items.dim()
    }
}

#[cfg(feature = "hnsw")]
const MAX_CONNECTIONS: usize = 16;
#[cfg(feature = "hnsw")]
const MAX_LAYERS: usize = 16;
#[cfg(feature = "hnsw")]
const EF_CONSTRUCTION: usize = 200;
#[cfg(feature = "hnsw")]
const EF_SEARCH_MIN: usize = 64;

/// `hnsw_rs` over the items. Its level generator has a fixed seed and the items go in one at a
/// time in ascending id order, so one file builds one graph. The point's external id in the
/// graph is the row number.
#[cfg(feature = "hnsw")]
pub struct HnswIndex {
    exact: ExactIndex,
    graph: Hnsw<'static, f32, DistCosine>,
    ids: Vec<Id>,
}

#[cfg(feature = "hnsw")]
impl HnswIndex {
    pub fn build(items: VectorSet) -> Result<HnswIndex, RankError> {
        let graph = Hnsw::<f32, DistCosine>::new(
            MAX_CONNECTIONS,
            items.len().max(1),
            MAX_LAYERS,
            EF_CONSTRUCTION,
            DistCosine,
        );
        let mut ids = Vec::with_capacity(items.len());
        for (row, (id, v)) in items.rows().enumerate() {
            graph.insert((v, row));
            ids.push(id);
        }
        Ok(HnswIndex {
            exact: ExactIndex::new(items),
            graph,
            ids,
        })
    }
}

#[cfg(feature = "hnsw")]
impl ItemIndex for HnswIndex {
    fn nearest(&self, query: &[f32], k: usize) -> Nearest {
        self.find(query, k, None)
    }
    fn nearest_until(&self, query: &[f32], k: usize, stop: &AtomicBool) -> Nearest {
        self.find(query, k, Some(stop))
    }
    fn len(&self) -> usize {
        self.exact.len()
    }
    fn dim(&self) -> usize {
        self.exact.dim()
    }
}

#[cfg(feature = "hnsw")]
impl HnswIndex {
    /// The graph search; its fallback to the exact scan stops with `stop` too.
    fn find(&self, query: &[f32], k: usize, stop: Option<&AtomicBool>) -> Nearest {
        // a k above the item count asks for no more than every item
        let k = k.min(self.ids.len());
        if k == 0 || !usable(query, self.exact.dim()) {
            return Nearest {
                neighbours: Vec::new(),
                exact: false,
            };
        }
        let ef = EF_SEARCH_MIN.max(k.saturating_mul(4));
        let mut got: Vec<Neighbour> = Vec::with_capacity(k);
        for hit in self.graph.search(query, k, ef) {
            let row = hit.d_id;
            let (Some(id), Some(vector)) = (self.ids.get(row), self.exact.items.at(row)) else {
                continue;
            };
            if got.iter().any(|n| n.id == *id) {
                continue;
            }
            got.push(Neighbour {
                id: *id,
                similarity: cosine(query, vector),
            });
        }
        if got.len() < k {
            return Nearest {
                neighbours: self.exact.scan(query, k, stop),
                exact: true,
            };
        }
        got.sort_unstable_by(order);
        got.truncate(k);
        Nearest {
            neighbours: got,
            exact: false,
        }
    }
}

pub struct Retriever {
    users: VectorSet,
    index: Box<dyn ItemIndex>,
}

impl Retriever {
    pub fn new(users: VectorSet, index: Box<dyn ItemIndex>) -> Result<Retriever, RankError> {
        if users.dim() != index.dim() {
            return Err(RankError::Vectors(format!(
                "user vectors have {} values and item vectors {}",
                users.dim(),
                index.dim()
            )));
        }
        Ok(Retriever { users, index })
    }

    /// The nearest items of the viewer's vector, or None when the viewer has none, in which case
    /// the candidates are the timeline alone.
    pub fn for_viewer(&self, viewer: Id, k: usize) -> Option<Nearest> {
        let v = self.users.get(viewer)?;
        Some(self.index.nearest(v, k))
    }

    /// `for_viewer`, giving up with no neighbours once `stop` is set.
    pub fn for_viewer_until(&self, viewer: Id, k: usize, stop: &AtomicBool) -> Option<Nearest> {
        let v = self.users.get(viewer)?;
        Some(self.index.nearest_until(v, k, stop))
    }
}
