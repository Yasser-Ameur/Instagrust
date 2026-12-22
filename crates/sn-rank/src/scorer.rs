//! The scorer trait and our own evaluator of the LightGBM text model (DESIGN 4.8.5).
//!
//! Written against the fields `Tree::ToString` and `GBDT::SaveModelToString` of LightGBM 4.7.0
//! write: in a tree, `split_feature`, `threshold`, `decision_type`, `left_child`, `right_child`
//! for the `num_leaves - 1` internal nodes and `leaf_value` for the leaves. A child that is not
//! negative is an internal node, a negative one is the leaf `!child`. `decision_type` holds the
//! categorical flag in bit 0, the default direction for a missing value in bit 1 (set is left)
//! and the missing type in bits 2 and 3 (0 none, 1 zero, 2 NaN).

use crate::RankError;

/// The largest model file `load` reads, 16 MiB. The model of the spike is 0.4 MiB.
pub const MAX_MODEL_BYTES: u64 = 16 * 1024 * 1024;

/// The longest line `parse` reads, 4 MiB: a threshold list of the largest tree LightGBM builds
/// (131072 leaves) is about 3 MiB.
pub const MAX_MODEL_LINE_BYTES: usize = 4 * 1024 * 1024;

pub trait Scorer: Send + Sync {
    fn n_features(&self) -> usize;
    fn predict(&self, row: &[f32]) -> f64;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Objective {
    Identity,
    Sigmoid(f64),
}

impl Objective {
    fn apply(self, raw: f64) -> f64 {
        match self {
            Objective::Identity => raw,
            Objective::Sigmoid(s) => 1.0 / (1.0 + (-s * raw).exp()),
        }
    }
}

/// LightGBM's `kZeroThreshold`, `1e-35f` held in a double: a value this close to zero is zero.
const ZERO_THRESHOLD: f64 = 1e-35f32 as f64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missing {
    None,
    Zero,
    Nan,
}

#[derive(Debug)]
struct Node {
    feature: usize,
    threshold: f64,
    left: i64,
    right: i64,
    default_left: bool,
    missing: Missing,
}

#[derive(Debug)]
struct Tree {
    nodes: Vec<Node>,
    leaves: Vec<f64>,
}

impl Tree {
    fn predict(&self, row: &[f32]) -> f64 {
        let mut at = 0usize;
        if self.nodes.is_empty() {
            return self.leaves.first().copied().unwrap_or(0.0);
        }
        // a validated tree reaches a leaf in at most `nodes.len()` steps
        for _ in 0..=self.nodes.len() {
            let Some(n) = self.nodes.get(at) else {
                return 0.0;
            };
            let mut v = f64::from(row.get(n.feature).copied().unwrap_or(f32::NAN));
            // the predictor copies a row into its buffer before any tree runs and keeps only
            // the values above `kZeroThreshold` in size (NaN too), so the rest read as 0
            if v.abs() <= ZERO_THRESHOLD {
                v = 0.0;
            }
            if v.is_nan() && n.missing != Missing::Nan {
                v = 0.0;
            }
            let missing = (n.missing == Missing::Zero && v.abs() <= ZERO_THRESHOLD)
                || (n.missing == Missing::Nan && v.is_nan());
            let go_left = if missing {
                n.default_left
            } else {
                v <= n.threshold
            };
            let child = if go_left { n.left } else { n.right };
            match usize::try_from(child) {
                Ok(next) => at = next,
                Err(_) => {
                    return self
                        .leaves
                        .get(usize::try_from(!child).unwrap_or(usize::MAX))
                        .copied()
                        .unwrap_or(0.0);
                }
            }
        }
        0.0
    }
}

/// Our own evaluator of the LightGBM text model: the sum of the trees, then the objective's
/// output transform. Categorical splits, linear trees, `average_output` and more than one tree
/// per iteration are refused when the text is read. A row shorter than the model's feature
/// count reads the missing features as NaN; the ranker checks the length before it calls.
#[derive(Debug)]
pub struct LightGbmModel {
    n_features: usize,
    objective: Objective,
    trees: Vec<Tree>,
}

fn bad(text: impl Into<String>) -> RankError {
    RankError::Model(text.into())
}

/// How much of a bad line an error text quotes.
const QUOTE_CHARS: usize = 120;

/// The first `QUOTE_CHARS` characters of a line from the file, so an error text stays short
/// whatever the file held.
fn clip(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(QUOTE_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn objective_of(text: &str) -> Result<Objective, RankError> {
    let mut words = text.split_whitespace();
    let name = words.next().unwrap_or("");
    let rest: Vec<&str> = words.collect();
    let refuse = || {
        bad(format!(
            "objective \"{}\" is not supported: stage 2 scores regression and binary only (ADR-60)",
            clip(text)
        ))
    };
    match (name, rest.as_slice()) {
        ("regression", []) => Ok(Objective::Identity),
        ("binary", []) => Ok(Objective::Sigmoid(1.0)),
        ("binary", [s]) => {
            let s = s
                .strip_prefix("sigmoid:")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0);
            s.map(Objective::Sigmoid).ok_or_else(refuse)
        }
        _ => Err(refuse()),
    }
}

/// The `key=value` lines of one block.
struct Block<'a> {
    lines: Vec<(&'a str, &'a str)>,
}

impl<'a> Block<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.lines.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
    fn need(&self, key: &str, what: &str) -> Result<&'a str, RankError> {
        self.get(key)
            .ok_or_else(|| bad(format!("{what} has no {key}")))
    }
}

