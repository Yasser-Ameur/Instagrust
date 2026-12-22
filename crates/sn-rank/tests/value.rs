//! The value model of `[rank.value_model]` (DESIGN 4.8.5).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use sn_rank::{Event, MAX_WEIGHT, RankError, ValueModel};

const GOOD: &str = r#"
[feed]
ranked_enabled = true

[rank.value_model]
completion = 5.0
rewatch = 3
share = 4.5
comment = 13.5
fast_skip = -2.0
not_interested = -50

[other]
value_model = "not this one"
"#;

fn refused(doc: &str) -> String {
    match ValueModel::from_toml(doc) {
        Err(RankError::Config(m)) => m,
        Err(e) => panic!("wrong kind of error: {e}"),
        Ok(v) => panic!("accepted: {v:?}"),
    }
}

#[test]
fn every_event_has_a_key_and_a_side() {
    let keys: Vec<&str> = Event::ALL.iter().map(|e| e.key()).collect();
    assert_eq!(
        keys,
        [
            "completion",
            "rewatch",
            "share",
            "comment",
            "save",
            "fast_skip",
            "not_interested"
        ]
    );
    let rewarded: Vec<bool> = Event::ALL.iter().map(|e| e.rewarded()).collect();
    assert_eq!(rewarded, [true, true, true, true, true, false, false]);
}

#[test]
fn one_weight_per_event_is_read_and_save_is_zero_when_absent() {
    let v = ValueModel::from_toml(GOOD).unwrap();
    assert_eq!(v.weight(Event::Completion), 5.0);
    assert_eq!(v.weight(Event::Rewatch), 3.0, "an integer is a weight too");
    assert_eq!(v.weight(Event::Share), 4.5);
    assert_eq!(v.weight(Event::Comment), 13.5);
    assert_eq!(v.weight(Event::Save), 0.0, "no save feature yet");
    assert_eq!(v.weight(Event::FastSkip), -2.0);
    assert_eq!(v.weight(Event::NotInterested), -50.0);
}

#[test]
fn a_set_save_weight_is_kept() {
    let doc = format!("{GOOD}\n").replace("completion = 5.0", "completion = 5.0\nsave = 1.5");
    assert_eq!(
        ValueModel::from_toml(&doc).unwrap().weight(Event::Save),
        1.5
    );
}

#[test]
fn an_unknown_event_is_refused_by_name() {
    for key in ["report", "follow", "like", "Completion", "fast-skip", ""] {
        let doc = GOOD.replace("rewatch = 3", &format!("rewatch = 3\n\"{key}\" = 1.0"));
        let m = refused(&doc);
        assert!(m.contains("unknown") && m.contains(key), "{key}: {m}");
    }
}

#[test]
fn a_missing_event_is_refused_by_name() {
    for key in [
        "completion",
        "rewatch",
        "share",
        "comment",
        "fast_skip",
        "not_interested",
    ] {
        let doc: String = GOOD
            .lines()
            .filter(|l| !l.starts_with(&format!("{key} =")))
            .collect::<Vec<_>>()
            .join("\n");
        let m = refused(&doc);
        assert!(m.contains("missing") && m.contains(key), "{key}: {m}");
    }
}

#[test]
fn a_weight_that_is_not_a_finite_number_is_refused() {
    for bad in [
        "nan",
        "inf",
        "-inf",
        "+inf",
        "-nan",
        "\"5\"",
        "true",
        "[1.0]",
        "{ a = 1 }",
    ] {
        let m = refused(&GOOD.replace("completion = 5.0", &format!("completion = {bad}")));
        assert!(m.contains("completion"), "{bad}: {m}");
    }
    // the same through the weights directly
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(ValueModel::new(&[(Event::Completion, bad)]).is_err());
    }
}

