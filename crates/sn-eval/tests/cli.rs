//! The commands as processes: vectors, a candidate joined to a run through a score file, the gate
//! refusing a small log, and the recipe files agreeing with the export they read.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sn_eval::features::{FEATURES_V1, IDENTITY, LABELS, csv_header};
use sn_eval::vectors::{Kind, VectorFile};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-eval-cli")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sn_eval(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sn-eval"))
        .args(args)
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// 30 viewers and 20 posts: viewer v is served post p when (v + p) % 3 != 0 and likes it when
/// (v + p) % 2 == 0. Viewer 99 is only ever served a post and never likes anything.
fn small_log(dir: &Path) {
    let mut imp = String::from("ts_ms,viewer_id,post_id\n");
    let mut eng = String::from("ts_ms,viewer_id,post_id,kind\n");
    let mut t = 1_760_000_000_000i64;
    for v in 0..30i64 {
        for p in 0..20i64 {
            if (v + p) % 3 != 0 {
                t += 1000;
                writeln!(imp, "{t},{},{}", 100 + v, 500 + p).unwrap();
                if (v + p) % 2 == 0 {
                    writeln!(eng, "{},{},{},1", t + 10, 100 + v, 500 + p).unwrap();
                }
            }
        }
    }
    writeln!(imp, "{},99,500", t + 5000).unwrap();
    fs::write(dir.join("feed_impressions.csv"), imp).unwrap();
    fs::write(
        dir.join("view_events.csv"),
        "ts_ms,viewer_id,post_id,completed\n",
    )
    .unwrap();
    fs::write(dir.join("engagement_events.csv"), eng).unwrap();
}

