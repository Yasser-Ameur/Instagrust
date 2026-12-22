//! The metrics of DESIGN 4.8.3 for one user, over that user's candidates, and the user bootstrap
//! interval. Relevance is binary: an item is relevant when it is one of the user's positives.

use crate::rng::Rng;

/// Orders candidates by score, highest first; equal scores go to the lower item index, so a tie
/// never depends on the order the candidates arrived in.
pub fn rank(scored: &mut [(f64, u32)]) {
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
}

/// NDCG@k with binary gains: the sum of `1 / log2(position + 1)` over relevant items in the top
/// k (positions counted from 1), over the same sum for the ideal list, which puts all `relevant`
/// items first. `ranked` holds the relevance of each item in ranked order. Zero relevant items
/// give 0.
pub fn ndcg_at(ranked: &[bool], k: usize, relevant: usize) -> f64 {
    let gain = |position: usize| 1.0 / ((position + 2) as f64).log2();
    let ideal: f64 = (0..relevant.min(k)).map(gain).sum();
    if ideal == 0.0 {
        return 0.0;
    }
    let dcg: f64 = ranked
        .iter()
        .take(k)
        .enumerate()
        .filter(|(_, rel)| **rel)
        .map(|(position, _)| gain(position))
        .sum();
    dcg / ideal
}

/// Recall@k: the relevant items in the top k over all `relevant` items of the user.
pub fn recall_at(ranked: &[bool], k: usize, relevant: usize) -> f64 {
    if relevant == 0 {
        return 0.0;
    }
    ranked.iter().take(k).filter(|rel| **rel).count() as f64 / relevant as f64
}

/// AUC of one user: the share of (relevant, not relevant) pairs in which the relevant item scores
/// higher, an equal score counting one half. None when either side is empty.
pub fn auc(scored: &[(f64, bool)]) -> Option<f64> {
    let mut sorted = scored.to_vec();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let negatives = sorted.iter().filter(|s| !s.1).count();
    let positives = sorted.len() - negatives;
    if positives == 0 || negatives == 0 {
        return None;
    }
    // Walk groups of equal score from the top: a positive beats every negative below its group
    // and half of those in it.
    let (mut won, mut negatives_above) = (0.0, 0usize);
    for group in sorted.chunk_by(|a, b| a.0.total_cmp(&b.0).is_eq()) {
        let neg = group.iter().filter(|s| !s.1).count();
        let pos = group.len() - neg;
        let below = negatives - negatives_above - neg;
        won += pos as f64 * (below as f64 + 0.5 * neg as f64);
        negatives_above += neg;
    }
    Some(won / (positives as f64 * negatives as f64))
}

/// A mean with its 95 percent bootstrap interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub mean: f64,
    pub lo: f64,
    pub hi: f64,
}

