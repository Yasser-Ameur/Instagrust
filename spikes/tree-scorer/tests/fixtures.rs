//! Parity of our evaluator with the LightGBM CLI on the committed fixtures, and the guards that
//! keep the fixtures reproducible. Synthetic data: nothing here says anything about ranking
//! quality.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code"
)]

use tree_scorer::{model::Model, read_predictions, read_rows, synth};

fn fixture(path: &str) -> String {
    std::fs::read_to_string(format!("{}/fixtures/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn max_diff(model: &Model, rows: &[f64], want: &[f64]) -> (f64, usize) {
    let mut got = Vec::new();
    model.predict_page(rows, &mut got);
    assert_eq!(got.len(), want.len());
    let mut max = 0.0f64;
    let mut over = 0;
    for (g, w) in got.iter().zip(want) {
        let d = (g - w).abs();
        max = max.max(d);
        over += usize::from(d > 1e-6);
    }
    (max, over)
}

fn load(dir: &str) -> (Model, Vec<f64>, Vec<f64>) {
    let model = Model::parse(&fixture(&format!("{dir}model.txt"))).unwrap();
    let rows = read_rows(&fixture(&format!("{dir}rows.tsv")), false).unwrap();
    let want = read_predictions(&fixture(&format!("{dir}predictions.txt"))).unwrap();
    (model, rows, want)
}

#[test]
fn matches_the_cli_on_10000_rows() {
    let (model, rows, want) = load("");
    assert_eq!(want.len(), 10_000);
    assert_eq!(max_diff(&model, &rows, &want), (0.0, 0));
}

#[test]
fn matches_the_cli_on_rows_with_missing_values() {
    let (model, rows, want) = load("nan/");
    assert!(rows.iter().any(|x| x.is_nan()));
    assert_eq!(want.len(), 1_000);
    assert_eq!(max_diff(&model, &rows, &want), (0.0, 0));
}

#[test]
fn a_changed_model_is_caught_by_the_parity_check() {
    // Mutation check: the parity test bites. One threshold of the first tree moved.
    let (_, rows, want) = load("");
    let text = fixture("model.txt");
    let start = text.find("threshold=").unwrap();
    let end = start + text[start..].find('\n').unwrap();
    let line = &text[start..end];
    let first = line["threshold=".len()..].split(' ').next().unwrap();
    let moved = format!("{}", first.parse::<f64>().unwrap() + 1.0);
    let mutated = text.replacen(first, &moved, 1);
    assert_ne!(mutated, text);
    let (max, over) = max_diff(&Model::parse(&mutated).unwrap(), &rows, &want);
    assert!(max > 1e-3 && over > 0, "max {max} over {over}");
}

#[test]
fn the_fixtures_come_from_their_seeds() {
    assert_eq!(
        synth::dataset(8002, 10_000, false, false),
        fixture("rows.tsv")
    );
    assert_eq!(
        synth::dataset(8004, 1_000, false, true),
        fixture("nan/rows.tsv")
    );
}

#[test]
fn a_model_it_cannot_score_does_not_load() {
    let text = fixture("model.txt");
    let categorical = text.replacen("num_cat=0", "num_cat=1", 1);
    assert!(
        Model::parse(&categorical)
            .unwrap_err()
            .contains("categorical")
    );
    let other = text.replacen("objective=binary sigmoid:1", "objective=lambdarank", 1);
    assert!(Model::parse(&other).unwrap_err().contains("not supported"));
    assert!(Model::parse("").is_err());
}
