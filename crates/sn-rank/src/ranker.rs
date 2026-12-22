//! Scoring by the value model and the author rerank (DESIGN 4.8.5).

use crate::{Event, RankError, Scorer, ValueModel};
use sn_core::Id;

pub struct EventScorers {
    scorers: Vec<(Event, Box<dyn Scorer>)>,
}

impl Default for EventScorers {
    fn default() -> Self {
        EventScorers::new()
    }
}

impl EventScorers {
    pub fn new() -> EventScorers {
        EventScorers {
            scorers: Vec::new(),
        }
    }
    pub fn with(mut self, e: Event, s: Box<dyn Scorer>) -> EventScorers {
        self.scorers.push((e, s));
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub post: Id,
    pub author: Id,
    pub features: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ranked {
    pub post: Id,
    pub author: Id,
    pub score: f64,
}

/// The scorers of the events that carry a weight, with the weights.
pub struct Ranker {
    active: Vec<(f64, Box<dyn Scorer>)>,
    n_features: Option<usize>,
}

fn cfg(text: impl Into<String>) -> RankError {
    RankError::Config(text.into())
}

impl Ranker {
    /// Every event with a weight other than 0 needs one scorer, and the scorers must take the
    /// same number of features. A scorer for an event whose weight is 0 is dropped.
    pub fn new(value: ValueModel, scorers: EventScorers) -> Result<Ranker, RankError> {
        let mut pool = scorers.scorers;
        let mut active: Vec<(f64, Box<dyn Scorer>)> = Vec::new();
        for e in Event::ALL {
            let mut mine: Vec<Box<dyn Scorer>> = Vec::new();
            let mut rest = Vec::with_capacity(pool.len());
            for (k, s) in pool {
                if k == e {
                    mine.push(s)
                } else {
                    rest.push((k, s))
                }
            }
            pool = rest;
            if mine.len() > 1 {
                return Err(cfg(format!("{} has more than one scorer", e.key())));
            }
            let w = value.weight(e);
            if w == 0.0 {
                continue;
            }
            match mine.pop() {
                Some(s) => active.push((w, s)),
                None => return Err(cfg(format!("{} has the weight {w} and no scorer", e.key()))),
            }
        }
        let mut widths = active.iter().map(|(_, s)| s.n_features());
        let n_features = widths.next();
        if widths.any(|w| Some(w) != n_features) {
            return Err(cfg("the scorers take different numbers of features"));
        }
        Ok(Ranker { active, n_features })
    }

    /// `score = sum(w_e * p_e)` over the events in the fixed order of `Event::ALL`, highest
    /// first, equal scores to the lower post id. A score that is not a finite number is
    /// `-inf`, so it sorts last. A repeated post keeps its first row.
    pub fn score(&self, candidates: &[Candidate]) -> Result<Vec<Ranked>, RankError> {
        let mut seen = std::collections::HashSet::with_capacity(candidates.len());
        let mut out = Vec::with_capacity(candidates.len());
        for c in candidates {
            if let Some(n) = self.n_features.filter(|n| *n != c.features.len()) {
                return Err(RankError::Input(format!(
                    "a row has {} features, the model takes {n}",
                    c.features.len()
                )));
            }
            if !seen.insert(c.post) {
                continue;
            }
            let total: f64 = self
                .active
                .iter()
                .map(|(w, s)| w * s.predict(&c.features))
                .sum();
            let score = if total.is_finite() {
                total + 0.0
            } else {
                f64::NEG_INFINITY
            };
            out.push(Ranked {
                post: c.post,
                author: c.author,
                score,
            });
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.post.cmp(&b.post)));
        Ok(out)
    }

    /// `score`, then `diversify`: the whole ordered list, which the caller pages.
    pub fn rank(&self, candidates: &[Candidate]) -> Result<Vec<Ranked>, RankError> {
        Ok(diversify(self.score(candidates)?))
    }
}

/// An order of the remaining items, with the previous author, has no two neighbours of one
/// author exactly when no author holds more than half of them, rounded up, and the previous
/// author holds no more than half of them, rounded down.
fn feasible(counts: &[usize], remaining: usize, prev: usize) -> bool {
    counts.iter().enumerate().all(|(a, c)| {
        *c <= if a == prev {
            remaining / 2
        } else {
            remaining.div_ceil(2)
        }
    })
}

/// The author rerank (DESIGN 4.8.5): no two consecutive items from one author. Each place goes
/// to the best ranked item that keeps a clean order of the rest possible, so when any order
/// without a pair exists the result has none, and among those it is the one that keeps the
/// input order longest. When no such order exists, each place takes the best ranked item of a
/// different author than the one before, and what remains of one author comes last in order.
pub fn diversify(ranked: Vec<Ranked>) -> Vec<Ranked> {
    let n = ranked.len();
    let mut names: Vec<sn_core::Id> = ranked.iter().map(|r| r.author).collect();
    names.sort_unstable();
    names.dedup();
    let of: Vec<usize> = ranked
        .iter()
        .map(|r| names.binary_search(&r.author).unwrap_or(0))
        .collect();
    let mut counts = vec![0usize; names.len()];
    for a in &of {
        if let Some(c) = counts.get_mut(*a) {
            *c += 1;
        }
    }
    let mut taken = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut prev: Option<usize> = None;
    for step in 0..n {
        let remaining = n - step;
        let mut allowed_first = None;
        let mut pick = None;
        for (i, a) in of.iter().enumerate() {
            if taken.get(i).copied().unwrap_or(true) || Some(*a) == prev {
                continue;
            }
            allowed_first.get_or_insert(i);
            if let Some(c) = counts.get_mut(*a) {
                *c -= 1;
            }
            let ok = feasible(&counts, remaining - 1, *a);
            if let Some(c) = counts.get_mut(*a) {
                *c += 1;
            }
            if ok {
                pick = Some(i);
                break;
            }
        }
        let chosen = pick
            .or(allowed_first)
            .or_else(|| taken.iter().position(|t| !t));
        let Some(i) = chosen else { break };
        if let Some(t) = taken.get_mut(i) {
            *t = true;
        }
        let a = of.get(i).copied().unwrap_or(0);
        if let Some(c) = counts.get_mut(a) {
            *c -= 1;
        }
        prev = Some(a);
        order.push(i);
    }
    let mut slots: Vec<Option<Ranked>> = ranked.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}
