//! `Stage2::load` reads the files `crates/sn-eval/recipe/train.sh` writes, by the names it writes
//! them: `model_completed.txt`, `model_rewatch.txt`, `model_shared.txt`, `model_commented.txt`,
//! `model_fast_skip.txt` and `model_not_interested.txt`. The fixture is a model that recipe
//! trained on generated data (13 features), so this is the real hand-off from the exporter to the scorer.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sn_core::{RankConfig, ValueModelConfig};
use sn_feed::Stage2;
use sn_rank::{RankError, VectorSet};

const MODEL: &str = include_str!("fixtures/recipe_model.txt");

fn folder(name: &str, files: &[&str]) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("sn-feed-stage2-load-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch folder");
    for f in files {
        std::fs::write(dir.join(f), MODEL).expect("a model file");
    }
    // The two vector files the recipe writes beside the models: ranking has both or none.
    for name in ["user_vectors.snv", "item_vectors.snv"] {
        let mut set = VectorSet::new(2).expect("a vector set");
        set.push(sn_core::Id::from_i64(1), &[1.0, 0.0])
            .expect("a vector");
        std::fs::write(dir.join(name), set.to_bytes()).expect("a vector file");
    }
    dir
}

fn cfg(dir: &Path) -> RankConfig {
    RankConfig {
        enabled: true,
        model_dir: dir.to_string_lossy().into_owned(),
        budget_ms: 150,
        records_days: Some(14),
        value_model: Some(ValueModelConfig {
            completion: 5.0,
            rewatch: 3.0,
            share: 4.5,
            comment: 13.5,
            save: 0.0,
            fast_skip: -2.0,
            not_interested: -50.0,
        }),
    }
}

#[test]
fn the_files_the_training_recipe_writes_load() {
    let dir = folder(
        "recipe",
        &[
            "model_completed.txt",
            "model_rewatch.txt",
            "model_shared.txt",
            "model_commented.txt",
            "model_fast_skip.txt",
            "model_not_interested.txt",
        ],
    );
    let s2 = Stage2::load(&cfg(&dir)).expect("the recipe's file names load");
    assert!(
        s2.model_version().starts_with("ranked-"),
        "{}",
        s2.model_version()
    );
}

#[test]
fn a_missing_model_file_fails_the_load_whole() {
    let dir = folder("missing", &["model_completed.txt", "model_rewatch.txt"]);
    assert!(Stage2::load(&cfg(&dir)).is_err());
}

const FILES: [&str; 6] = [
    "model_completed.txt",
    "model_rewatch.txt",
    "model_shared.txt",
    "model_commented.txt",
    "model_fast_skip.txt",
    "model_not_interested.txt",
];

/// A file's modification time, `age` before now.
fn age_file(dir: &Path, name: &str, age: Duration) {
    let file = std::fs::File::options()
        .write(true)
        .open(dir.join(name))
        .expect("a model file");
    file.set_modified(SystemTime::now() - age)
        .expect("a modification time");
}

fn days(n: u64) -> Duration {
    Duration::from_secs(n * 86_400)
}

fn hours(n: u64) -> Duration {
    Duration::from_secs(n * 3_600)
}

/// Both sides of the boundary: files kept `records_days` less an hour load, and files kept
/// `records_days` and an hour are refused as too old, by the error that says so.
#[test]
fn model_files_older_than_the_declared_days_are_not_used() {
    let fresh = folder("age-fresh", &FILES);
    for f in FILES {
        age_file(&fresh, f, days(14) - hours(1));
    }
    Stage2::load(&cfg(&fresh)).expect("files a little under 14 days old load");

    let old = folder("age-old", &FILES);
    for f in FILES {
        age_file(&old, f, days(14) + hours(1));
    }
    let Err(err) = Stage2::load(&cfg(&old)) else {
        panic!("files a little over 14 days old were used");
    };
    assert!(matches!(err, RankError::Stale(_)), "{err}");
    let text = err.to_string();
    assert!(text.contains("14"), "the limit is named: {text}");
    // The age is in hours, so a file a few hours over the limit never reads as equal to it.
    assert!(
        text.contains("not younger than rank.records_days"),
        "{text}"
    );
    assert!(text.contains("hours old"), "{text}");
    assert!(!text.contains("days old and"), "{text}");
}

/// The oldest file decides: one file rebuilt lately does not keep a set in use that holds an old one.
#[test]
fn one_old_file_beside_fresh_ones_is_refused_at_load() {
    let dir = folder("age-oldest", &FILES);
    for f in FILES {
        age_file(&dir, f, days(2));
    }
    age_file(&dir, FILES[2], days(40));
    let Err(err) = Stage2::load(&cfg(&dir)) else {
        panic!("a set holding a file 40 days old was used");
    };
    assert!(matches!(err, RankError::Stale(_)), "{err}");
}

/// A file dated more than five minutes ahead has an age nobody can know, so it is refused by
/// name; one dated less than that ahead is clock drift and counts as dated now. Both edges, with
/// the clock held.
#[test]
fn a_file_dated_in_the_future_is_refused_by_name() {
    let now = SystemTime::now();
    let dir = folder("age-future", &FILES);
    let ahead = |by: Duration| {
        std::fs::File::options()
            .write(true)
            .open(dir.join(FILES[3]))
            .expect("a model file")
            .set_modified(now + by)
            .expect("a modification time");
    };
    let five = Duration::from_secs(300);
    ahead(five);
    Stage2::load_at(&cfg(&dir), now).expect("a file exactly five minutes ahead loads");
    ahead(five + Duration::from_secs(1));
    let Err(err) = Stage2::load_at(&cfg(&dir), now) else {
        panic!("a file dated five minutes and a second ahead was used");
    };
    assert!(err.to_string().contains(FILES[3]), "{err}");
    assert!(!matches!(err, RankError::Stale(_)), "{err}");
    ahead(Duration::from_secs(3 * 3_600));
    assert!(
        Stage2::load_at(&cfg(&dir), now).is_err(),
        "three hours ahead"
    );
}

