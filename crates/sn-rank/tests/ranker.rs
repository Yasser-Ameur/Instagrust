//! Scoring by the value model, the author rerank, and what the crate promises about
//! determinism and about writing nothing (DESIGN 4.8.5).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use proptest::prelude::*;
use sn_core::Id;
use sn_rank::{
    Candidate, Event, EventScorers, RankError, Ranked, Ranker, Scorer, ValueModel, diversify,
};

fn id(v: i64) -> Id {
    Id::from_i64(v)
}

/// Answers the feature at `col`, so a test sets each event's probability by hand.
struct Column {
    col: usize,
    width: usize,
}

impl Scorer for Column {
    fn n_features(&self) -> usize {
        self.width
    }
    fn predict(&self, row: &[f32]) -> f64 {
        f64::from(row[self.col])
    }
}

fn weights(w: &[(Event, f64)]) -> ValueModel {
    let mut all = vec![
        (Event::Completion, 0.0),
        (Event::Rewatch, 0.0),
        (Event::Share, 0.0),
        (Event::Comment, 0.0),
        (Event::FastSkip, 0.0),
        (Event::NotInterested, 0.0),
    ];
    for (e, v) in w {
        match all.iter_mut().find(|(k, _)| k == e) {
            Some(slot) => slot.1 = *v,
            None => all.push((*e, *v)),
        }
    }
    ValueModel::new(&all).unwrap()
}

fn cand(post: i64, author: i64, f: &[f32]) -> Candidate {
    Candidate {
        post: id(post),
        author: id(author),
        features: f.to_vec(),
    }
}

fn r(post: i64, author: i64) -> Ranked {
    Ranked {
        post: id(post),
        author: id(author),
        score: 0.0,
    }
}

fn posts(v: &[Ranked]) -> Vec<i64> {
    v.iter().map(|x| x.post.as_i64()).collect()
}

fn two_event_ranker() -> Ranker {
    let value = weights(&[(Event::Completion, 2.0), (Event::FastSkip, -3.0)]);
    let s = EventScorers::new()
        .with(Event::Completion, Box::new(Column { col: 0, width: 2 }))
        .with(Event::FastSkip, Box::new(Column { col: 1, width: 2 }));
    Ranker::new(value, s).unwrap()
}

#[test]
fn the_score_is_the_weighted_sum_of_the_event_probabilities() {
    let rk = two_event_ranker();
    // 2 * 0.5 - 3 * 0.25 = 0.25 ; 2 * 0.25 - 0 = 0.5 ; 2 * 1.0 - 3 * 0.5 = 0.5
    let got = rk
        .score(&[
            cand(1, 10, &[0.5, 0.25]),
            cand(2, 20, &[0.25, 0.0]),
            cand(3, 30, &[1.0, 0.5]),
        ])
        .unwrap();
    assert_eq!(
        posts(&got),
        vec![2, 3, 1],
        "equal scores go to the lower post id"
    );
    assert_eq!(got[0].score, 0.5);
    assert_eq!(got[1].score, 0.5);
    assert_eq!(got[2].score, 0.25);
    assert_eq!(got[2].author, id(10));
}

#[test]
fn an_event_with_no_weight_needs_no_scorer_and_one_with_a_weight_does() {
    let value = weights(&[(Event::Completion, 2.0), (Event::Share, 1.0)]);
    let only_completion =
        EventScorers::new().with(Event::Completion, Box::new(Column { col: 0, width: 1 }));
    assert!(matches!(
        Ranker::new(value, only_completion),
        Err(RankError::Config(_))
    ));
    // a scorer for an event whose weight is 0 is allowed and does not count
    let value = weights(&[(Event::Completion, 2.0)]);
    let extra = EventScorers::new()
        .with(Event::Completion, Box::new(Column { col: 0, width: 1 }))
        .with(Event::Rewatch, Box::new(Column { col: 0, width: 1 }));
    let rk = Ranker::new(value, extra).unwrap();
    assert_eq!(rk.score(&[cand(1, 1, &[0.5])]).unwrap()[0].score, 1.0);
}

#[test]
fn scorers_that_disagree_on_the_feature_count_are_refused() {
    let value = weights(&[(Event::Completion, 2.0), (Event::Share, 1.0)]);
    let s = EventScorers::new()
        .with(Event::Completion, Box::new(Column { col: 0, width: 2 }))
        .with(Event::Share, Box::new(Column { col: 0, width: 3 }));
    assert!(matches!(Ranker::new(value, s), Err(RankError::Config(_))));
}

