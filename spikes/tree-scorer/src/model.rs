//! Our own evaluator of a LightGBM text model (the output of `lightgbm save_model`): numerical
//! splits, the three missing value rules, the sum of the trees and the `binary` and
//! `regression` objectives. Categorical splits, linear trees and other objectives are refused
//! when the file is read, so a model this cannot score never loads.

use std::collections::HashMap;

/// `decision_type` bits of LightGBM's `tree.h`.
const CATEGORICAL: i8 = 1;
const DEFAULT_LEFT: i8 = 2;
const MISSING_SHIFT: i8 = 2;
const MISSING_ZERO: i8 = 1;
const MISSING_NAN: i8 = 2;
/// LightGBM's `kZeroThreshold`.
const ZERO_THRESHOLD: f64 = 1e-35;

#[derive(Debug)]
struct Tree {
    /// A single leaf tree has no splits and `leaf_value[0]` is its output.
    split_feature: Vec<usize>,
    threshold: Vec<f64>,
    decision_type: Vec<i8>,
    left: Vec<i32>,
    right: Vec<i32>,
    leaf_value: Vec<f64>,
}

#[derive(Debug)]
enum Output {
    Identity,
    Sigmoid(f64),
}

#[derive(Debug)]
pub struct Model {
    trees: Vec<Tree>,
    features: usize,
    output: Output,
}

fn numbers<T: std::str::FromStr>(
    keys: &HashMap<&str, &str>,
    name: &str,
    want: usize,
) -> Result<Vec<T>, String> {
    let line = keys.get(name).ok_or_else(|| format!("missing {name}"))?;
    let v: Vec<T> = line
        .split_whitespace()
        .map(str::parse::<T>)
        .collect::<Result<_, _>>()
        .map_err(|_| format!("{name} does not parse"))?;
    if v.len() != want {
        return Err(format!("{name} has {} entries, want {want}", v.len()));
    }
    Ok(v)
}

