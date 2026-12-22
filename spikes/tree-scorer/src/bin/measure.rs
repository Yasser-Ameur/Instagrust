//! `measure --model F --rows F --expected F --label NAME [--candidates N] [--pages N]`
//!
//! Parity of each scorer with the CLI's predictions and the time to score one page of candidates.
//! Synthetic data: no number printed says anything about ranking quality.
use std::process::ExitCode;
use std::time::Instant;

use tree_scorer::{model::Model, read_predictions, read_rows};

const TOLERANCE: f64 = 1e-6;

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn parity(label: &str, got: &[f64], want: &[f64]) {
    let mut max = 0.0f64;
    let mut over = 0usize;
    for (g, w) in got.iter().zip(want) {
        let d = (g - w).abs();
        max = max.max(d);
        if d > TOLERANCE {
            over += 1;
        }
    }
    println!(
        "{label} parity rows={} max_abs_diff={max:e} over_{TOLERANCE:e}={over}",
        got.len().min(want.len())
    );
}

fn quantiles(label: &str, mut micros: Vec<f64>) {
    micros.sort_by(f64::total_cmp);
    let at = |q: f64| {
        let i = ((micros.len() as f64 * q).ceil() as usize).clamp(1, micros.len()) - 1;
        micros.get(i).copied().unwrap_or(f64::NAN)
    };
    println!(
        "{label} page_time_us median={:.1} p99={:.1} min={:.1} max={:.1} pages={}",
        at(0.5),
        at(0.99),
        at(0.0),
        micros.last().copied().unwrap_or(f64::NAN),
        micros.len()
    );
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let need = |n: &str| arg(&args, n).ok_or_else(|| format!("missing {n}"));
    let model_path = need("--model")?;
    let text = std::fs::read_to_string(model_path).map_err(|e| format!("{model_path}: {e}"))?;
    let rows = read_rows(
        &std::fs::read_to_string(need("--rows")?).map_err(|e| e.to_string())?,
        false,
    )?;
    let want = read_predictions(
        &std::fs::read_to_string(need("--expected")?).map_err(|e| e.to_string())?,
    )?;
    let candidates: usize = arg(&args, "--candidates")
        .map_or(Ok(300), str::parse)
        .map_err(|_| "bad --candidates")?;
    let pages: usize = arg(&args, "--pages")
        .map_or(Ok(20_000), str::parse)
        .map_err(|_| "bad --pages")?;
    let label = need("--label")?;

    let own = Model::parse(&text)?;
    let f = own.features();
    if rows.len() / f != want.len() {
        return Err(format!(
            "{} rows but {} predictions",
            rows.len() / f,
            want.len()
        ));
    }
    println!("set={label} model_trees={} features={f}", own.trees());

    let mut got = Vec::new();
    own.predict_page(&rows, &mut got);
    parity("own", &got, &want);

    #[cfg(feature = "binding")]
    let binding = {
        let b = tree_scorer::binding::Binding::load(model_path)?;
        let g = b.predict_page(&rows, i32::try_from(f).map_err(|e| e.to_string())?)?;
        parity("lightgbm3", &g, &want);
        b
    };

    // One page = `candidates` consecutive rows, the window moving along the held out rows.
    let n = rows.len() / f;
    if n < candidates {
        return Err("fewer rows than candidates".into());
    }
    let windows = n - candidates + 1;
    let page = |k: usize| {
        let start = (k * 7919) % windows;
        rows.get(start * f..(start + candidates) * f).unwrap_or(&[])
    };
    let mut out = Vec::with_capacity(candidates);
    let mut sink = 0.0f64;
    for k in 0..200 {
        own.predict_page(page(k), &mut out);
        sink += out.first().copied().unwrap_or(0.0);
    }
    let mut times = Vec::with_capacity(pages);
    for k in 0..pages {
        let p = page(k);
        let t = Instant::now();
        own.predict_page(p, &mut out);
        times.push(t.elapsed().as_secs_f64() * 1e6);
        sink += out.first().copied().unwrap_or(0.0);
    }
    quantiles(&format!("own candidates={candidates}"), times);

    #[cfg(feature = "binding")]
    {
        let fi = i32::try_from(f).map_err(|e| e.to_string())?;
        for k in 0..200 {
            sink += binding
                .predict_page(page(k), fi)?
                .first()
                .copied()
                .unwrap_or(0.0);
        }
        let mut times = Vec::with_capacity(pages);
        for k in 0..pages {
            let p = page(k);
            let t = Instant::now();
            let g = binding.predict_page(p, fi)?;
            times.push(t.elapsed().as_secs_f64() * 1e6);
            sink += g.first().copied().unwrap_or(0.0);
        }
        quantiles(&format!("lightgbm3 candidates={candidates}"), times);
    }
    // Keeps the optimiser from dropping the scoring.
    println!("checksum={sink:.6}");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("measure: {e}");
            ExitCode::FAILURE
        }
    }
}
