//! Parity of our evaluator with the LightGBM 4.7.0 command line tool, on the fixtures of
//! `tests/fixtures/lightgbm-4.7.0` (see its README for how the tool made them): 255 rows for each
//! of three models. The last tests read the 10,000 row set and the NaN set
//! (`spikes/tree-scorer/fixtures`, ADR-60), made by the same tool; the evaluator does not share
//! any code with that spike.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use sn_rank::{LightGbmModel, Objective, Scorer};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/lightgbm-4.7.0")
        .join(name)
}

fn text(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap()
}

/// The rows of `eval.csv`: a label column the tool ignores, then the features, `nan` for missing.
fn rows() -> Vec<Vec<f32>> {
    rows_of("eval.csv")
}

fn rows_of(file: &str) -> Vec<Vec<f32>> {
    text(file)
        .lines()
        .map(|l| {
            l.split(',')
                .skip(1)
                .map(|v| v.parse::<f32>().unwrap())
                .collect()
        })
        .collect()
}

fn numbers(name: &str) -> Vec<f64> {
    text(name)
        .lines()
        .map(|l| l.trim().parse::<f64>().unwrap())
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

fn check(name: &str, objective: Objective) {
    let model = LightGbmModel::load(&fixture(&format!("{name}.model.txt"))).unwrap();
    assert_eq!(model.objective(), objective, "{name}");
    assert_eq!(model.n_trees(), 25);
    assert_eq!(model.n_features(), 6);
    let rows = rows();
    let (out, raw) = (
        numbers(&format!("{name}.out.txt")),
        numbers(&format!("{name}.raw.txt")),
    );
    assert_eq!(rows.len(), 255);
    assert_eq!((out.len(), raw.len()), (255, 255));
    let mut worst = 0.0f64;
    for (i, row) in rows.iter().enumerate() {
        let (r, p) = (model.predict_raw(row), model.predict(row));
        assert!(close(r, raw[i]), "{name} row {i} raw {r} vs {}", raw[i]);
        assert!(close(p, out[i]), "{name} row {i} out {p} vs {}", out[i]);
        worst = worst.max((p - out[i]).abs()).max((r - raw[i]).abs());
    }
    assert!(worst <= 1e-6, "{name}: worst difference {worst}");
}

#[test]
fn the_binary_model_matches_the_tool() {
    check("binary", Objective::Sigmoid(1.0));
}

#[test]
fn the_zero_as_missing_model_matches_the_tool() {
    check("zeromiss", Objective::Sigmoid(1.0));
}

#[test]
fn the_regression_model_without_missing_handling_matches_the_tool() {
    check("regress", Objective::Identity);
}

#[test]
fn the_fixtures_do_exercise_every_missing_type() {
    let kinds = |name: &str| -> Vec<u8> {
        text(&format!("{name}.model.txt"))
            .lines()
            .filter_map(|l| l.strip_prefix("decision_type="))
            .flat_map(|l| {
                l.split(' ')
                    .map(|v| v.parse::<u8>().unwrap() >> 2 & 3)
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    assert!(kinds("binary").contains(&2), "NaN nodes");
    assert!(kinds("zeromiss").contains(&1), "zero nodes");
    assert!(kinds("regress").iter().all(|k| *k == 0), "none nodes only");
    // both defaults appear
    let defaults = text("binary.model.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("decision_type="))
        .flat_map(|l| {
            l.split(' ')
                .map(|v| v.parse::<u8>().unwrap() & 2)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert!(defaults.contains(&0) && defaults.contains(&2));
}

/// The edge fixtures (README, `make_edge_fixtures.py`): rows whose values are the f32 of 1e-35
/// and of minus 1e-35, their f32 neighbours, both zeros, subnormals, NaN, the largest values and
/// the f32 neighbours of every threshold of the model, scored by the tool with
/// `precise_float_parser=true`. Returns the largest absolute difference over raw and output.
fn edge_check(name: &str, objective: Objective) -> f64 {
    edge_check_model(name, name, objective)
}

/// The same rows against the model file `file` (`<name>` or `<name>_exact`, whose thresholds are f32
/// values, so the rows hold exactly a threshold and `<=` against `<` shows).
fn edge_check_model(name: &str, file: &str, objective: Objective) -> f64 {
    let model = LightGbmModel::load(&fixture(&format!("{file}.model.txt"))).unwrap();
    assert_eq!(model.objective(), objective, "{name}");
    assert_eq!(model.n_features(), 6);
    let rows = rows_of(&format!("{name}.eval.csv"));
    let (out, raw) = (
        numbers(&format!("{file}.out.txt")),
        numbers(&format!("{file}.raw.txt")),
    );
    assert_eq!((out.len(), raw.len()), (rows.len(), rows.len()), "{name}");
    assert!(rows.len() >= 300, "{name}: {} rows", rows.len());
    let mut worst = 0.0f64;
    let mut wrong = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let (r, p) = (model.predict_raw(row), model.predict(row));
        let diff = (r - raw[i]).abs().max((p - out[i]).abs());
        if diff > 1e-9 {
            wrong.push((i, row.clone(), r, raw[i]));
        }
        worst = worst.max(diff);
    }
    assert!(
        wrong.is_empty(),
        "{name}: {} rows differ from the tool, first {:?}, worst {worst}",
        wrong.len(),
        wrong.first()
    );
    println!(
        "{name}: {} rows, max absolute difference {worst:e}",
        rows.len()
    );
    worst
}

#[test]
fn the_nan_as_missing_model_matches_the_tool_on_the_edge_rows() {
    edge_check("edge_nan", Objective::Sigmoid(1.0));
}

#[test]
fn the_zero_as_missing_model_matches_the_tool_on_the_edge_rows() {
    edge_check("edge_zero", Objective::Sigmoid(1.0));
}

#[test]
fn the_model_without_missing_handling_matches_the_tool_on_the_edge_rows() {
    edge_check("edge_none", Objective::Identity);
}

#[test]
fn a_model_with_inf_thresholds_loads_and_matches_the_tool() {
    let has_inf = text("bigvals.model.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("threshold="))
        .any(|l| l.split(' ').any(|v| v == "inf"));
    assert!(has_inf, "the tool wrote no inf threshold into bigvals");
    let rows = rows_of("bigvals.eval.csv").concat();
    assert!(rows.contains(&f32::INFINITY));
    assert!(rows.iter().any(|v| v.abs() > 3.0e38 && v.is_finite()));
    edge_check("bigvals", Objective::Identity);
}

#[test]
fn rows_at_exact_thresholds_match_the_tool_whatever_the_missing_type() {
    edge_check_model("edge_nan", "edge_nan_exact", Objective::Sigmoid(1.0));
    edge_check_model("edge_zero", "edge_zero_exact", Objective::Sigmoid(1.0));
    edge_check_model("edge_none", "edge_none_exact", Objective::Identity);
}

#[test]
fn the_edge_rows_hold_every_value_the_brief_names() {
    let z = 1e-35f32;
    let up = f32::from_bits(z.to_bits() + 1);
    let down = f32::from_bits(z.to_bits() - 1);
    for name in ["edge_nan", "edge_zero", "edge_none"] {
        let values: Vec<f32> = rows_of(&format!("{name}.eval.csv")).concat();
        let has = |v: f32| values.iter().any(|x| x.to_bits() == v.to_bits());
        for v in [
            z, -z, up, down, -up, -down, 0.0, -0.0, 1.0e-40, -1.0e-40, 1.4e-45,
        ] {
            assert!(has(v), "{name} holds no {v:e}");
        }
        assert!(values.iter().any(|v| v.is_nan()), "{name} holds no NaN");
        // the f32 on each side of every threshold the model has
        let text = text(&format!("{name}.model.txt"));
        let model_thresholds: Vec<f64> = text
            .lines()
            .filter_map(|l| l.strip_prefix("threshold="))
            .flat_map(|l| {
                l.split(' ')
                    .map(|v| v.parse::<f64>().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(model_thresholds.len() > 100, "{name}");
        for t in model_thresholds {
            let t0 = t as f32;
            let (lo, hi) = (next(t0, false), next(t0, true));
            assert!(
                has(t0) && has(lo) && has(hi),
                "{name}: no neighbours of {t:e}"
            );
        }
    }
}

/// The f32 above (`up`) or below the value.
fn next(v: f32, up: bool) -> f32 {
    let bits = v.to_bits();
    if v == 0.0 {
        let tiny = f32::from_bits(1);
        return if up { tiny } else { -tiny };
    }
    let away = (v > 0.0) == up;
    f32::from_bits(if away { bits + 1 } else { bits - 1 })
}

fn spike(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../spikes/tree-scorer/fixtures")
        .join(name)
}

/// Rows of a tab separated file with one header line and 13 features, `NaN` for missing.
fn spike_rows(name: &str) -> Vec<Vec<f32>> {
    let text = std::fs::read_to_string(spike(name)).unwrap();
    text.lines()
        .skip(1)
        .map(|l| l.split('\t').map(|v| v.parse::<f32>().unwrap()).collect())
        .collect()
}

fn spike_parity(dir: &str, rows: usize, trees: usize) {
    let model = LightGbmModel::load(&spike(&format!("{dir}model.txt"))).unwrap();
    assert_eq!((model.n_trees(), model.n_features()), (trees, 13));
    assert_eq!(model.objective(), Objective::Sigmoid(1.0));
    let rows_in = spike_rows(&format!("{dir}rows.tsv"));
    let want: Vec<f64> = std::fs::read_to_string(spike(&format!("{dir}predictions.txt")))
        .unwrap()
        .lines()
        .map(|l| l.trim().parse().unwrap())
        .collect();
    assert_eq!((rows_in.len(), want.len()), (rows, rows));
    let worst = rows_in
        .iter()
        .zip(&want)
        .map(|(r, w)| (model.predict(r) - w).abs())
        .fold(0.0f64, f64::max);
    assert!(
        worst <= 1e-6,
        "{dir}: worst difference {worst} over {rows} rows"
    );
}

#[test]
fn ten_thousand_rows_of_the_spike_match_the_tool() {
    spike_parity("", 10_000, 100);
}

#[test]
fn the_nan_set_of_the_spike_matches_the_tool() {
    let rows = spike_rows("nan/rows.tsv");
    assert!(
        rows.iter().any(|r| r.iter().any(|v| v.is_nan())),
        "the set holds NaN"
    );
    spike_parity("nan/", 1_000, 40);
}
