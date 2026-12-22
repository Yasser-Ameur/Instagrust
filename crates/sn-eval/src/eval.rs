//! Who is evaluated on a window, over which candidates, against which positives, and the per
//! user metrics of a ranker.

use crate::data::{
    COMMENTED, COMPLETED, Candidates, IMPRESSION, Interaction, LIKED, NEGATIVE, POSITIVE, UNLIKED,
};
use crate::metrics::{auc, ndcg_at, rank, recall_at};
use crate::split::Window;

/// One evaluated user. Its candidates are `list` when `exclude` is false, and otherwise every
/// item of `Cases::history_items` not in `list` (the items the user already met).
pub struct Case {
    pub user: u32,
    pub list: Vec<u32>,
    pub exclude: bool,
    /// Sorted; every one is a candidate.
    pub positives: Vec<u32>,
}

pub struct Cases {
    /// Items with any interaction in the history, sorted.
    pub history_items: Vec<u32>,
    /// Sorted by user.
    pub users: Vec<Case>,
}

impl Cases {
    pub fn candidates(&self, case: &Case) -> Vec<u32> {
        if case.exclude {
            self.history_items
                .iter()
                .copied()
                .filter(|i| case.list.binary_search(i).is_err())
                .collect()
        } else {
            case.list.clone()
        }
    }
}

/// The users of a window with at least one positive among their candidates (DESIGN 4.8.3). An
/// item is a positive of a user when the user has a positive interaction with it in the window
/// and no negative one.
pub fn cases(w: &Window, rule: Candidates, n_users: usize, n_items: usize) -> Cases {
    let mut in_history = vec![false; n_items];
    let mut seen: Vec<Vec<u32>> = vec![Vec::new(); n_users];
    for i in w.history {
        if let Some(h) = in_history.get_mut(i.item as usize) {
            *h = true;
        }
        if rule == Candidates::HistoryItems
            && let Some(s) = seen.get_mut(i.user as usize)
        {
            s.push(i.item);
        }
    }
    let history_items: Vec<u32> = (0..n_items as u32)
        .filter(|&i| in_history.get(i as usize).copied().unwrap_or(false))
        .collect();

    // The window's flags per (user, item), every interaction of the pair together.
    let mut events: Vec<(u32, u32, u8)> =
        w.events.iter().map(|i| (i.user, i.item, i.flags)).collect();
    events.sort_unstable();
    let mut users = Vec::new();
    for by_user in events.chunk_by(|a, b| a.0 == b.0) {
        let user = by_user.first().map_or(0, |e| e.0);
        let mut positives = Vec::new();
        let mut impressed = Vec::new();
        for by_item in by_user.chunk_by(|a, b| a.1 == b.1) {
            let item = by_item.first().map_or(0, |e| e.1);
            let flags = by_item.iter().fold(0u8, |f, e| f | e.2);
            if flags & IMPRESSION != 0 {
                impressed.push(item);
            }
            if flags & POSITIVE != 0 && flags & NEGATIVE == 0 {
                positives.push(item);
            }
        }
        let case = match rule {
            Candidates::HistoryItems => {
                let mut list = seen
                    .get_mut(user as usize)
                    .map(std::mem::take)
                    .unwrap_or_default();
                list.sort_unstable();
                list.dedup();
                positives.retain(|i| {
                    history_items.binary_search(i).is_ok() && list.binary_search(i).is_err()
                });
                Case {
                    user,
                    list,
                    exclude: true,
                    positives,
                }
            }
            Candidates::Impressed => {
                positives.retain(|i| impressed.binary_search(i).is_ok());
                Case {
                    user,
                    list: impressed,
                    exclude: false,
                    positives,
                }
            }
        };
        if !case.positives.is_empty() {
            users.push(case);
        }
    }
    Cases {
        history_items,
        users,
    }
}

/// Per user values of each metric, in the order of `Cases::users`. AUC leaves out a user whose
/// candidates are all positive, for whom it is undefined.
pub struct UserMetrics {
    pub ndcg10: Vec<f64>,
    pub recall50: Vec<f64>,
    pub auc: Vec<f64>,
}

pub fn evaluate(cases: &Cases, score: &(dyn Fn(u32, u32) -> f64 + Sync)) -> UserMetrics {
    let mut m = UserMetrics {
        ndcg10: Vec::with_capacity(cases.users.len()),
        recall50: Vec::with_capacity(cases.users.len()),
        auc: Vec::new(),
    };
    for case in &cases.users {
        let mut scored: Vec<(f64, u32)> = cases
            .candidates(case)
            .into_iter()
            .map(|item| (score(case.user, item), item))
            .collect();
        rank(&mut scored);
        let rel: Vec<bool> = scored
            .iter()
            .map(|s| case.positives.binary_search(&s.1).is_ok())
            .collect();
        m.ndcg10.push(ndcg_at(&rel, 10, case.positives.len()));
        m.recall50.push(recall_at(&rel, 50, case.positives.len()));
        let pairs: Vec<(f64, bool)> = scored.iter().zip(&rel).map(|(s, r)| (s.0, *r)).collect();
        if let Some(a) = auc(&pairs) {
            m.auc.push(a);
        }
    }
    m
}

