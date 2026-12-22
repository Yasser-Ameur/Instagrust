//! Our evaluator of the LightGBM text model, against models written by hand whose outputs are
//! worked out here (DESIGN 4.8.5). Parity with the real command line tool is `lightgbm_parity.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use proptest::prelude::*;
use sn_rank::{LightGbmModel, MAX_MODEL_BYTES, MAX_MODEL_LINE_BYTES, Objective, RankError, Scorer};
use std::time::{Duration, Instant};

/// A model file: header, the given trees, the footer. `trees` are the bodies after `Tree=N`.
fn model(objective: &str, max_feature_idx: usize, trees: &[&str]) -> String {
    let mut s = format!(
        "tree\nversion=v4\nnum_class=1\nnum_tree_per_iteration=1\nlabel_index=0\nmax_feature_idx={max_feature_idx}\nobjective={objective}\nfeature_names={}\nfeature_infos={}\ntree_sizes={}\n\n",
        (0..=max_feature_idx)
            .map(|i| format!("f{i}"))
            .collect::<Vec<_>>()
            .join(" "),
        (0..=max_feature_idx)
            .map(|_| "[0:10]")
            .collect::<Vec<_>>()
            .join(" "),
        trees
            .iter()
            .map(|t| t.len().to_string())
            .collect::<Vec<_>>()
            .join(" "),
    );
    for (i, t) in trees.iter().enumerate() {
        s.push_str(&format!("Tree={i}\n{t}\n\n"));
    }
    s.push_str("end of trees\n\nfeature_importances:\nf0=1\n\nparameters:\n[boosting: gbdt]\nend of parameters\n\npandas_categorical:null\n");
    s
}

/// One split on `feature`: left leaf value `l`, right leaf value `r`.
fn stump(feature: usize, threshold: &str, decision_type: u8, l: &str, r: &str) -> String {
    format!(
        "num_leaves=2\nnum_cat=0\nsplit_feature={feature}\nsplit_gain=1\nthreshold={threshold}\ndecision_type={decision_type}\nleft_child=-1\nright_child=-2\nleaf_value={l} {r}\nleaf_weight=1 1\nleaf_count=1 1\ninternal_value=0\ninternal_weight=2\ninternal_count=2\nis_linear=0\nshrinkage=1\n"
    )
}

fn parse(text: &str) -> LightGbmModel {
    LightGbmModel::parse(text).unwrap()
}

#[test]
fn a_stump_sends_a_value_left_when_it_is_at_or_below_the_threshold() {
    let m = parse(&model("regression", 0, &[&stump(0, "5", 2, "1.5", "-2.5")]));
    assert_eq!(m.n_trees(), 1);
    assert_eq!(m.n_features(), 1);
    assert_eq!(m.objective(), Objective::Identity);
    assert_eq!(m.predict_raw(&[4.0]), 1.5);
    assert_eq!(m.predict_raw(&[5.0]), 1.5, "at the threshold goes left");
    assert_eq!(m.predict_raw(&[5.5]), -2.5);
    assert_eq!(m.predict(&[5.5]), -2.5, "the identity objective");
}

#[test]
fn a_threshold_of_plus_infinity_sends_every_value_that_is_not_missing_left() {
    // the tool writes `inf` when a bin boundary overflows; NaN is the missing type here
    let m = parse(&model("regression", 0, &[&stump(0, "inf", 10, "1", "2")]));
    for v in [f32::MIN, -1.0, 0.0, 1.0, f32::MAX, f32::INFINITY] {
        assert_eq!(m.predict_raw(&[v]), 1.0, "{v}");
    }
    assert_eq!(
        m.predict_raw(&[f32::NAN]),
        1.0,
        "NaN takes the default, left"
    );
    let right = parse(&model("regression", 0, &[&stump(0, "inf", 8, "1", "2")]));
    assert_eq!(
        right.predict_raw(&[f32::NAN]),
        2.0,
        "NaN takes the default, right"
    );
    assert_eq!(right.predict_raw(&[f32::MAX]), 1.0);
}

#[test]
fn a_threshold_of_minus_infinity_sends_every_finite_value_right() {
    let m = parse(&model("regression", 0, &[&stump(0, "-inf", 2, "1", "2")]));
    for v in [f32::MIN, -1.0, 0.0, f32::MAX] {
        assert_eq!(m.predict_raw(&[v]), 2.0, "{v}");
    }
    assert_eq!(m.predict_raw(&[f32::NEG_INFINITY]), 1.0, "equal goes left");
}