/// The mean of the per user values, and the 2.5th and 97.5th percentiles of the means of
/// `resamples` resamples of the users drawn with replacement. Of the sorted resample means, `lo`
/// is the one at index `floor(0.025 * resamples)` and `hi` the one at `ceil(0.975 * resamples) -
/// 1` (25 and 974 for 1,000). The same seed draws the same users for every ranker, so the
/// intervals of two rankers are paired. `values` must not be empty.
pub fn bootstrap(values: &[f64], resamples: usize, seed: u64) -> Interval {
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    let mut rng = Rng::new(seed);
    let mut means: Vec<f64> = (0..resamples)
        .map(|_| {
            let sum: f64 = (0..n)
                .map(|_| values.get(rng.below(n)).copied().unwrap_or(0.0))
                .sum();
            sum / n as f64
        })
        .collect();
    means.sort_by(f64::total_cmp);
    let lo = (resamples as f64 * 0.025).floor() as usize;
    let hi = ((resamples as f64 * 0.975).ceil() as usize).saturating_sub(1);
    Interval {
        mean,
        lo: means.get(lo).copied().unwrap_or(mean),
        hi: means.get(hi).copied().unwrap_or(mean),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-12
    }

    #[test]
    fn ndcg_known_example() {
        // Relevant items at positions 2 and 4 of the list:
        // DCG = 1/log2(3) + 1/log2(5) = 0.6309297535714574 + 0.43067655807339306
        // IDCG = 1/log2(2) + 1/log2(3) = 1.6309297535714574
        // NDCG@10 = 0.6509209298071326
        let ranked = [false, true, false, true, false];
        assert!(close(ndcg_at(&ranked, 10, 2), 0.6509209298071326));
        // A third relevant item at position 11 adds nothing to DCG@10 but raises the ideal:
        // IDCG = 1 + 1/log2(3) + 1/log2(4) = 2.1309297535714574, NDCG@10 = 0.49818925746641285.
        let mut long = vec![false; 11];
        long[1] = true;
        long[3] = true;
        long[10] = true;
        assert!(close(ndcg_at(&long, 10, 3), 0.49818925746641285));
        // The ideal list scores 1, no relevant item in the top k scores 0.
        assert!(close(ndcg_at(&[true, true, false], 10, 2), 1.0));
        assert!(close(ndcg_at(&[false, true], 1, 1), 0.0));
    }

    #[test]
    fn ndcg_ties_go_to_the_lower_item() {
        // Items 7 and 3 tie at 0.5 and only item 7 is relevant: item 3 is ranked first, so the
        // relevant item sits at position 2 whatever order the candidates arrived in.
        for mut scored in [
            vec![(0.5, 7u32), (0.5, 3), (0.1, 9)],
            vec![(0.1, 9), (0.5, 3), (0.5, 7)],
        ] {
            rank(&mut scored);
            assert_eq!(scored.iter().map(|s| s.1).collect::<Vec<_>>(), [3, 7, 9]);
            let rel: Vec<bool> = scored.iter().map(|s| s.1 == 7).collect();
            assert!(close(ndcg_at(&rel, 10, 1), 1.0 / 3f64.log2()));
        }
    }

    #[test]
    fn recall_known_example() {
        // 60 candidates, 4 relevant, at positions 1, 30, 50 and 51: three of the four are in the
        // top 50, so Recall@50 = 3 / 4 = 0.75; Recall@10 = 1 / 4.
        let mut ranked = vec![false; 60];
        for p in [1, 30, 50, 51] {
            ranked[p - 1] = true;
        }
        assert!(close(recall_at(&ranked, 50, 4), 0.75));
        assert!(close(recall_at(&ranked, 10, 4), 0.25));
        // A positive the candidate list does not hold still counts in the denominator.
        assert!(close(recall_at(&ranked, 50, 5), 0.6));
        assert!(close(recall_at(&[false, false], 50, 0), 0.0));
    }

    #[test]
    fn auc_known_example() {
        // Positives score 0.9 and 0.4, negatives 0.8, 0.4 and 0.1. Pairs won: 0.9 beats all three
        // (3); 0.4 loses to 0.8 (0), ties 0.4 (0.5) and beats 0.1 (1). AUC = 4.5 / 6 = 0.75.
        let scored = [
            (0.9, true),
            (0.8, false),
            (0.4, true),
            (0.4, false),
            (0.1, false),
        ];
        assert!(close(auc(&scored).unwrap(), 0.75));
        // The order of the input does not matter.
        let mut rev = scored;
        rev.reverse();
        assert!(close(auc(&rev).unwrap(), 0.75));
        assert!(close(auc(&[(1.0, true), (0.0, false)]).unwrap(), 1.0));
        assert!(close(auc(&[(0.0, true), (1.0, false)]).unwrap(), 0.0));
        assert!(close(auc(&[(0.3, true), (0.3, false)]).unwrap(), 0.5));
        assert_eq!(auc(&[(0.3, true)]), None);
        assert_eq!(auc(&[(0.3, false)]), None);
    }

    #[test]
    fn bootstrap_interval_contains_point() {
        let values: Vec<f64> = (0..200).map(|i| f64::from(i % 7) / 6.0).collect();
        let iv = bootstrap(&values, 1000, 42);
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        assert!(close(iv.mean, mean));
        assert!(iv.lo < iv.mean && iv.mean < iv.hi, "{iv:?}");
        assert!(iv.hi - iv.lo < 0.2, "{iv:?}");
        // Same seed, same interval; equal values give a zero width interval.
        assert_eq!(bootstrap(&values, 1000, 42), iv);
        let flat = bootstrap(&[0.25; 30], 1000, 1);
        assert_eq!((flat.mean, flat.lo, flat.hi), (0.25, 0.25, 0.25));
    }
}