/// The positive pairs of a history, for iALS. A (user, post) pair with a not interested row
/// anywhere contributes nothing, whatever the order of the rows. A like counts while it stands:
/// an unlike after it takes it back, a later like restores it. A completed view, a comment or a
/// share is positive on its own and a withdrawn like does not undo it.
pub fn positive_pairs(history: &[Interaction]) -> Vec<(u32, u32)> {
    let mut rows: Vec<&Interaction> = history.iter().collect();
    rows.sort_by_key(|i| (i.user, i.item, i.ts_ms));
    rows.chunk_by(|a, b| (a.user, a.item) == (b.user, b.item))
        .filter(|pair| {
            if pair.iter().any(|i| i.has(NEGATIVE)) {
                return false;
            }
            let mut liked = false;
            let mut other = false;
            for i in pair.iter() {
                if i.has(UNLIKED) {
                    liked = false;
                } else if i.has(POSITIVE) {
                    if i.has(LIKED) {
                        liked = true;
                    }
                    other |= !i.has(LIKED) || i.has(COMPLETED) || i.has(COMMENTED);
                }
            }
            liked || other
        })
        .filter_map(|pair| pair.first().map(|i| (i.user, i.item)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{COMPLETED, IMPRESSION, LIKED, UNLIKED};
    use crate::split::window;

    fn at(ts_ms: i64, user: u32, item: u32, flags: u8) -> Interaction {
        Interaction {
            ts_ms,
            user,
            item,
            flags,
        }
    }

    #[test]
    fn cases_follow_the_candidate_rules() {
        let p = POSITIVE | COMPLETED;
        let mut all = vec![
            at(1, 0, 0, p),
            at(2, 0, 1, 0),
            at(3, 1, 2, p),
            // window from 10
            at(10, 0, 2, p), // a candidate: item 2 is in the history, user 0 never met it
            at(11, 0, 1, p), // not a candidate: user 0 met item 1 before the window
            at(12, 0, 5, p), // not a candidate: item 5 is not in the history
            at(13, 1, 0, p), // a positive later disliked: not a positive
            at(14, 1, 0, NEGATIVE),
            at(15, 2, 3, 0), // user 2 has no positive at all
        ];
        all.sort();
        let w = window(&all, 10, None);
        let c = cases(&w, Candidates::HistoryItems, 3, 6);
        assert_eq!(c.history_items, [0, 1, 2]);
        assert_eq!(c.users.len(), 1, "users 1 and 2 have no positive candidate");
        let u0 = &c.users[0];
        assert_eq!((u0.user, u0.positives.as_slice()), (0, &[2][..]));
        assert_eq!(c.candidates(u0), [2]);

        let own = vec![
            at(10, 0, 4, IMPRESSION),
            at(10, 0, 5, IMPRESSION),
            at(11, 0, 4, p),
            at(12, 0, 6, p), // engaged without an impression in the window: not a candidate
        ];
        let w = window(&own, 10, None);
        let c = cases(&w, Candidates::Impressed, 1, 7);
        assert_eq!(c.candidates(&c.users[0]), [4, 5]);
        assert_eq!(c.users[0].positives, [4]);
    }

    #[test]
    fn a_not_interested_mark_keeps_a_post_out_of_the_positives() {
        let seen = POSITIVE | COMPLETED;
        let log = [
            at(1, 0, 0, seen),
            at(2, 0, 0, NEGATIVE),
            // The mark comes first and the view after it: still nothing positive.
            at(3, 0, 1, NEGATIVE),
            at(4, 0, 1, seen),
            // Another viewer's view of the same post is not touched.
            at(5, 1, 0, seen),
        ];
        assert_eq!(positive_pairs(&log), [(1, 0)]);
    }

    #[test]
    fn a_withdrawn_like_is_not_a_like() {
        let like = POSITIVE | LIKED;
        let seen = POSITIVE | COMPLETED;
        let log = [
            at(1, 0, 0, like),
            at(2, 0, 0, UNLIKED),
            // Liked, withdrawn, liked again: a like.
            at(1, 0, 1, like),
            at(2, 0, 1, UNLIKED),
            at(3, 0, 1, like),
            // A like alone.
            at(1, 0, 2, like),
            // A withdrawn like does not undo a completed view of the same post.
            at(1, 0, 3, seen),
            at(2, 0, 3, like),
            at(3, 0, 3, UNLIKED),
        ];
        assert_eq!(positive_pairs(&log), [(0, 1), (0, 2), (0, 3)]);
    }

    #[test]
    fn evaluate_scores_each_user() {
        // One user, candidates 0..4, positive item 3; a score that puts item 3 second.
        let cases = Cases {
            history_items: vec![0, 1, 2, 3],
            users: vec![Case {
                user: 0,
                list: vec![],
                exclude: true,
                positives: vec![3],
            }],
        };
        let m = evaluate(&cases, &|_, item| match item {
            0 => 1.0,
            3 => 0.5,
            _ => 0.0,
        });
        assert!((m.ndcg10[0] - 1.0 / 3f64.log2()).abs() < 1e-12);
        assert_eq!(m.recall50, [1.0]);
        assert!((m.auc[0] - 2.0 / 3.0).abs() < 1e-12);
    }
}