#[test]
fn a_row_of_the_wrong_length_is_refused_and_names_no_post() {
    let rk = two_event_ranker();
    let err = rk
        .score(&[cand(1, 1, &[0.1, 0.2]), cand(7_654_321, 2, &[0.1])])
        .unwrap_err();
    assert!(
        matches!(&err, RankError::Input(m) if m.contains("1 features") && !m.contains("7654321")),
        "the message gives the counts and no id: {err}"
    );
    let nan = rk.score(&[cand(1, 1, &[f32::NAN, 0.2])]);
    assert!(
        nan.is_ok(),
        "a NaN feature is a missing value, which the model handles"
    );
}

#[test]
fn a_repeated_post_keeps_its_first_row() {
    let rk = two_event_ranker();
    let got = rk
        .score(&[
            cand(1, 10, &[0.5, 0.0]),
            cand(2, 20, &[0.1, 0.0]),
            cand(1, 10, &[0.9, 0.0]),
        ])
        .unwrap();
    assert_eq!(posts(&got), vec![1, 2]);
    assert_eq!(got[0].score, 1.0);
}

#[test]
fn a_score_that_is_not_a_number_sorts_last() {
    struct Nan;
    impl Scorer for Nan {
        fn n_features(&self) -> usize {
            1
        }
        fn predict(&self, row: &[f32]) -> f64 {
            if row[0] > 5.0 {
                f64::NAN
            } else {
                f64::from(row[0])
            }
        }
    }
    let rk = Ranker::new(
        weights(&[(Event::Completion, 1.0)]),
        EventScorers::new().with(Event::Completion, Box::new(Nan)),
    )
    .unwrap();
    let got = rk
        .score(&[cand(1, 1, &[9.0]), cand(2, 2, &[1.0]), cand(3, 3, &[2.0])])
        .unwrap();
    assert_eq!(posts(&got), vec![3, 2, 1]);
    assert!(
        got[2].score.is_finite() || got[2].score == f64::NEG_INFINITY,
        "never a NaN score out"
    );
}

#[test]
fn with_every_weight_zero_the_order_is_by_post_id() {
    let rk = Ranker::new(weights(&[]), EventScorers::new()).unwrap();
    let got = rk
        .rank(&[cand(5, 1, &[]), cand(3, 2, &[]), cand(9, 3, &[1.0, 2.0])])
        .unwrap();
    assert_eq!(posts(&got), vec![3, 5, 9]);
}

#[test]
fn rank_scores_then_spreads_the_authors() {
    let rk = two_event_ranker();
    // authors: 1, 1, 2 with scores 0.9 > 0.8 > 0.7 after weights of 2 on column 0
    let got = rk
        .rank(&[
            cand(1, 1, &[0.45, 0.0]),
            cand(2, 1, &[0.4, 0.0]),
            cand(3, 2, &[0.35, 0.0]),
        ])
        .unwrap();
    assert_eq!(posts(&got), vec![1, 3, 2]);
}

#[test]
fn rank_of_nothing_is_nothing() {
    let rk = two_event_ranker();
    assert!(rk.rank(&[]).unwrap().is_empty());
}

// The author rerank.

#[test]
fn one_author_in_every_top_slot_is_broken_up_where_others_exist() {
    // A has five of seven: no order avoids every pair, so the first others go in early
    let input = vec![
        r(1, 1),
        r(2, 1),
        r(3, 1),
        r(4, 1),
        r(5, 1),
        r(6, 2),
        r(7, 3),
    ];
    let out = diversify(input);
    assert_eq!(posts(&out), vec![1, 6, 2, 7, 3, 4, 5]);
}

#[test]
fn a_run_that_can_be_avoided_is_avoided_even_when_it_costs_the_top_slot() {
    // B has 3 of 5 and must open and close for no pair to remain: the order is B A B A B
    let input = vec![r(1, 1), r(2, 2), r(3, 2), r(4, 2), r(5, 1)];
    assert_eq!(posts(&diversify(input)), vec![2, 1, 3, 5, 4]);
}

#[test]
fn an_order_that_is_already_fine_is_not_touched() {
    let input = vec![r(1, 1), r(2, 2), r(3, 1), r(4, 3), r(5, 2)];
    assert_eq!(posts(&diversify(input.clone())), posts(&input));
}

#[test]
fn the_nearest_other_author_moves_up_and_the_rest_keep_their_order() {
    let input = vec![r(1, 1), r(2, 1), r(3, 1), r(4, 2), r(5, 3), r(6, 4)];
    // A has 3 of 6, which fits: A B A C A D is the order that keeps the scores longest
    assert_eq!(posts(&diversify(input)), vec![1, 4, 2, 5, 3, 6]);
}

#[test]
fn one_author_alone_comes_back_unchanged() {
    let input = vec![r(1, 7), r(2, 7), r(3, 7)];
    assert_eq!(posts(&diversify(input)), vec![1, 2, 3]);
}

