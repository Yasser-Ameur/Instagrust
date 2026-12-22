//! The value model of `[rank.value_model]` (DESIGN 4.8.5).

use crate::RankError;

/// The largest weight in size, 1e6. A score is the sum of seven weights times probabilities, so
/// with the bound it is far from the largest f64 and the sum can not overflow.
pub const MAX_WEIGHT: f64 = 1.0e6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Event {
    Completion,
    Rewatch,
    Share,
    Comment,
    Save,
    FastSkip,
    NotInterested,
}

impl Event {
    pub const ALL: [Event; 7] = [
        Event::Completion,
        Event::Rewatch,
        Event::Share,
        Event::Comment,
        Event::Save,
        Event::FastSkip,
        Event::NotInterested,
    ];

    /// The key of the event in `[rank.value_model]`.
    pub fn key(self) -> &'static str {
        match self {
            Event::Completion => "completion",
            Event::Rewatch => "rewatch",
            Event::Share => "share",
            Event::Comment => "comment",
            Event::Save => "save",
            Event::FastSkip => "fast_skip",
            Event::NotInterested => "not_interested",
        }
    }

    /// Rewarded events carry a positive weight, penalised ones a negative weight.
    pub fn rewarded(self) -> bool {
        !matches!(self, Event::FastSkip | Event::NotInterested)
    }

    fn slot(self) -> usize {
        Event::ALL.iter().position(|e| *e == self).unwrap_or(0)
    }
}

/// One weight per event, `score = sum(w_e * p_e)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ValueModel {
    weights: [f64; 7],
}

fn bad(text: impl Into<String>) -> RankError {
    RankError::Config(text.into())
}

impl ValueModel {
    /// Every event but `Save` must be given once; `Save` is 0 when it is not. A weight must be
    /// finite, at most `MAX_WEIGHT` in size, not below 0 for a rewarded event and not above 0 for a penalised one.
    pub fn new(weights: &[(Event, f64)]) -> Result<ValueModel, RankError> {
        let mut given: [Option<f64>; 7] = [None; 7];
        for (e, w) in weights {
            if !w.is_finite() {
                return Err(bad(format!(
                    "the weight of {} is not a finite number",
                    e.key()
                )));
            }
            if w.abs() > MAX_WEIGHT {
                return Err(bad(format!(
                    "the weight of {} is {w}, over {MAX_WEIGHT} in size",
                    e.key()
                )));
            }
            if (e.rewarded() && *w < 0.0) || (!e.rewarded() && *w > 0.0) {
                let side = if e.rewarded() {
                    "rewarded, so not below 0"
                } else {
                    "penalised, so not above 0"
                };
                return Err(bad(format!("{} is {side}, not {w}", e.key())));
            }
            let Some(slot) = given.get_mut(e.slot()) else {
                continue;
            };
            if slot.replace(*w).is_some() {
                return Err(bad(format!("{} is given twice", e.key())));
            }
        }
        let mut out = [0.0f64; 7];
        for (e, (slot, w)) in Event::ALL.iter().zip(out.iter_mut().zip(given)) {
            match w {
                Some(w) => *slot = w,
                None if *e == Event::Save => *slot = 0.0,
                None => {
                    return Err(bad(format!(
                        "{} is missing from [rank.value_model]",
                        e.key()
                    )));
                }
            }
        }
        Ok(ValueModel { weights: out })
    }

    /// Reads the `[rank.value_model]` table of a whole configuration file and ignores every
    /// other table. An unknown key, a missing event, a value that is not a number and a number
    /// that is not finite (TOML allows `nan` and `inf`) are refused.
    pub fn from_toml(config: &str) -> Result<ValueModel, RankError> {
        let doc: toml::Table = config
            .parse()
            .map_err(|e| bad(format!("the configuration does not parse: {e}")))?;
        let rank = match doc.get("rank") {
            None => return Err(bad("the configuration has no [rank.value_model] table")),
            Some(toml::Value::Table(t)) => t,
            Some(_) => return Err(bad("rank is not a table")),
        };
        let table = match rank.get("value_model") {
            None => return Err(bad("the [rank] table has no value_model")),
            Some(toml::Value::Table(t)) => t,
            Some(_) => return Err(bad("rank.value_model is not a table")),
        };
        let mut weights = Vec::with_capacity(table.len());
        for (key, value) in table {
            let Some(event) = Event::ALL.iter().find(|e| e.key() == key) else {
                return Err(bad(format!(
                    "unknown event \"{key}\" in [rank.value_model]"
                )));
            };
            let w = match value {
                toml::Value::Float(f) => *f,
                toml::Value::Integer(i) => *i as f64,
                _ => return Err(bad(format!("the weight of {key} must be a number"))),
            };
            weights.push((*event, w));
        }
        ValueModel::new(&weights)
    }

    pub fn weight(&self, e: Event) -> f64 {
        self.weights.get(e.slot()).copied().unwrap_or(0.0)
    }
}