/// A file dated a little ahead is treated as dated now: the model runs out a full limit after
/// `now`, not after the date on the file.
#[test]
fn a_file_dated_slightly_ahead_counts_as_dated_now() {
    let now = SystemTime::now();
    let dir = folder("age-ahead-now", &FILES);
    for f in FILES {
        std::fs::File::options()
            .write(true)
            .open(dir.join(f))
            .expect("a model file")
            .set_modified(now + Duration::from_secs(240))
            .expect("a modification time");
    }
    let s2 = Stage2::load_at(&cfg(&dir), now).expect("four minutes ahead loads");
    assert!(!s2.expired(now + days(14) - Duration::from_secs(1)));
    assert!(s2.expired(now + days(14)), "dated now, not four minutes on");
}

/// Models with no vector files are not a stage 2: the profile of the Reels needs both files, so
/// the load fails by saying which are missing, and it is not the stale error.
#[test]
fn models_without_the_vector_files_do_not_load() {
    let dir = folder("no-vectors", &FILES);
    for name in ["user_vectors.snv", "item_vectors.snv"] {
        std::fs::remove_file(dir.join(name)).expect("a scratch file");
    }
    let Err(err) = Stage2::load(&cfg(&dir)) else {
        panic!("models without vector files were used");
    };
    assert!(matches!(err, RankError::Config(_)), "{err}");
    let text = err.to_string();
    assert!(
        text.contains("user_vectors.snv") && text.contains("item_vectors.snv"),
        "{text}"
    );
    std::fs::write(dir.join("user_vectors.snv"), b"").expect("a scratch file");
    let Err(err) = Stage2::load(&cfg(&dir)) else {
        panic!("one vector file was enough");
    };
    assert!(!matches!(err, RankError::Stale(_)), "{err}");
}

/// With the clock held, a file exactly `records_days` old is on the stale side and one second
/// less is not.
#[test]
fn exactly_at_the_limit_is_stale() {
    let now = SystemTime::now();
    let dir = folder("age-exact", &FILES);
    let date = |at: SystemTime| {
        for f in FILES {
            std::fs::File::options()
                .write(true)
                .open(dir.join(f))
                .expect("a model file")
                .set_modified(at)
                .expect("a modification time");
        }
    };
    date(now - days(14) + Duration::from_secs(1));
    Stage2::load_at(&cfg(&dir), now).expect("one second under the limit loads");
    date(now - days(14));
    let Err(err) = Stage2::load_at(&cfg(&dir), now) else {
        panic!("files exactly at the limit were used");
    };
    assert!(matches!(err, RankError::Stale(_)), "{err}");
}

/// A loaded stage 2 knows when it runs out: its oldest file plus the limit, read against any
/// clock it is handed.
#[test]
fn a_loaded_stage_2_runs_out_with_the_clock() {
    let now = SystemTime::now();
    let dir = folder("age-expiry", &FILES);
    for f in FILES {
        age_file(&dir, f, days(3));
    }
    age_file(&dir, FILES[1], days(10));
    let s2 = Stage2::load_at(&cfg(&dir), now).expect("ten days old, limit 14");
    let left = days(4);
    assert!(!s2.expired(now));
    assert!(!s2.expired(now + left - Duration::from_secs(60)));
    assert!(s2.expired(now + left + Duration::from_secs(60)));
}

/// A missing file stays the error it was (the feed counts it as no model), even when the files
/// that are there are old.
#[test]
fn a_missing_file_is_still_a_missing_model_when_the_rest_is_old() {
    let dir = folder("age-missing", &FILES[..3]);
    for f in &FILES[..3] {
        age_file(&dir, f, days(40));
    }
    let Err(err) = Stage2::load(&cfg(&dir)) else {
        panic!("a set with files missing loaded");
    };
    assert!(!matches!(err, RankError::Stale(_)), "{err}");
}

#[test]
fn ranking_without_its_days_does_not_load() {
    let dir = folder("age-no-days", &FILES);
    let mut c = cfg(&dir);
    c.records_days = None;
    assert!(Stage2::load(&c).is_err());
}

/// One day is "1 day" in the warning, any other number is days.
#[test]
fn the_stale_error_counts_days_in_the_right_number() {
    let said = |records_days: u32, age: Duration| {
        let dir = folder(&format!("age-plural-{records_days}"), &FILES);
        for f in FILES {
            age_file(&dir, f, age);
        }
        let mut c = cfg(&dir);
        c.records_days = Some(records_days);
        let Err(err) = Stage2::load(&c) else {
            panic!("files past the limit were used");
        };
        err.to_string()
    };
    let one = said(1, days(3));
    assert!(one.contains("(1 day)"), "{one}");
    assert!(!one.contains("1 days"), "{one}");
    let two = said(2, days(3));
    assert!(two.contains("(2 days)"), "{two}");
}