impl Model {
    /// Reads the text model.
    ///
    /// # Errors
    /// A message when the file is not a model this evaluator can score.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut head: HashMap<&str, &str> = HashMap::new();
        let mut blocks: Vec<HashMap<&str, &str>> = Vec::new();
        let mut in_trees = false;
        for line in text.lines() {
            let line = line.trim_end();
            if line.starts_with("Tree=") {
                in_trees = true;
                blocks.push(HashMap::new());
            } else if line == "end of trees" {
                in_trees = false;
            } else if let Some((k, v)) = line.split_once('=') {
                if in_trees {
                    if let Some(b) = blocks.last_mut() {
                        b.insert(k, v);
                    }
                } else if blocks.is_empty() {
                    head.insert(k, v);
                }
            } else if blocks.is_empty() && !line.is_empty() {
                // A bare word of the header, such as `average_output`.
                head.insert(line, "");
            }
        }
        if head.contains_key("average_output") {
            return Err("average_output (random forest) models are not supported".into());
        }
        let features = head
            .get("max_feature_idx")
            .ok_or("missing max_feature_idx")?
            .parse::<usize>()
            .map_err(|_| "max_feature_idx does not parse")?
            + 1;
        let objective = head.get("objective").ok_or("missing objective")?;
        let mut words = objective.split_whitespace();
        let output = match words.next() {
            Some("regression") => Output::Identity,
            Some("binary") => {
                let s = words
                    .find_map(|w| w.strip_prefix("sigmoid:"))
                    .ok_or("binary objective without sigmoid")?
                    .parse::<f64>()
                    .map_err(|_| "sigmoid does not parse")?;
                Output::Sigmoid(s)
            }
            other => return Err(format!("objective {other:?} is not supported")),
        };
        let mut trees = Vec::with_capacity(blocks.len());
        for b in &blocks {
            trees.push(Self::tree(b, features)?);
        }
        if trees.is_empty() {
            return Err("no trees".into());
        }
        Ok(Self {
            trees,
            features,
            output,
        })
    }

    fn tree(b: &HashMap<&str, &str>, features: usize) -> Result<Tree, String> {
        let leaves: usize = b
            .get("num_leaves")
            .ok_or("missing num_leaves")?
            .parse()
            .map_err(|_| "num_leaves does not parse")?;
        if b.get("num_cat").is_some_and(|n| *n != "0") {
            return Err("categorical splits are not supported".into());
        }
        if b.get("is_linear").is_some_and(|n| *n != "0") {
            return Err("linear trees are not supported".into());
        }
        let splits = leaves.saturating_sub(1);
        let t = Tree {
            split_feature: if splits == 0 {
                vec![]
            } else {
                numbers(b, "split_feature", splits)?
            },
            threshold: if splits == 0 {
                vec![]
            } else {
                numbers(b, "threshold", splits)?
            },
            decision_type: if splits == 0 {
                vec![]
            } else {
                numbers(b, "decision_type", splits)?
            },
            left: if splits == 0 {
                vec![]
            } else {
                numbers(b, "left_child", splits)?
            },
            right: if splits == 0 {
                vec![]
            } else {
                numbers(b, "right_child", splits)?
            },
            leaf_value: numbers(b, "leaf_value", leaves)?,
        };
        for (i, d) in t.decision_type.iter().enumerate() {
            if d & CATEGORICAL != 0 {
                return Err("categorical splits are not supported".into());
            }
            let feature = t.split_feature.get(i).copied().unwrap_or(usize::MAX);
            if feature >= features {
                return Err("split feature out of range".into());
            }
            for child in [t.left.get(i), t.right.get(i)].into_iter().flatten() {
                let ok = if *child >= 0 {
                    usize::try_from(*child).is_ok_and(|c| c < splits)
                } else {
                    usize::try_from(!*child).is_ok_and(|l| l < leaves)
                };
                if !ok {
                    return Err("child index out of range".into());
                }
            }
        }
        Ok(t)
    }

    #[must_use]
    pub fn features(&self) -> usize {
        self.features
    }

    #[must_use]
    pub fn trees(&self) -> usize {
        self.trees.len()
    }

    /// The raw sum of the trees for one row of `features()` values.
    #[must_use]
    pub fn raw(&self, row: &[f64]) -> f64 {
        let mut sum = 0.0;
        for t in &self.trees {
            sum += t.leaf(row);
        }
        sum
    }

    /// The prediction the CLI's `predict` writes: the sum of the trees through the objective.
    #[must_use]
    pub fn predict(&self, row: &[f64]) -> f64 {
        let raw = self.raw(row);
        match self.output {
            Output::Identity => raw,
            Output::Sigmoid(s) => 1.0 / (1.0 + (-s * raw).exp()),
        }
    }

    /// Scores `rows.len() / features()` rows laid out row after row.
    pub fn predict_page(&self, rows: &[f64], out: &mut Vec<f64>) {
        out.clear();
        for r in rows.chunks_exact(self.features) {
            out.push(self.predict(r));
        }
    }
}

impl Tree {
    fn leaf(&self, row: &[f64]) -> f64 {
        if self.split_feature.is_empty() {
            return self.leaf_value.first().copied().unwrap_or(0.0);
        }
        let mut node = 0usize;
        loop {
            let (Some(&f), Some(&thr), Some(&d)) = (
                self.split_feature.get(node),
                self.threshold.get(node),
                self.decision_type.get(node),
            ) else {
                return 0.0;
            };
            let mut x = row.get(f).copied().unwrap_or(f64::NAN);
            let missing = (d >> MISSING_SHIFT) & 3;
            if x.is_nan() && missing != MISSING_NAN {
                x = 0.0;
            }
            let goes_default = (missing == MISSING_ZERO && x.abs() <= ZERO_THRESHOLD)
                || (missing == MISSING_NAN && x.is_nan());
            let left = if goes_default {
                d & DEFAULT_LEFT != 0
            } else {
                x <= thr
            };
            let next = if left {
                self.left.get(node)
            } else {
                self.right.get(node)
            };
            match next {
                Some(&c) if c >= 0 => node = usize::try_from(c).unwrap_or(0),
                Some(&c) => {
                    let leaf = usize::try_from(!c).unwrap_or(0);
                    return self.leaf_value.get(leaf).copied().unwrap_or(0.0);
                }
                None => return 0.0,
            }
        }
    }
}