#[test]
fn fewer_candidates_than_a_page_are_all_returned() {
    assert!(diversify(vec![]).is_empty());
    assert_eq!(posts(&diversify(vec![r(1, 1)])), vec![1]);
    assert_eq!(posts(&diversify(vec![r(1, 1), r(2, 1)])), vec![1, 2]);
    assert_eq!(posts(&diversify(vec![r(1, 1), r(2, 2)])), vec![1, 2]);
}

#[test]
fn the_scores_travel_with_their_items() {
    let input = vec![
        Ranked {
            post: id(1),
            author: id(1),
            score: 9.0,
        },
        Ranked {
            post: id(2),
            author: id(1),
            score: 8.0,
        },
        Ranked {
            post: id(3),
            author: id(2),
            score: 1.0,
        },
    ];
    let out = diversify(input);
    assert_eq!(
        out.iter().map(|x| x.score).collect::<Vec<_>>(),
        vec![9.0, 1.0, 8.0]
    );
}

fn permutations(items: &mut Vec<usize>, k: usize, out: &mut Vec<Vec<usize>>) {
    if k == items.len() {
        out.push(items.clone());
        return;
    }
    for i in k..items.len() {
        items.swap(k, i);
        permutations(items, k + 1, out);
        items.swap(k, i);
    }
}

proptest! {
    /// Against every ordering of up to 7 items: the output is a permutation; when an order with
    /// no neighbours of one author exists the output has none, and it is the one whose sequence of
    /// input positions is smallest.
    #[test]
    fn the_rerank_is_the_best_order_without_a_pair(authors in proptest::collection::vec(0i64..4, 0..8)) {
        let input: Vec<Ranked> = authors.iter().enumerate().map(|(i, a)| r(i as i64 + 1, *a + 100)).collect();
        let out = diversify(input.clone());
        let mut got = posts(&out);
        let order: Vec<i64> = got.clone();
        got.sort_unstable();
        prop_assert_eq!(got, (1..=authors.len() as i64).collect::<Vec<_>>());
        let n = authors.len();
        let mut all = Vec::new();
        permutations(&mut (0..n).collect(), 0, &mut all);
        let clean = |p: &Vec<usize>| p.windows(2).all(|w| authors[w[0]] != authors[w[1]]);
        let best = all.iter().filter(|p| clean(p)).min();
        if let Some(best) = best {
            let want: Vec<i64> = best.iter().map(|i| *i as i64 + 1).collect();
            prop_assert_eq!(order, want);
        } else {
            // no clean order exists exactly when one author holds more than half the items, rounded up
            let top = (0..4).map(|a| authors.iter().filter(|x| **x == a).count()).max().unwrap_or(0);
            prop_assert!(top > n.div_ceil(2));
        }
    }
}

// Determinism, and a crate that writes nothing.

fn many() -> Vec<Candidate> {
    (0..60)
        .map(|i| {
            cand(
                1000 + i,
                i % 7,
                &[((i * 37) % 11) as f32 / 11.0, ((i * 13) % 5) as f32 / 10.0],
            )
        })
        .collect()
}

#[test]
fn the_same_inputs_give_the_same_page_whatever_the_input_order() {
    let rk = two_event_ranker();
    let base = rk.rank(&many()).unwrap();
    assert_eq!(base, rk.rank(&many()).unwrap());
    let mut rev = many();
    rev.reverse();
    assert_eq!(base, rk.rank(&rev).unwrap());
    let mut rot = many();
    rot.rotate_left(17);
    assert_eq!(base, rk.rank(&rot).unwrap());
    assert_eq!(base.len(), 60);
    assert!(base.windows(2).all(|w| w[0].author != w[1].author) || base.len() < 3);
}

#[test]
fn the_source_has_no_way_to_write_a_file_log_or_read_a_clock_or_a_random_source() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let banned = [
        "fs::write",
        "File::create",
        "OpenOptions",
        "create_dir",
        "remove_file",
        "remove_dir",
        "fs::rename",
        "fs::copy",
        "println!",
        "eprintln!",
        "print!(",
        "tracing",
        "log::",
        "SystemTime",
        "Instant",
        "OffsetDateTime",
        "rand::",
        "thread_rng",
        "getrandom",
        "std::net",
        "std::process",
        "Command::new",
        "static mut",
        "thread_local",
        "OnceLock",
        "lazy_static",
    ];
    let mut files = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let s = std::fs::read_to_string(&p).unwrap();
        files += 1;
        for b in banned {
            assert!(!s.contains(b), "{} uses {b}", p.display());
        }
    }
    assert!(files >= 6);
}