#[test]
fn infinity_is_refused_anywhere_else_and_nan_in_a_threshold_too() {
    let good = model("regression", 0, &[&stump(0, "5", 2, "1", "2")]);
    assert!(LightGbmModel::parse(&good.replace("threshold=5", "threshold=inf")).is_ok());
    assert!(LightGbmModel::parse(&good.replace("threshold=5", "threshold=-inf")).is_ok());
    assert!(LightGbmModel::parse(&good.replace("threshold=5", "threshold=nan")).is_err());
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=1 inf")).is_err());
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=-inf 2")).is_err());
}

#[test]
fn a_three_leaf_tree_walks_both_levels() {
    // node 0 splits f0 at 2: left is node 1 (f1 at 10), right is leaf 2
    let t = "num_leaves=3\nnum_cat=0\nsplit_feature=0 1\nsplit_gain=2 1\nthreshold=2 10\ndecision_type=2 2\nleft_child=1 -1\nright_child=-3 -2\nleaf_value=10 20 30\nleaf_weight=1 1 1\nleaf_count=1 1 1\ninternal_value=0 0\ninternal_weight=3 2\ninternal_count=3 2\nis_linear=0\nshrinkage=1\n";
    let m = parse(&model("regression", 1, &[t]));
    assert_eq!(m.predict_raw(&[1.0, 5.0]), 10.0);
    assert_eq!(m.predict_raw(&[1.0, 11.0]), 20.0);
    assert_eq!(m.predict_raw(&[3.0, 5.0]), 30.0);
    assert_eq!(m.predict_raw(&[3.0, 99.0]), 30.0);
    assert_eq!(m.predict_raw(&[2.0, 10.0]), 10.0);
}

#[test]
fn trees_are_summed_and_the_leaf_values_keep_their_sign() {
    let a = stump(0, "5", 2, "1", "2");
    let b = stump(0, "7", 2, "10", "20");
    let c = stump(1, "0.5", 2, "100", "200");
    let m = parse(&model("regression", 1, &[&a, &b, &c]));
    assert_eq!(m.predict_raw(&[4.0, 0.0]), 1.0 + 10.0 + 100.0);
    assert_eq!(m.predict_raw(&[6.0, 0.0]), 2.0 + 10.0 + 100.0);
    assert_eq!(m.predict_raw(&[8.0, 1.0]), 2.0 + 20.0 + 200.0);
}

#[test]
fn a_tree_of_one_leaf_adds_its_value() {
    let one = "num_leaves=1\nnum_cat=0\nsplit_feature=\nsplit_gain=\nthreshold=\ndecision_type=\nleft_child=\nright_child=\nleaf_value=0.25\nleaf_weight=\nleaf_count=\ninternal_value=\ninternal_weight=\ninternal_count=\nis_linear=0\nshrinkage=1\n";
    let m = parse(&model("regression", 0, &[one, &stump(0, "5", 2, "1", "2")]));
    assert_eq!(m.predict_raw(&[0.0]), 1.25);
    assert_eq!(m.predict_raw(&[9.0]), 2.25);
}

#[test]
fn a_nan_goes_the_default_way_when_the_node_knows_nan() {
    // decision_type bit 1 is default left, bits 2 and 3 the missing type: 2 NaN is 8, so 8 is right and 10 is left
    let right = parse(&model("regression", 0, &[&stump(0, "5", 8, "1", "2")]));
    let left = parse(&model("regression", 0, &[&stump(0, "5", 10, "1", "2")]));
    assert_eq!(right.predict_raw(&[f32::NAN]), 2.0);
    assert_eq!(left.predict_raw(&[f32::NAN]), 1.0);
    // a value that is present still obeys the threshold
    assert_eq!(right.predict_raw(&[1.0]), 1.0);
    assert_eq!(left.predict_raw(&[9.0]), 2.0);
    // zero is not missing for a NaN node
    assert_eq!(right.predict_raw(&[0.0]), 1.0);
}

#[test]
fn a_node_that_does_not_know_nan_reads_it_as_zero() {
    // missing type none (decision_type 0 or 2): NaN becomes 0.0, then the threshold decides
    let low = parse(&model("regression", 0, &[&stump(0, "5", 0, "1", "2")]));
    let high = parse(&model("regression", 0, &[&stump(0, "-1", 2, "1", "2")]));
    assert_eq!(low.predict_raw(&[f32::NAN]), 1.0, "0 <= 5 goes left");
    assert_eq!(
        high.predict_raw(&[f32::NAN]),
        2.0,
        "0 > -1 goes right, whatever the default"
    );
}