/// The numbers of one list, refused as soon as there are more than `limit` of them, so a list
/// is never held longer than the tree it belongs to.
fn numbers<T: std::str::FromStr>(
    text: &str,
    key: &str,
    what: &str,
    limit: usize,
) -> Result<Vec<T>, RankError> {
    let mut out = Vec::new();
    for w in text.split_whitespace() {
        if out.len() >= limit {
            return Err(bad(format!("{what}: more than {limit} entries in {key}")));
        }
        out.push(
            w.parse::<T>()
                .map_err(|_| bad(format!("{what}: \"{}\" in {key} is not a number", clip(w))))?,
        );
    }
    Ok(out)
}

fn finite(text: &str, key: &str, what: &str, limit: usize) -> Result<Vec<f64>, RankError> {
    let v: Vec<f64> = numbers(text, key, what, limit)?;
    match v.iter().find(|x| !x.is_finite()) {
        Some(x) => Err(bad(format!("{what}: {x} in {key} is not finite"))),
        None => Ok(v),
    }
}

/// A threshold is a number or an infinity: the tool writes `inf` when a bin boundary overflows
/// the float it is computed in, and a value is compared with it as it is. NaN is refused.
fn thresholds(text: &str, what: &str, limit: usize) -> Result<Vec<f64>, RankError> {
    let v: Vec<f64> = numbers(text, "threshold", what, limit)?;
    match v.iter().find(|x| x.is_nan()) {
        Some(_) => Err(bad(format!("{what}: NaN in threshold is not a threshold"))),
        None => Ok(v),
    }
}

