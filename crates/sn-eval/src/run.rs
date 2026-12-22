//! `sn-eval run`: the protocol of DESIGN 4.8.3 on every part of a dataset, written to
//! `metrics.json` and `README.md` in the output folder.
//!
//! For each part: the global time split; on the validation window, every iALS setting of the grid
//! is fitted on train and the one with the highest mean NDCG@10 is kept (the first in grid order
//! on a tie); on the test window, every ranker is fitted on train plus validation and scored.
//! Both windows report every ranker, each metric with its bootstrap interval.

use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::data::{self, Part};
use crate::eval::{Cases, UserMetrics, cases, evaluate, positive_pairs};
use crate::ials::{self, Model, Params};
use crate::metrics::bootstrap;
use crate::rankers::{popularity, ranked0, recency};
use crate::report;
use crate::split::{Window, global_time_split, window};

/// The rankers every run reports, in this order.
pub const RANKERS: [&str; 4] = ["popularity", "recency", "ranked-0", "ials"];
pub const ALPHA: f64 = 10.0;
pub const ITERATIONS: usize = 15;
pub const RESAMPLES: usize = 1000;

/// The iALS grid of DESIGN 4.8.3: factors in {32, 64, 128} by regularisation in {0.01, 0.1, 1}.
pub fn design_grid() -> Vec<(usize, f64)> {
    [32, 64, 128]
        .into_iter()
        .flat_map(|f| [0.01, 0.1, 1.0].map(|r| (f, r)))
        .collect()
}

/// A learned ranker joined to the run as one more ranker (DESIGN 4.8.4, 4.8.5). Its scores are
/// looked up by the ids the files hold, `score(user_id, item_id)`; a pair it has no score for
/// counts as unscored and ranks last. It is evaluated on the test window only, and must have been
/// fitted on rows before the test window starts: the caller owns that, and the export of
/// features is cut at the split times for it.
pub struct Candidate {
    pub name: String,
    pub score: Box<dyn Fn(i64, i64) -> Option<f64> + Send + Sync>,
    /// The file the scores came from, hashed into `metrics.json` with the data files.
    pub file: Option<PathBuf>,
}

pub struct RunArgs {
    pub dataset: String,
    pub data: PathBuf,
    pub out: PathBuf,
    pub seed: u64,
    pub threads: usize,
    pub grid: Vec<(usize, f64)>,
    pub resamples: usize,
    pub candidate: Option<Candidate>,
}

/// Runs the protocol and writes the two files; returns what `metrics.json` holds.
pub fn run(a: &RunArgs) -> Result<Value, String> {
    if let Some(c) = &a.candidate
        && RANKERS.contains(&c.name.as_str())
    {
        return Err(format!(
            "{:?} is the name of a baseline, not of a candidate",
            c.name
        ));
    }
    let ds = data::load(&a.dataset, &a.data)?;
    let out_name = a
        .out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if ds.synthetic.is_some() && !out_name.contains("synthetic") {
        return Err(format!(
            "{} holds generated data ({}); write its results to a folder whose name says synthetic",
            a.data.display(),
            data::SYNTHETIC_MARKER
        ));
    }
    let mut files = Map::new();
    for f in ds
        .files
        .iter()
        .chain(a.candidate.iter().filter_map(|c| c.file.as_ref()))
    {
        let (sha256, bytes) = report::sha256_file(f)?;
        let name = f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        files.insert(name, json!({ "sha256": sha256, "bytes": bytes }));
    }
    let mut parts = Map::new();
    for p in &ds.parts {
        parts.insert(
            p.name.clone(),
            part(p, a).map_err(|e| format!("{}: {e}", p.name))?,
        );
    }
    let metrics = json!({
        "schema": 1,
        "dataset": ds.name,
        "synthetic": ds.synthetic,
        "commit": report::commit(),
        "machine": report::machine(),
        "candidate": a.candidate.as_ref().map(|c| c.name.as_str()),
        "seed": a.seed,
        "bootstrap_resamples": a.resamples,
        "ials": {
            "alpha": ALPHA,
            "iterations": ITERATIONS,
            "grid": a.grid.iter().map(|(f, r)| json!({ "factors": f, "reg": r })).collect::<Vec<_>>(),
        },
        "files": files,
        "parts": parts,
    });
    let command = format!(
        "cargo run -p sn-eval --release -- run --dataset {} --data {} --out <this folder> --seed {}",
        a.dataset,
        a.data.display(),
        a.seed
    );
    let at = |e: std::io::Error| format!("{}: {e}", a.out.display());
    fs::create_dir_all(&a.out).map_err(at)?;
    let text = serde_json::to_string_pretty(&metrics).map_err(|e| e.to_string())? + "\n";
    fs::write(a.out.join("metrics.json"), text).map_err(at)?;
    fs::write(a.out.join("README.md"), report::readme(&metrics, &command)).map_err(at)?;
    Ok(metrics)
}