#[test]
fn a_zero_node_sends_zero_and_nan_the_default_way() {
    // missing type zero is 4: 4 is default right, 6 default left
    let right = parse(&model("regression", 0, &[&stump(0, "5", 4, "1", "2")]));
    let left = parse(&model("regression", 0, &[&stump(0, "5", 6, "1", "2")]));
    assert_eq!(right.predict_raw(&[0.0]), 2.0);
    assert_eq!(left.predict_raw(&[0.0]), 1.0);
    assert_eq!(
        right.predict_raw(&[f32::NAN]),
        2.0,
        "NaN reads as zero, then as missing"
    );
    assert_eq!(left.predict_raw(&[f32::NAN]), 1.0);
    assert_eq!(
        right.predict_raw(&[1.0e-36]),
        2.0,
        "within the zero threshold of 1e-35"
    );
    assert_eq!(
        right.predict_raw(&[3.0]),
        1.0,
        "a present value obeys the threshold"
    );
    assert_eq!(right.predict_raw(&[6.0]), 2.0);
}

#[test]
fn the_binary_objective_applies_the_sigmoid() {
    let t = stump(0, "5", 2, "0", "1.0986122886681098"); // 0 and ln 3
    let m = parse(&model("binary sigmoid:1", 0, &[&t]));
    assert_eq!(m.objective(), Objective::Sigmoid(1.0));
    assert_eq!(m.predict(&[1.0]), 0.5);
    assert!((m.predict(&[9.0]) - 0.75).abs() < 1e-15);
    assert_eq!(m.predict_raw(&[9.0]), 1.0986122886681098);
    let two = parse(&model(
        "binary sigmoid:2",
        0,
        &[&stump(0, "5", 2, "0", "1")],
    ));
    assert_eq!(two.objective(), Objective::Sigmoid(2.0));
    assert!((two.predict(&[9.0]) - 1.0 / (1.0 + (-2.0f64).exp())).abs() < 1e-15);
}

#[test]
fn objectives_beyond_binary_and_regression_are_refused_at_load() {
    // ADR-60: binary and regression only
    for objective in [
        "poisson",
        "cross_entropy",
        "xentropy",
        "regression_l1",
        "huber",
        "multiclass num_class:3",
        "lambdarank",
    ] {
        let m = refused(&model(objective, 0, &[&stump(0, "5", 2, "0", "2")]));
        assert!(m.contains("objective"), "{objective}: {m}");
    }
}

#[test]
fn a_model_text_with_windows_line_ends_reads_the_same() {
    let text = model("regression", 0, &[&stump(0, "5", 2, "1.5", "-2.5")]);
    let m = parse(&text.replace('\n', "\r\n"));
    assert_eq!(m.predict_raw(&[9.0]), -2.5);
}

fn refused(text: &str) -> String {
    match LightGbmModel::parse(text) {
        Err(RankError::Model(m)) => m,
        Err(e) => panic!("wrong kind of error: {e}"),
        Ok(_) => panic!("the model was accepted"),
    }
}

#[test]
fn what_the_evaluator_cannot_do_is_refused_by_name() {
    let ok = stump(0, "5", 2, "1", "2");
    // categorical split: decision_type bit 0
    let cat = "num_leaves=2\nnum_cat=1\nsplit_feature=0\nsplit_gain=1\nthreshold=0\ndecision_type=1\nleft_child=-1\nright_child=-2\nleaf_value=1 2\nleaf_weight=1 1\nleaf_count=1 1\ninternal_value=0\ninternal_weight=2\ninternal_count=2\ncat_boundaries=0 1\ncat_threshold=3\nis_linear=0\nshrinkage=1\n";
    assert!(refused(&model("regression", 0, &[cat])).contains("categorical"));
    let linear = ok.replace("is_linear=0", "is_linear=1");
    assert!(refused(&model("regression", 0, &[&linear])).contains("linear"));
    assert!(refused(&model("multiclass num_class:3", 0, &[&ok])).contains("objective"));
    assert!(refused(&model("lambdarank", 0, &[&ok])).contains("objective"));
    assert!(refused(&model("regression sqrt", 0, &[&ok])).contains("objective"));
    let multi = model("regression", 0, &[&ok]).replace("num_class=1", "num_class=3");
    assert!(refused(&multi).contains("class"));
    let per_iter = model("regression", 0, &[&ok])
        .replace("num_tree_per_iteration=1", "num_tree_per_iteration=2");
    assert!(refused(&per_iter).contains("per_iteration"));
    let avg = model("regression", 0, &[&ok]).replace(
        "objective=regression",
        "average_output\nobjective=regression",
    );
    assert!(refused(&avg).contains("average_output"));
}