fn parse_tree(block: &Block<'_>, n_features: usize, what: &str) -> Result<Tree, RankError> {
    let leaves_n: usize = block
        .need("num_leaves", what)?
        .trim()
        .parse()
        .map_err(|_| bad(format!("{what}: num_leaves is not a count")))?;
    if leaves_n == 0 {
        return Err(bad(format!("{what}: num_leaves is 0")));
    }
    if block
        .get("num_cat")
        .map(str::trim)
        .is_some_and(|c| c != "0")
    {
        return Err(bad(format!("{what}: categorical splits are not supported")));
    }
    if block
        .get("is_linear")
        .map(str::trim)
        .is_some_and(|c| c != "0")
    {
        return Err(bad(format!("{what}: linear trees are not supported")));
    }
    let leaves = finite(
        block.need("leaf_value", what)?,
        "leaf_value",
        what,
        leaves_n,
    )?;
    if leaves.len() != leaves_n {
        return Err(bad(format!(
            "{what}: {} leaf values for {leaves_n} leaves",
            leaves.len()
        )));
    }
    let inner = leaves_n - 1;
    if inner == 0 {
        return Ok(Tree {
            nodes: Vec::new(),
            leaves,
        });
    }
    let features: Vec<i64> = numbers(
        block.need("split_feature", what)?,
        "split_feature",
        what,
        inner,
    )?;
    let thresholds = thresholds(block.need("threshold", what)?, what, inner)?;
    let kinds: Vec<i64> = numbers(
        block.need("decision_type", what)?,
        "decision_type",
        what,
        inner,
    )?;
    let lefts: Vec<i64> = numbers(block.need("left_child", what)?, "left_child", what, inner)?;
    let rights: Vec<i64> = numbers(block.need("right_child", what)?, "right_child", what, inner)?;
    for (key, len) in [
        ("split_feature", features.len()),
        ("threshold", thresholds.len()),
        ("decision_type", kinds.len()),
        ("left_child", lefts.len()),
        ("right_child", rights.len()),
    ] {
        if len != inner {
            return Err(bad(format!(
                "{what}: {len} entries in {key} for {inner} internal nodes"
            )));
        }
    }
    let mut nodes = Vec::with_capacity(inner);
    for i in 0..inner {
        let (Some(&f), Some(&t), Some(&k), Some(&l), Some(&r)) = (
            features.get(i),
            thresholds.get(i),
            kinds.get(i),
            lefts.get(i),
            rights.get(i),
        ) else {
            return Err(bad(format!("{what}: node {i} is incomplete")));
        };
        if k & 1 != 0 {
            return Err(bad(format!(
                "{what}: node {i} is a categorical split, which is not supported"
            )));
        }
        let missing = match (k >> 2) & 3 {
            0 => Missing::None,
            1 => Missing::Zero,
            2 => Missing::Nan,
            _ => return Err(bad(format!("{what}: node {i} has missing type 3"))),
        };
        if !(0..16).contains(&k) {
            return Err(bad(format!(
                "{what}: node {i} has decision_type {k} with bits the format does not define"
            )));
        }
        let feature = usize::try_from(f)
            .ok()
            .filter(|f| *f < n_features)
            .ok_or_else(|| {
                bad(format!(
                    "{what}: node {i} splits on feature {f} of {n_features}"
                ))
            })?;
        nodes.push(Node {
            feature,
            threshold: t,
            left: l,
            right: r,
            default_left: k & 2 != 0,
            missing,
        });
    }
    check_shape(&nodes, leaves_n, what)?;
    Ok(Tree { nodes, leaves })
}

/// Every internal node and every leaf is reached from the root exactly once: no loop, no node
/// shared by two parents, no leaf left out, no child out of range.
fn check_shape(nodes: &[Node], leaves: usize, what: &str) -> Result<(), RankError> {
    let mut seen_node = vec![false; nodes.len()];
    let mut seen_leaf = vec![false; leaves];
    if let Some(s) = seen_node.first_mut() {
        *s = true;
    }
    let mut stack = vec![0usize];
    while let Some(i) = stack.pop() {
        let Some(n) = nodes.get(i) else { continue };
        for child in [n.left, n.right] {
            let (seen, at) = match usize::try_from(child) {
                Ok(c) => (seen_node.get_mut(c), c),
                Err(_) => {
                    let leaf = usize::try_from(!child).unwrap_or(usize::MAX);
                    (seen_leaf.get_mut(leaf), leaf)
                }
            };
            match seen {
                None => {
                    return Err(bad(format!(
                        "{what}: node {i} has the child {child}, which is out of range"
                    )));
                }
                Some(s) if *s => {
                    return Err(bad(format!("{what}: the tree reaches {child} twice")));
                }
                Some(s) => *s = true,
            }
            if child >= 0 {
                stack.push(at);
            }
        }
    }
    if seen_node.iter().chain(seen_leaf.iter()).any(|s| !*s) {
        return Err(bad(format!("{what}: the tree leaves a node or a leaf out")));
    }
    Ok(())
}

