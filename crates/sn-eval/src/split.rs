//! The global time split of DESIGN 4.8.3. All interactions are sorted by time; train is
//! everything before the 80th percentile time `t_val`, validation runs from `t_val` to the 90th
//! percentile `t_test`, and test is everything from `t_test`. A model scored on a window is fitted
//! only on what happened before the window starts, whoever it happened to.

use crate::data::Interaction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub t_val: i64,
    pub t_test: i64,
}

/// One evaluated window: `history` is every interaction before `start`, `events` those from
/// `start` up to `end` (exclusive), or to the last one when `end` is None.
pub struct Window<'a> {
    pub start: i64,
    pub history: &'a [Interaction],
    pub events: &'a [Interaction],
}

/// The split of interactions sorted by time: `t_val` is the time of the interaction at index
/// `floor(0.8 * n)` and `t_test` the one at `floor(0.9 * n)`. None when the validation window
/// would be empty (fewer than 10 interactions, or the times are not spread enough).
pub fn global_time_split(sorted: &[Interaction]) -> Option<Split> {
    let n = sorted.len();
    let t_val = sorted.get(n * 8 / 10)?.ts_ms;
    let t_test = sorted.get(n * 9 / 10)?.ts_ms;
    (n >= 10 && t_val < t_test).then_some(Split { t_val, t_test })
}

/// Cuts sorted interactions at `start` and `end`. Interactions at exactly `start` belong to the
/// window, never to its history.
pub fn window(sorted: &[Interaction], start: i64, end: Option<i64>) -> Window<'_> {
    let (history, rest) = sorted.split_at(sorted.partition_point(|i| i.ts_ms < start));
    let events = match end {
        Some(end) => rest.split_at(rest.partition_point(|i| i.ts_ms < end)).0,
        None => rest,
    };
    Window {
        start,
        history,
        events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Interaction, POSITIVE};

    fn at(ts_ms: i64, user: u32, item: u32) -> Interaction {
        Interaction {
            ts_ms,
            user,
            item,
            flags: POSITIVE,
        }
    }

    #[test]
    fn global_time_split_has_no_leak() {
        // 100 interactions at times 0, 10, ..., 990, several sharing a time near each cut.
        let mut all: Vec<Interaction> = (0..100)
            .map(|k| at(k * 10, (k % 7) as u32, (k % 13) as u32))
            .collect();
        all[79].ts_ms = 800; // ties with index 80 at the validation cut
        all[89].ts_ms = 900; // ties with index 90 at the test cut
        all.sort_by_key(|i| i.ts_ms);
        let s = global_time_split(&all).unwrap();
        assert_eq!(
            s,
            Split {
                t_val: 800,
                t_test: 900
            }
        );

        let val = window(&all, s.t_val, Some(s.t_test));
        let test = window(&all, s.t_test, None);
        // Every history interaction is strictly before its window, every window interaction is
        // inside it, and nothing is lost or counted twice.
        assert!(val.history.iter().all(|i| i.ts_ms < s.t_val));
        assert!(
            val.events
                .iter()
                .all(|i| (s.t_val..s.t_test).contains(&i.ts_ms))
        );
        assert!(test.history.iter().all(|i| i.ts_ms < s.t_test));
        assert!(test.events.iter().all(|i| i.ts_ms >= s.t_test));
        assert_eq!(
            val.history.len(),
            79,
            "the tie at 800 goes to validation, not train"
        );
        assert_eq!(val.events.len(), 10);
        assert_eq!(test.history.len(), 89);
        assert_eq!(test.events.len(), 11);
        assert_eq!(val.start, s.t_val);
        // The test history is train plus validation, nothing from the test window.
        assert_eq!(&test.history[..79], val.history);
        assert_eq!(&test.history[79..], val.events);

        // One user's future cannot reach another user's training: the window of user 0's late
        // interaction is cut by time, so it is absent from every history before it.
        let late = all
            .iter()
            .filter(|i| i.ts_ms >= s.t_test)
            .map(|i| i.ts_ms)
            .min()
            .unwrap();
        assert!(val.history.iter().chain(val.events).all(|i| i.ts_ms < late));

        assert_eq!(global_time_split(&all[..9]), None);
        let same: Vec<Interaction> = (0..50).map(|k| at(5, k, k)).collect();
        assert_eq!(
            global_time_split(&same),
            None,
            "one instant leaves no validation window"
        );
    }
}