fn part(p: &Part, a: &RunArgs) -> Result<Value, String> {
    let s = global_time_split(&p.interactions)
        .ok_or("too few interactions, or too few distinct times, for a validation window")?;
    let val = window(&p.interactions, s.t_val, Some(s.t_test));
    let test = window(&p.interactions, s.t_test, None);
    let params = |(factors, reg): (usize, f64)| Params {
        factors,
        reg,
        alpha: ALPHA,
        iterations: ITERATIONS,
        seed: a.seed,
        threads: a.threads,
    };

    let val_cases = cases(&val, p.candidates, p.users, p.items);
    if val_cases.users.is_empty() {
        return Err("no user has a positive candidate in the validation window".into());
    }
    let val_pairs = positive_pairs(val.history);
    let mut grid = Vec::new();
    let mut best: Option<((usize, f64), f64, Model)> = None;
    for &setting in &a.grid {
        let model = ials::fit(p.users, p.items, &val_pairs, &params(setting));
        let ndcg = mean(&evaluate(&val_cases, &|u, i| model.score(u, i)).ndcg10);
        grid.push(json!({ "factors": setting.0, "reg": setting.1, "ndcg@10": ndcg }));
        if best.as_ref().is_none_or(|b| ndcg > b.1) {
            best = Some((setting, ndcg, model));
        }
    }
    let (chosen, _, val_model) = best.ok_or("the iALS grid is empty")?;
    let validation = report_window(&val, &val_cases, p, &val_model, a);

    let test_cases = cases(&test, p.candidates, p.users, p.items);
    if test_cases.users.is_empty() {
        return Err("no user has a positive candidate in the test window".into());
    }
    let test_model = ials::fit(
        p.users,
        p.items,
        &positive_pairs(test.history),
        &params(chosen),
    );
    let mut test_report = report_window(&test, &test_cases, p, &test_model, a);
    if let Some(c) = &a.candidate {
        let unscored = std::sync::atomic::AtomicU64::new(0);
        let m = evaluate(&test_cases, &|u, i| {
            let ids = p.user_ids.get(u as usize).zip(p.item_ids.get(i as usize));
            match ids.and_then(|(&user, &item)| (c.score)(user, item)) {
                Some(s) if s.is_finite() => s,
                _ => {
                    unscored.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    f64::NEG_INFINITY
                }
            }
        });
        if let Some(rankers) = test_report
            .get_mut("rankers")
            .and_then(Value::as_object_mut)
        {
            rankers.insert(
                c.name.clone(),
                json!({
                    "ndcg@10": interval(&m.ndcg10, a),
                    "recall@50": interval(&m.recall50, a),
                    "auc": interval(&m.auc, a),
                }),
            );
        }
        if let Some(t) = test_report.as_object_mut() {
            t.insert(
                "candidate_unscored".into(),
                json!(unscored.load(std::sync::atomic::Ordering::Relaxed)),
            );
        }
    }

    Ok(json!({
        "interactions": p.interactions.len(),
        "first_ms": p.interactions.first().map(|i| i.ts_ms),
        "last_ms": p.interactions.last().map(|i| i.ts_ms),
        "dropped_rows": p.dropped_rows,
        "users": p.users,
        "items": p.items,
        "t_val_ms": s.t_val,
        "t_test_ms": s.t_test,
        "ials_grid": grid,
        "ials_chosen": { "factors": chosen.0, "reg": chosen.1 },
        "validation": validation,
        "test": test_report,
    }))
}

fn report_window(w: &Window, c: &Cases, p: &Part, model: &Model, a: &RunArgs) -> Value {
    let pop = popularity(w.history, p.items);
    let rec = recency(w.history, p.items, w.start);
    let r0 = ranked0(w.history, p.items, w.start);
    let item = |s: &[f64], i: u32| s.get(i as usize).copied().unwrap_or(0.0);
    let results: [UserMetrics; 4] = [
        evaluate(c, &|_, i| item(&pop, i)),
        evaluate(c, &|_, i| item(&rec, i)),
        evaluate(c, &|_, i| item(&r0, i)),
        evaluate(c, &|u, i| model.score(u, i)),
    ];
    let mut rankers = Map::new();
    for (name, m) in RANKERS.iter().zip(&results) {
        rankers.insert(
            name.to_string(),
            json!({
                "ndcg@10": interval(&m.ndcg10, a),
                "recall@50": interval(&m.recall50, a),
                "auc": interval(&m.auc, a),
            }),
        );
    }
    json!({
        "start_ms": w.start,
        "history_interactions": w.history.len(),
        "window_interactions": w.events.len(),
        "users": c.users.len(),
        "auc_users": results.first().map_or(0, |m| m.auc.len()),
        "history_items": c.history_items.len(),
        "rankers": rankers,
    })
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

fn interval(values: &[f64], a: &RunArgs) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let iv = bootstrap(values, a.resamples, a.seed);
    json!({ "mean": iv.mean, "lo": iv.lo, "hi": iv.hi })
}
