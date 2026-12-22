//! The rankers that score one item the same for every user, each fitted on a history only. A
//! ranker never sees the window it is scored on: `run` passes it `Window::history`.

use crate::data::{COMMENTED, COMPLETED, Interaction, LIKED, POSITIVE};
use crate::ranked0::{age_hours, score_parts};

/// Popularity: the number of positives of each item in the history.
pub fn popularity(history: &[Interaction], n_items: usize) -> Vec<f64> {
    let mut s = vec![0.0; n_items];
    for i in history.iter().filter(|i| i.has(POSITIVE)) {
        if let Some(v) = s.get_mut(i.item as usize) {
            *v += 1.0;
        }
    }
    s
}

/// Recency: newest items first, by each item's first appearance. An item the history never
/// shows first appears at `cutoff_ms` or later, so it counts as the newest.
pub fn recency(history: &[Interaction], n_items: usize, cutoff_ms: i64) -> Vec<f64> {
    first_seen(history, n_items)
        .into_iter()
        .map(|t| t.unwrap_or(cutoff_ms) as f64)
        .collect()
}

/// `ranked-0` as the feed serves it (`score_parts`), with the likes, comments and completions of
/// each item in the history and its age from its first appearance to `cutoff_ms`. An item the
/// history never shows has no counts and age zero.
pub fn ranked0(history: &[Interaction], n_items: usize, cutoff_ms: i64) -> Vec<f64> {
    let mut counts = vec![(0i64, 0i64, 0i64); n_items];
    for i in history {
        if let Some(c) = counts.get_mut(i.item as usize) {
            c.0 += i64::from(i.has(LIKED));
            c.1 += i64::from(i.has(COMMENTED));
            c.2 += i64::from(i.has(COMPLETED));
        }
    }
    counts
        .into_iter()
        .zip(first_seen(history, n_items))
        .map(|((likes, comments, completions), first)| {
            score_parts(
                likes,
                comments,
                completions,
                age_hours(first.unwrap_or(cutoff_ms), cutoff_ms),
            )
        })
        .collect()
}

fn first_seen(history: &[Interaction], n_items: usize) -> Vec<Option<i64>> {
    let mut first = vec![None; n_items];
    for i in history {
        if let Some(f) = first.get_mut(i.item as usize) {
            *f = Some(f.map_or(i.ts_ms, |t: i64| t.min(i.ts_ms)));
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn at(ts_ms: i64, item: u32, flags: u8) -> Interaction {
        Interaction {
            ts_ms,
            user: 0,
            item,
            flags,
        }
    }

    #[test]
    fn item_rankers_known_values() {
        let p = POSITIVE | COMPLETED;
        let history = [
            at(0, 0, p),
            at(HOUR, 0, p),
            at(2 * HOUR, 1, LIKED),
            at(3 * HOUR, 1, COMMENTED),
            at(4 * HOUR, 0, 0),
        ];
        let cutoff = 7 * HOUR;
        assert_eq!(popularity(&history, 3), [2.0, 0.0, 0.0]);
        assert_eq!(
            recency(&history, 3, cutoff),
            [0.0, (2 * HOUR) as f64, cutoff as f64]
        );
        let r = ranked0(&history, 3, cutoff);
        // Item 0: two completions, first seen 7 hours before the cutoff:
        // (0 + 0 + 5 * 2 + 1) / (7 + 2)^1.5 = 11 / 27.
        assert!((r[0] - 11.0 / 27.0).abs() < 1e-12, "{}", r[0]);
        // Item 1: one like and one comment, 5 hours old: (1 + 2 + 0 + 1) / 7^1.5.
        assert!((r[1] - 4.0 / 7f64.powf(1.5)).abs() < 1e-12, "{}", r[1]);
        // Item 2: never seen, so new and without counts: 1 / 2^1.5.
        assert!((r[2] - 1.0 / 2f64.powf(1.5)).abs() < 1e-12, "{}", r[2]);
    }
}
