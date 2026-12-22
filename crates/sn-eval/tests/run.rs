//! The run end to end on generated data, and the gate as a process with its exit codes.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sn_eval::run::{RunArgs, run};
use sn_eval::synth;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-eval")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn args(data: &Path, out: PathBuf) -> RunArgs {
    RunArgs {
        dataset: "kuairec".into(),
        data: data.to_path_buf(),
        out,
        seed: 42,
        threads: 2,
        // A small grid keeps the debug build quick; the binary uses the grid of DESIGN 4.8.3.
        grid: vec![(4, 0.1), (8, 1.0)],
        resamples: 200,
        candidate: None,
    }
}

#[test]
fn two_runs_write_the_same_bytes() {
    let root = scratch("same-bytes");
    let data = root.join("data");
    synth::generate(&data, 40, 60, 7).unwrap();
    let a = run(&args(&data, root.join("a-synthetic"))).unwrap();
    run(&args(&data, root.join("b-synthetic"))).unwrap();
    for file in ["metrics.json", "README.md"] {
        let x = fs::read(root.join("a-synthetic").join(file)).unwrap();
        let y = fs::read(root.join("b-synthetic").join(file)).unwrap();
        assert!(x == y, "{file} differs between two runs");
    }
    // Generated data is labelled in both files.
    assert!(
        a["synthetic"]
            .as_str()
            .unwrap()
            .contains("sn-eval synth --seed 7")
    );
    let readme = fs::read_to_string(root.join("a-synthetic/README.md")).unwrap();
    assert!(
        readme.lines().next().unwrap().contains("SYNTHETIC"),
        "{readme}"
    );
    let part = &a["parts"]["small_matrix"];
    for w in ["validation", "test"] {
        for r in ["popularity", "recency", "ranked-0", "ials"] {
            let iv = &part[w]["rankers"][r]["ndcg@10"];
            let (lo, mean, hi) = (
                iv["lo"].as_f64().unwrap(),
                iv["mean"].as_f64().unwrap(),
                iv["hi"].as_f64().unwrap(),
            );
            assert!(lo <= mean && mean <= hi, "{w} {r} {iv}");
        }
    }
    assert_eq!(part["ials_grid"].as_array().unwrap().len(), 2);
    // A file hash lets a later run check it read the same bytes.
    assert_eq!(
        a["files"]["small_matrix.csv"]["sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
}

#[test]
fn generated_data_needs_a_synthetic_folder() {
    let root = scratch("needs-synthetic");
    let data = root.join("data");
    synth::generate(&data, 20, 30, 1).unwrap();
    let err = run(&args(&data, root.join("2026-12-13-eval-kuairec")))
        .err()
        .unwrap();
    assert!(err.contains("synthetic"), "{err}");
    assert!(!root.join("2026-12-13-eval-kuairec").exists());
}

fn gate(files: &[&Path], candidate: &str) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sn-eval"));
    cmd.args(["gate", "--candidate", candidate]);
    for f in files {
        cmd.arg("--metrics").arg(f);
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn metrics_file(dir: &Path, name: &str, cand: (f64, f64), synthetic: bool) -> PathBuf {
    let iv = |lo: f64, hi: f64| serde_json::json!({ "ndcg@10": { "mean": (lo + hi) / 2.0, "lo": lo, "hi": hi } });
    let m = serde_json::json!({
        "synthetic": if synthetic { serde_json::json!("generated") } else { serde_json::Value::Null },
        "parts": { "small_matrix": { "test": { "rankers": {
            "popularity": iv(0.20, 0.25),
            "ials": iv(0.28, 0.30),
            "stage-2": iv(cand.0, cand.1),
        } } } }
    });
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, m.to_string()).unwrap();
    path
}

#[test]
fn gate_exit_codes() {
    let dir = scratch("gate");
    let above = metrics_file(&dir, "above.json", (0.31, 0.40), false);
    let overlap = metrics_file(&dir, "overlap.json", (0.29, 0.40), false);
    let synthetic = metrics_file(&dir, "synthetic.json", (0.31, 0.40), true);

    let (code, out) = gate(&[&above], "stage-2");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("gate passed"));
    // Every file must pass: public datasets and our own logs together (DESIGN 4.8.4).
    let (code, out) = gate(&[&above, &overlap], "stage-2");
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("FAIL") && out.contains("ials"), "{out}");
    assert_eq!(gate(&[&synthetic], "stage-2").0, 1);
    assert_eq!(gate(&[&above], "ials").0, 2, "a baseline is no candidate");
    assert_eq!(gate(&[&above], "missing").0, 2);
    assert_eq!(gate(&[], "stage-2").0, 2);
}
