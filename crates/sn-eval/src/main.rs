//! sn-eval run --dataset kuairec|vklsvd|own --data <dir> --out <dir> [--seed N] [--threads N]
//!             [--candidate <name> --candidate-scores <csv>]
//! sn-eval export-features --out <dir> --t-val-ms N --t-test-ms N [--url-env NAME]
//! sn-eval vectors --data <dir> --out <dir> [--factors N] [--reg X] [--iterations N] [--seed N] [--threads N]
//! sn-eval gate --candidate <ranker> --metrics <metrics.json> [--metrics <metrics.json> ...]
//! sn-eval synth --out <dir> [--seed N]
//!
//! Exit codes: 0 done (gate: passed), 1 the gate failed, 2 a usage or input error.

use std::path::PathBuf;
use std::process::ExitCode;

use sn_eval::{data, features, gate, ials, run, synth, vectors};

const USAGE: &str = "usage:
  sn-eval run --dataset kuairec|vklsvd|own --data <dir> --out <dir> [--seed N] [--threads N]
              [--candidate <name> --candidate-scores <csv with viewer_id,post_id,score>]
  sn-eval export-features --out <dir> --t-val-ms N --t-test-ms N [--url-env NAME]
  sn-eval vectors --data <dir> --out <dir> [--factors N] [--reg X] [--iterations N] [--seed N] [--threads N]
  sn-eval gate --candidate <ranker> --metrics <metrics.json> [--metrics <metrics.json> ...]
  sn-eval synth --out <dir> [--seed N]";

/// Users and items of `sn-eval synth`: about 12,000 rows, a few seconds in a release build.
const SYNTH_USERS: usize = 150;
const SYNTH_ITEMS: usize = 200;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("sn-eval: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The values of each `--flag value` pair, in order.
fn flags(args: &[String]) -> Result<Vec<(&str, &str)>, String> {
    args.chunks(2)
        .map(|pair| match pair {
            [k, v] if k.starts_with("--") => Ok((k.as_str(), v.as_str())),
            _ => Err(format!("expected --flag value pairs, got {pair:?}")),
        })
        .collect()
}

fn one<'a>(f: &[(&str, &'a str)], name: &str) -> Option<&'a str> {
    f.iter().rev().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

fn need<'a>(f: &[(&str, &'a str)], name: &str) -> Result<&'a str, String> {
    one(f, name).ok_or_else(|| format!("{name} is required"))
}

fn number<T: std::str::FromStr>(f: &[(&str, &str)], name: &str, default: T) -> Result<T, String> {
    one(f, name).map_or(Ok(default), |v| {
        v.parse()
            .map_err(|_| format!("{name} {v:?} is not a number"))
    })
}

fn dispatch(args: &[String]) -> Result<ExitCode, String> {
    let (cmd, rest) = args.split_first().ok_or("no command")?;
    let f = flags(rest)?;
    let known: &[&str] = match cmd.as_str() {
        "run" => &[
            "--dataset",
            "--data",
            "--out",
            "--seed",
            "--threads",
            "--candidate",
            "--candidate-scores",
        ],
        "export-features" => &["--out", "--t-val-ms", "--t-test-ms", "--url-env"],
        "vectors" => &[
            "--data",
            "--out",
            "--factors",
            "--reg",
            "--iterations",
            "--seed",
            "--threads",
        ],
        "gate" => &["--candidate", "--metrics"],
        "synth" => &["--out", "--seed"],
        other => return Err(format!("unknown command {other:?}")),
    };
    if let Some((k, _)) = f.iter().find(|(k, _)| !known.contains(k)) {
        return Err(format!("{cmd} takes no {k}"));
    }
    match cmd.as_str() {
        "run" => {
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            let candidate = match (one(&f, "--candidate"), one(&f, "--candidate-scores")) {
                (None, None) => None,
                (Some(name), Some(file)) => {
                    let path = PathBuf::from(file);
                    let scores = data::load_scores(&path)?;
                    Some(run::Candidate {
                        name: name.to_string(),
                        score: Box::new(move |user, item| scores.get(&(user, item)).copied()),
                        file: Some(path),
                    })
                }
                _ => return Err("--candidate and --candidate-scores come together".into()),
            };
            let a = run::RunArgs {
                dataset: need(&f, "--dataset")?.to_string(),
                data: PathBuf::from(need(&f, "--data")?),
                out: PathBuf::from(need(&f, "--out")?),
                seed: number(&f, "--seed", 42)?,
                threads: number(&f, "--threads", threads)?,
                grid: run::design_grid(),
                resamples: run::RESAMPLES,
                candidate,
            };
            run::run(&a)?;
            println!(
                "wrote {} and README.md",
                a.out.join("metrics.json").display()
            );
            Ok(ExitCode::SUCCESS)
        }
        "gate" => {
            let candidate = need(&f, "--candidate")?;
            let files: Vec<&str> = f
                .iter()
                .filter(|(k, _)| *k == "--metrics")
                .map(|(_, v)| *v)
                .collect();
            if files.is_empty() {
                return Err("--metrics is required".into());
            }
            let mut pass = true;
            for file in files {
                let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                let m = serde_json::from_str(&text).map_err(|e| format!("{file}: {e}"))?;
                let v = gate::check(&m, file, candidate)?;
                v.lines.iter().for_each(|l| println!("{l}"));
                pass &= v.pass;
            }
            println!("{}", if pass { "gate passed" } else { "gate failed" });
            Ok(if pass {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        "export-features" => {
            let cuts = features::Cuts {
                t_val_ms: need(&f, "--t-val-ms")?
                    .parse()
                    .map_err(|_| "--t-val-ms is not a number".to_string())?,
                t_test_ms: need(&f, "--t-test-ms")?
                    .parse()
                    .map_err(|_| "--t-test-ms is not a number".to_string())?,
            };
            let out = PathBuf::from(need(&f, "--out")?);
            // The connection string stays in the environment: a command line is visible to
            // every process on the machine.
            let var = one(&f, "--url-env").unwrap_or("SN_EXPORT_DATABASE_URL");
            let url = std::env::var(var)
                .map_err(|_| format!("the environment variable {var} is not set"))?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let stats = rt.block_on(async {
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&url)
                    .await
                    .map_err(|e| format!("connecting to the database named by {var}: {e}"))?;
                features::export_files(&pool, &out, cuts).await
            })?;
            println!(
                "wrote train.csv, valid.csv and test.csv to {}",
                out.display()
            );
            println!("{stats:#?}");
            Ok(ExitCode::SUCCESS)
        }
        "vectors" => {
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            let p = ials::Params {
                factors: number(&f, "--factors", 64)?,
                reg: number(&f, "--reg", 0.1)?,
                alpha: run::ALPHA,
                iterations: number(&f, "--iterations", run::ITERATIONS)?,
                seed: number(&f, "--seed", 42)?,
                threads: number(&f, "--threads", threads)?,
            };
            let lines = vectors::train_dataset(
                "own",
                &PathBuf::from(need(&f, "--data")?),
                &PathBuf::from(need(&f, "--out")?),
                &p,
            )?;
            lines.iter().for_each(|l| println!("{l}"));
            Ok(ExitCode::SUCCESS)
        }
        _ => {
            let out = PathBuf::from(need(&f, "--out")?);
            synth::generate(&out, SYNTH_USERS, SYNTH_ITEMS, number(&f, "--seed", 42)?)?;
            println!("wrote {}", out.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}