impl LightGbmModel {
    pub fn parse(text: &str) -> Result<LightGbmModel, RankError> {
        let mut lines = text.lines().map(str::trim_end);
        if lines.next().map(str::trim) != Some("tree") {
            return Err(bad("the text does not start with the line \"tree\""));
        }
        let mut header = Block { lines: Vec::new() };
        let mut blocks: Vec<Block<'_>> = Vec::new();
        let mut ended = false;
        let mut in_tree = false;
        for line in lines {
            if line.len() > MAX_MODEL_LINE_BYTES {
                return Err(bad(format!(
                    "a line of {} bytes is over the limit of {MAX_MODEL_LINE_BYTES} bytes",
                    line.len()
                )));
            }
            if line == "end of trees" {
                ended = true;
                break;
            }
            if line.is_empty() {
                in_tree = false;
                continue;
            }
            if line.starts_with("Tree=") {
                let n = blocks.len();
                if line.get(5..) != Some(n.to_string().as_str()) {
                    return Err(bad(format!(
                        "\"{}\" where Tree={n} was expected",
                        clip(line)
                    )));
                }
                blocks.push(Block { lines: Vec::new() });
                in_tree = true;
                continue;
            }
            let target = if in_tree {
                blocks.last_mut()
            } else {
                Some(&mut header)
            };
            let Some(target) = target else { continue };
            match line.split_once('=') {
                Some((k, v)) => target.lines.push((k, v)),
                None if !in_tree && line == "average_output" => {
                    return Err(bad("average_output (a random forest) is not supported"));
                }
                None => {
                    return Err(bad(format!("the line \"{}\" is not key=value", clip(line))));
                }
            }
        }
        if !ended {
            return Err(bad("the text ends before the line \"end of trees\""));
        }
        let count = |key: &str| -> Result<i64, RankError> {
            header
                .need(key, "the header")?
                .trim()
                .parse::<i64>()
                .map_err(|_| bad(format!("{key} is not a number")))
        };
        if count("num_class")? != 1 {
            return Err(bad("num_class other than 1 (multiclass) is not supported"));
        }
        if header
            .get("num_tree_per_iteration")
            .map(str::trim)
            .is_some_and(|v| v != "1")
        {
            return Err(bad("num_tree_per_iteration other than 1 is not supported"));
        }
        let max_idx = count("max_feature_idx")?;
        let n_features = usize::try_from(max_idx)
            .ok()
            .and_then(|m| m.checked_add(1))
            .ok_or_else(|| bad("max_feature_idx is negative"))?;
        let objective = objective_of(header.need("objective", "the header")?.trim())?;
        if blocks.is_empty() {
            return Err(bad("the model holds no tree"));
        }
        let trees = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| parse_tree(b, n_features, &format!("tree {i}")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(LightGbmModel {
            n_features,
            objective,
            trees,
        })
    }

    pub fn load(path: &std::path::Path) -> Result<LightGbmModel, RankError> {
        use std::io::Read;
        let io = |e: std::io::Error| RankError::Io(format!("{}: {e}", path.display()));
        let over = |len: u64| {
            bad(format!(
                "the model file is {len} bytes or more, over the limit of {MAX_MODEL_BYTES} bytes"
            ))
        };
        let file = std::fs::File::open(path).map_err(io)?;
        let len = file.metadata().map_err(io)?.len();
        if len > MAX_MODEL_BYTES {
            return Err(over(len));
        }
        // the size said above can be out of date: read one byte past the limit and no more
        let mut text = String::new();
        file.take(MAX_MODEL_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(io)?;
        if text.len() as u64 > MAX_MODEL_BYTES {
            return Err(over(text.len() as u64));
        }
        LightGbmModel::parse(&text)
    }

    /// The sum of the trees, before the objective's transform.
    pub fn predict_raw(&self, row: &[f32]) -> f64 {
        self.trees.iter().map(|t| t.predict(row)).sum()
    }

    pub fn objective(&self) -> Objective {
        self.objective
    }

    pub fn n_trees(&self) -> usize {
        self.trees.len()
    }
}

impl Scorer for LightGbmModel {
    fn n_features(&self) -> usize {
        self.n_features
    }
    fn predict(&self, row: &[f32]) -> f64 {
        self.objective.apply(self.predict_raw(row))
    }
}