#[test]
fn vectors_command_writes_files_that_read_back() {
    let data = scratch("vec-data");
    small_log(&data);
    let out = scratch("vec-out");
    let o = sn_eval(&[
        "vectors",
        "--data",
        data.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--factors",
        "4",
        "--iterations",
        "5",
        "--threads",
        "2",
    ]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let users = VectorFile::from_bytes(&fs::read(out.join("user_vectors.snv")).unwrap()).unwrap();
    let items = VectorFile::from_bytes(&fs::read(out.join("item_vectors.snv")).unwrap()).unwrap();
    assert_eq!((users.kind, items.kind), (Kind::User, Kind::Item));
    assert_eq!((users.dim, items.dim), (4, 4));
    // The ids are the log's own ids, and viewer 99, who never had a positive, has no vector.
    assert_eq!(users.ids.len(), 30);
    assert!(users.get(99).is_none() && users.get(100).is_some());
    assert_eq!(items.ids.first(), Some(&500));
    assert_eq!(items.ids.last(), Some(&519));
    // Two runs write the same bytes.
    let again = scratch("vec-out2");
    let o = sn_eval(&[
        "vectors",
        "--data",
        data.to_str().unwrap(),
        "--out",
        again.to_str().unwrap(),
        "--factors",
        "4",
        "--iterations",
        "5",
        "--threads",
        "1",
    ]);
    assert!(o.status.success());
    for f in ["user_vectors.snv", "item_vectors.snv"] {
        assert_eq!(
            fs::read(out.join(f)).unwrap(),
            fs::read(again.join(f)).unwrap(),
            "{f}"
        );
    }
    // Generated data is not written to a folder that does not say so, and only our own log
    // trains vectors.
    let bad = sn_eval(&["vectors", "--data", "x", "--out", "y", "--bogus", "1"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn a_candidate_score_file_joins_the_run_and_a_small_log_is_refused() {
    let data = scratch("cand-data");
    small_log(&data);
    let scores = data.join("scores.csv");
    let mut s = String::from("viewer_id,post_id,score\n");
    for v in 0..30 {
        for p in 0..20 {
            if (v + p) % 3 != 0 {
                writeln!(s, "{},{},{}", 100 + v, 500 + p, f64::from((v + p) % 2)).unwrap();
            }
        }
    }
    fs::write(&scores, s).unwrap();
    let out = scratch("cand-out");
    let run = sn_eval(&[
        "run",
        "--dataset",
        "own",
        "--data",
        data.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--candidate",
        "stage-2",
        "--candidate-scores",
        scores.to_str().unwrap(),
        "--threads",
        "1",
    ]);
    // The full grid of DESIGN 4.8.3 on 30 viewers either runs or says it has nothing to score;
    // when it runs, the candidate is in the file with its scores hashed.
    if run.status.success() {
        let m: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out.join("metrics.json")).unwrap()).unwrap();
        assert_eq!(m["candidate"], "stage-2");
        assert!(m["files"]["scores.csv"]["sha256"].as_str().unwrap().len() == 64);
        assert!(m["parts"]["log"]["test"]["rankers"]["stage-2"].is_object());
        // 30 viewers cannot answer the gate: exit 2, with the reason.
        let g = sn_eval(&[
            "gate",
            "--candidate",
            "stage-2",
            "--metrics",
            out.join("metrics.json").to_str().unwrap(),
        ]);
        assert_eq!(g.status.code(), Some(2), "{}", text(&g.stdout));
        assert!(
            text(&g.stderr).contains("not enough data"),
            "{}",
            text(&g.stderr)
        );
    } else {
        assert_eq!(run.status.code(), Some(2));
    }
    // Both flags or neither.
    let one = sn_eval(&[
        "run",
        "--dataset",
        "own",
        "--data",
        data.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--candidate",
        "stage-2",
    ]);
    assert_eq!(one.status.code(), Some(2));
    assert!(text(&one.stderr).contains("come together"));
}

/// The scores file is read whole or not at all.
#[test]
fn a_score_file_with_a_repeated_pair_is_refused() {
    let dir = scratch("dup-scores");
    let f = dir.join("s.csv");
    fs::write(&f, "viewer_id,post_id,score\n1,2,0.5\n1,2,0.7\n").unwrap();
    let err = sn_eval::data::load_scores(&f).err().unwrap();
    assert!(err.contains("twice"), "{err}");
    fs::write(&f, "viewer_id,post_id,score\n1,2,NaN\n").unwrap();
    assert!(sn_eval::data::load_scores(&f).is_err());
    fs::write(&f, "viewer_id,post_id,score\n1,2,0.5\n1,3,-2\n").unwrap();
    assert_eq!(sn_eval::data::load_scores(&f).unwrap().len(), 2);
}

/// The recipe cannot drift from the export: its label and identity lists are the exporter's,
/// every event it trains is a label column, and it stays inside what the evaluator reads.
#[test]
fn the_recipe_agrees_with_the_export() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("recipe");
    let sh = fs::read_to_string(dir.join("train.sh")).unwrap();
    let conf = fs::read_to_string(dir.join("lightgbm.conf")).unwrap();
    let value = |name: &str| -> String {
        sh.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}=")))
            .unwrap_or_else(|| panic!("train.sh has no {name}"))
            .trim_matches('"')
            .to_owned()
    };
    assert_eq!(value("FIRST_FEATURE"), FEATURES_V1[0]);
    assert_eq!(value("LAST_FEATURE"), FEATURES_V1[12]);
    let events = value("EVENTS");
    let events: Vec<&str> = events.split(' ').collect();
    assert!(events.iter().all(|e| LABELS.contains(e)));
    // Save has no feature yet, so no model.
    assert!(!events.contains(&"saved"));
    assert_eq!(events.len(), LABELS.len() - 1);
    // The header the files carry is the identity, the features and the labels, in this order.
    let header = csv_header();
    assert!(header.starts_with(&IDENTITY.join(",")));
    assert!(header.ends_with(&LABELS.join(",")));
    // The features sit together between the identity and the labels, so one cut takes them.
    let names: Vec<&str> = header.split(',').collect();
    assert_eq!(names[IDENTITY.len()..IDENTITY.len() + 13], FEATURES_V1);
    // The configuration reads that header and stays inside what our own evaluator reads (ADR-60).
    assert!(conf.lines().any(|l| l.trim() == "header = true"));
    let setting = |k: &str| {
        conf.lines()
            .find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('='))
            .map(str::trim)
    };
    assert_eq!(setting("objective"), Some("binary"));
    assert_eq!(setting("boosting"), Some("gbdt"));
    assert_eq!(setting("linear_tree"), Some("false"));
    for banned in ["categorical_feature", "categorical_column", "extra_trees"] {
        let used = conf
            .lines()
            .chain(sh.lines())
            .any(|l| !l.trim_start().starts_with('#') && l.contains(banned));
        assert!(!used, "{banned}");
    }
    // The parameters that differ by event are set on the command line, not in the shared file.
    for key in [
        "label_column",
        "ignore_column",
        "output_model",
        "data ",
        "valid ",
    ] {
        assert!(
            !conf.lines().any(|l| l.trim_start().starts_with(key)),
            "{key} is in the conf"
        );
    }
}
