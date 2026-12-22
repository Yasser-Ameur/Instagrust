//! A Zipf draw over ranks `0..n`: rank `k` (counting from 1) has weight `1 / k^s`.
//!
//! The table holds the cumulative distribution, one `f64` per rank (8 MB at the 1,000,000 users
//! of D2), and a draw is a binary search over it, so the exponent may be any positive number
//! (the usual rejection samplers need `s > 1`, and PERFORMANCE asks for 1.1 but also lets the
//! reader vary it).

use crate::rng::Rng;

pub struct Zipf {
    /// `cdf[k]` is the probability of a rank of at most `k`; the last entry is exactly 1.
    cdf: Vec<f64>,
}

impl Zipf {
    /// `None` when there are no ranks or the exponent is not a positive finite number.
    pub fn new(n: usize, exponent: f64) -> Option<Zipf> {
        if n == 0 || !exponent.is_finite() || exponent <= 0.0 {
            return None;
        }
        let mut cdf = Vec::with_capacity(n);
        let mut total = 0.0f64;
        for k in 1..=n {
            total += (k as f64).powf(-exponent);
            cdf.push(total);
        }
        for p in &mut cdf {
            *p /= total;
        }
        if let Some(last) = cdf.last_mut() {
            *last = 1.0;
        }
        Some(Zipf { cdf })
    }

    pub fn len(&self) -> usize {
        self.cdf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cdf.is_empty()
    }

    /// A rank in `0..n`; rank 0 is the most popular.
    pub fn sample(&self, rng: &mut Rng) -> usize {
        let u = rng.next_f64();
        self.cdf
            .partition_point(|p| *p <= u)
            .min(self.cdf.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(n: usize, s: f64, draws: usize, seed: u64) -> Vec<u32> {
        let zipf = Zipf::new(n, s).unwrap();
        let mut rng = Rng::new(seed);
        let mut counts = vec![0u32; n];
        for _ in 0..draws {
            counts[zipf.sample(&mut rng)] += 1;
        }
        counts
    }

    #[test]
    fn frequencies_fall_with_rank_as_a_power_law() {
        let c = counts(1_000, 1.1, 400_000, 11);
        let (c1, c2, c10) = (f64::from(c[0]), f64::from(c[1]), f64::from(c[9]));
        // Weight ratio of rank 1 to rank 2 is 2^1.1 = 2.14, and to rank 10 is 10^1.1 = 12.6.
        assert!(
            (c1 / c2 - 2.14).abs() < 0.2,
            "rank 1 over rank 2: {}",
            c1 / c2
        );
        assert!(
            (c1 / c10 - 12.59).abs() < 1.6,
            "rank 1 over rank 10: {}",
            c1 / c10
        );
        assert!(c[0] > c[1] && c[1] > c[2]);
    }

    #[test]
    fn every_draw_is_a_rank_and_the_tail_is_reached() {
        let c = counts(50, 1.1, 200_000, 3);
        assert_eq!(c.iter().map(|v| u64::from(*v)).sum::<u64>(), 200_000);
        assert!(c[49] > 0, "the last rank was never drawn");
    }

    #[test]
    fn a_seed_fixes_the_draws() {
        assert_eq!(counts(100, 1.1, 5_000, 4), counts(100, 1.1, 5_000, 4));
        assert_ne!(counts(100, 1.1, 5_000, 4), counts(100, 1.1, 5_000, 5));
    }

    #[test]
    fn a_larger_exponent_concentrates_the_head() {
        let share = |s: f64| f64::from(counts(1_000, s, 100_000, 1)[0]) / 100_000.0;
        assert!(share(1.5) > share(1.1) && share(1.1) > share(0.8));
    }

    #[test]
    fn bad_parameters_are_refused() {
        assert!(Zipf::new(0, 1.1).is_none());
        assert!(Zipf::new(10, 0.0).is_none());
        assert!(Zipf::new(10, f64::NAN).is_none());
        assert_eq!(Zipf::new(1, 1.1).unwrap().sample(&mut Rng::new(1)), 0);
    }
}