#[test]
fn a_file_that_is_not_a_whole_model_is_refused() {
    let ok = stump(0, "5", 2, "1", "2");
    let good = model("regression", 0, &[&ok]);
    assert!(LightGbmModel::parse(&good).is_ok());
    assert!(LightGbmModel::parse("").is_err());
    assert!(LightGbmModel::parse("not a model\n").is_err());
    let cut = good.split("end of trees").next().unwrap().to_string();
    assert!(refused(&cut).contains("end of trees"));
    assert!(refused(&model("regression", 0, &[])).contains("no tree"));
    // child out of range, a leaf index past the leaves, an internal node that points back up
    assert!(LightGbmModel::parse(&good.replace("left_child=-1", "left_child=4")).is_err());
    assert!(LightGbmModel::parse(&good.replace("right_child=-2", "right_child=-3")).is_err());
    let looped = "num_leaves=3\nnum_cat=0\nsplit_feature=0 0\nsplit_gain=1 1\nthreshold=1 2\ndecision_type=2 2\nleft_child=1 -1\nright_child=0 -2\nleaf_value=1 2 3\nleaf_weight=1 1 1\nleaf_count=1 1 1\ninternal_value=0 0\ninternal_weight=1 1\ninternal_count=1 1\nis_linear=0\nshrinkage=1\n";
    assert!(refused(&model("regression", 0, &[looped])).contains("tree"));
    // a leaf no node points to
    let orphan = "num_leaves=3\nnum_cat=0\nsplit_feature=0 0\nsplit_gain=1 1\nthreshold=1 2\ndecision_type=2 2\nleft_child=1 -1\nright_child=-2 -2\nleaf_value=1 2 3\nleaf_weight=1 1 1\nleaf_count=1 1 1\ninternal_value=0 0\ninternal_weight=1 1\ninternal_count=1 1\nis_linear=0\nshrinkage=1\n";
    assert!(LightGbmModel::parse(&model("regression", 0, &[orphan])).is_err());
    // arrays of the wrong length
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=1")).is_err());
    assert!(LightGbmModel::parse(&good.replace("split_feature=0", "split_feature=0 0")).is_err());
    // a split on a feature the model does not have
    assert!(LightGbmModel::parse(&good.replace("split_feature=0", "split_feature=1")).is_err());
    // numbers that are not numbers, or not finite
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=1 x")).is_err());
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=1 nan")).is_err());
    assert!(LightGbmModel::parse(&good.replace("leaf_value=1 2", "leaf_value=1 inf")).is_err());
    assert!(LightGbmModel::parse(&good.replace("threshold=5", "threshold=nan")).is_err());
    assert!(
        LightGbmModel::parse(&good.replace("max_feature_idx=0", "max_feature_idx=-1")).is_err()
    );
    assert!(LightGbmModel::parse(&good.replace("num_leaves=2", "num_leaves=0")).is_err());
    // a node with a decision type that has bits the format does not define
    assert!(LightGbmModel::parse(&good.replace("decision_type=2", "decision_type=14")).is_err());
}

#[test]
fn a_missing_model_file_is_an_io_error() {
    let p = std::env::temp_dir().join("sn-rank-no-such-model.txt");
    assert!(matches!(LightGbmModel::load(&p), Err(RankError::Io(_))));
}

/// A model file as big as `len` says, made without writing its content, in a folder of its own.
fn sparse_file(name: &str, len: u64) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sn-rank-caps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().set_len(len).unwrap();
    path
}

#[test]
fn a_model_file_over_the_size_cap_is_refused_before_it_is_read() {
    assert_eq!(MAX_MODEL_BYTES, 16 * 1024 * 1024);
    let path = sparse_file("over-cap.model.txt", MAX_MODEL_BYTES + 1);
    let started = Instant::now();
    let err = LightGbmModel::load(&path).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(matches!(err, RankError::Model(_)), "{err}");
    assert!(err.to_string().len() < 300, "{err}");
    assert!(
        err.to_string().contains("16777216"),
        "the text names the limit: {err}"
    );
    std::fs::remove_file(&path).unwrap();
    // a file at the cap is read, and refused for what it holds
    let path = sparse_file("at-cap.model.txt", MAX_MODEL_BYTES);
    let err = LightGbmModel::load(&path).unwrap_err();
    assert!(!err.to_string().contains("16777216"), "{err}");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_line_over_the_line_cap_is_refused_and_not_quoted() {
    let long = "x".repeat(MAX_MODEL_LINE_BYTES + 1);
    let text = format!("tree\nversion=v4\n{long}\n");
    let started = Instant::now();
    let err = LightGbmModel::parse(&text).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        err.to_string().len() < 300,
        "{} bytes",
        err.to_string().len()
    );
    // the same line as a value of a key in a tree
    let good = model("regression", 0, &[&stump(0, "5", 2, "1", "2")]);
    let text = good.replace("leaf_weight=1 1", &format!("leaf_weight={long}"));
    let err = LightGbmModel::parse(&text).unwrap_err();
    assert!(
        err.to_string().len() < 300,
        "{} bytes",
        err.to_string().len()
    );
}