#[test]
fn a_weight_above_the_bound_in_size_is_refused_at_load() {
    assert_eq!(MAX_WEIGHT, 1.0e6);
    // the case that made two heavy events sum to infinity and sort last
    let doc = GOOD
        .replace("completion = 5.0", "completion = 1e308")
        .replace("rewatch = 3", "rewatch = 1e308");
    let m = refused(&doc);
    assert!(m.contains("completion") && m.contains("1000000"), "{m}");
    for (key, weight) in [
        ("completion", "1000000.5"),
        ("comment", "9007199254740993"),
        ("fast_skip", "-1000000.5"),
        ("not_interested", "-1e308"),
    ] {
        let line = GOOD
            .lines()
            .find(|l| l.starts_with(key))
            .unwrap()
            .to_string();
        let doc = GOOD.replace(&line, &format!("{key} = {weight}"));
        assert!(refused(&doc).contains(key), "{key} = {weight}");
    }
    // the bound itself is allowed, on either side
    let doc = GOOD
        .replace("completion = 5.0", "completion = 1e6")
        .replace("not_interested = -50", "not_interested = -1000000");
    let v = ValueModel::from_toml(&doc).unwrap();
    assert_eq!(v.weight(Event::Completion), 1.0e6);
    assert_eq!(v.weight(Event::NotInterested), -1.0e6);
    assert!(ValueModel::new(&[(Event::Save, 1.0e6 + 1.0)]).is_err());
}

#[test]
fn a_weight_on_the_wrong_side_of_zero_is_refused() {
    assert!(refused(&GOOD.replace("completion = 5.0", "completion = -1.0")).contains("completion"));
    assert!(refused(&GOOD.replace("fast_skip = -2.0", "fast_skip = 2.0")).contains("fast_skip"));
    assert!(
        refused(&GOOD.replace("not_interested = -50", "not_interested = 0.5"))
            .contains("not_interested")
    );
    // zero switches an event off and is allowed on both sides, and so is minus zero
    let off = GOOD
        .replace("completion = 5.0", "completion = 0.0")
        .replace("fast_skip = -2.0", "fast_skip = -0.0");
    let v = ValueModel::from_toml(&off).unwrap();
    assert_eq!(v.weight(Event::Completion), 0.0);
    assert!(
        ValueModel::from_toml(&GOOD.replace("completion = 5.0", "completion = 5.0\nsave = -1.0"))
            .is_err()
    );
}

#[test]
fn the_section_must_exist_be_a_table_and_the_file_parse() {
    assert!(refused("[rank]\nother = 1\n").contains("value_model"));
    assert!(refused("[feed]\nranked_enabled = true\n").contains("value_model"));
    assert!(refused("[rank]\nvalue_model = 3\n").contains("table"));
    assert!(refused("rank = 3\n").contains("table"));
    assert!(matches!(
        ValueModel::from_toml("[rank.value_model\n"),
        Err(RankError::Config(_))
    ));
}

#[test]
fn a_repeated_key_is_a_toml_error() {
    let doc = GOOD.replace("rewatch = 3", "rewatch = 3\nrewatch = 4");
    assert!(matches!(
        ValueModel::from_toml(&doc),
        Err(RankError::Config(_))
    ));
}

#[test]
fn weights_given_directly_follow_the_same_rules() {
    let all = |save: Option<f64>| {
        let mut w = vec![
            (Event::Completion, 1.0),
            (Event::Rewatch, 1.0),
            (Event::Share, 1.0),
            (Event::Comment, 1.0),
            (Event::FastSkip, -1.0),
            (Event::NotInterested, -1.0),
        ];
        if let Some(s) = save {
            w.push((Event::Save, s));
        }
        w
    };
    assert_eq!(
        ValueModel::new(&all(None)).unwrap().weight(Event::Save),
        0.0
    );
    assert_eq!(
        ValueModel::new(&all(Some(2.0)))
            .unwrap()
            .weight(Event::Save),
        2.0
    );
    let mut dup = all(None);
    dup.push((Event::Share, 2.0));
    assert!(ValueModel::new(&dup).is_err(), "an event twice");
    assert!(
        ValueModel::new(&all(None)[1..]).is_err(),
        "an event missing"
    );
}