#[test]
fn an_error_quotes_at_most_120_characters_of_a_bad_line() {
    let junk = "\u{e9}".repeat(5000);
    let text = format!("tree\nversion=v4\n{junk}\n");
    let msg = LightGbmModel::parse(&text).unwrap_err().to_string();
    assert!(
        msg.contains(&"\u{e9}".repeat(100)),
        "it still says what the line was"
    );
    assert!(
        !msg.contains(&"\u{e9}".repeat(121)),
        "{} chars",
        msg.chars().count()
    );
    assert!(msg.chars().count() < 250, "{} chars", msg.chars().count());
    // a Tree line out of order, an unknown objective and a word that is not a number
    let good = model("regression", 0, &[&stump(0, "5", 2, "1", "2")]);
    for bad in [
        good.replace("Tree=0", &format!("Tree={junk}")),
        good.replace("regression", &format!("regression {junk}")),
        good.replace("threshold=5", &format!("threshold={junk}")),
        good.replace("num_class=1", &format!("num_class={junk}")),
    ] {
        let msg = LightGbmModel::parse(&bad).unwrap_err().to_string();
        assert!(
            !msg.contains(&"\u{e9}".repeat(121)),
            "{} chars",
            msg.chars().count()
        );
    }
}

proptest! {
    /// Stumps that add a non negative step above their threshold make a model that never
    /// falls as the feature grows.
    #[test]
    fn a_monotone_model_never_falls(
        steps in proptest::collection::vec((0u32..100, 0u32..50), 1..12),
        x in 0u32..120,
        d in 0u32..40,
    ) {
        let trees: Vec<String> = steps
            .iter()
            .map(|(t, w)| stump(0, &t.to_string(), 2, "0", &format!("{}", f64::from(*w) / 8.0)))
            .collect();
        let refs: Vec<&str> = trees.iter().map(String::as_str).collect();
        let m = parse(&model("regression", 0, &refs));
        let (lo, hi) = (x as f32, (x + d) as f32);
        prop_assert!(m.predict_raw(&[lo]) <= m.predict_raw(&[hi]));
        // and it equals the sum worked out directly
        let direct: f64 = steps.iter().filter(|(t, _)| f64::from(lo) > f64::from(*t)).map(|(_, w)| f64::from(*w) / 8.0).sum();
        prop_assert_eq!(m.predict_raw(&[lo]), direct);
    }

    /// A missing value takes the node's default direction, for each missing type.
    #[test]
    fn a_missing_value_follows_the_default_direction(left in any::<bool>(), kind in 0usize..2, l in -50i32..50, r in -50i32..50) {
        // NaN type 2: 8 right, 10 left; zero type 1: 4 right, 6 left
        let dt = match (kind, left) { (0, false) => 8, (0, true) => 10, (_, false) => 4, (_, true) => 6 };
        let m = parse(&model("regression", 0, &[&stump(0, "3", dt, &l.to_string(), &r.to_string())]));
        let want = f64::from(if left { l } else { r });
        prop_assert_eq!(m.predict_raw(&[f32::NAN]), want);
    }

    /// Many trees sum, in any count.
    #[test]
    fn many_trees_sum(values in proptest::collection::vec((-1000i32..1000, -1000i32..1000), 1..200), go_right in any::<bool>()) {
        let trees: Vec<String> = values.iter().map(|(l, r)| stump(0, "0.5", 2, &format!("{}", f64::from(*l) / 16.0), &format!("{}", f64::from(*r) / 16.0))).collect();
        let refs: Vec<&str> = trees.iter().map(String::as_str).collect();
        let m = parse(&model("regression", 0, &refs));
        let want: f64 = values.iter().map(|(l, r)| f64::from(if go_right { *r } else { *l }) / 16.0).sum();
        let got = m.predict_raw(&[if go_right { 1.0 } else { 0.0 }]);
        prop_assert!((got - want).abs() < 1e-9, "{got} vs {want}");
        prop_assert_eq!(m.n_trees(), values.len());
    }
}
