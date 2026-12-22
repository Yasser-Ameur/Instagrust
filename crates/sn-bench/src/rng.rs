//! A small deterministic generator, so a seed reproduces a dataset on every machine.
//!
//! SplitMix64 (Steele, Lea and Flood, 2014). It is not cryptographic and does not need to be:
//! the seed fixes test data, never a secret. The `rand` crate is not in the dependency table
//! of DESIGN 6.6 and its streams are not promised stable across releases, which a published
//! dataset needs.

#[derive(Clone, Debug)]
pub struct Rng {
    /// What `fork` derives from, so a fork does not depend on how much was drawn.
    seed: u64,
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng { seed, state: seed }
    }

    /// An independent stream for `(label, index)`: the same pair always gives the same stream,
    /// whatever was drawn from the parent before.
    pub fn fork(&self, label: u64, index: u64) -> Rng {
        let mut mix = Rng::new(self.seed ^ label.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        mix.state ^= index.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        // Two rounds so that neighbouring indexes do not give neighbouring states.
        let _ = mix.next_u64();
        Rng::new(mix.next_u64())
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)` with 53 bits.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in `[0, n)`, without modulo bias. `n` must not be 0.
    pub fn below(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        let wide = u128::from(self.next_u64()) * u128::from(n);
        (wide >> 64) as u64
    }

    /// Fisher-Yates.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i as u64 + 1) as usize;
            items.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_stream() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        let drawn: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
        assert_eq!(drawn, (0..8).map(|_| b.next_u64()).collect::<Vec<_>>());
        assert_ne!(Rng::new(8).next_u64(), drawn[0]);
        // The reference value of SplitMix64 seeded with 0.
        assert_eq!(Rng::new(0).next_u64(), 0xE220_A839_7B1D_CDAF);
    }

    #[test]
    fn a_fork_ignores_what_the_parent_drew() {
        let mut parent = Rng::new(5);
        let before = parent.fork(1, 42).next_u64();
        let _ = parent.next_u64();
        assert_eq!(parent.fork(1, 42).next_u64(), before);
        assert_ne!(parent.fork(1, 43).next_u64(), before);
        assert_ne!(parent.fork(2, 42).next_u64(), before);
    }

    #[test]
    fn below_stays_in_range_and_covers_it() {
        let mut rng = Rng::new(3);
        let mut seen = [false; 7];
        for _ in 0..1_000 {
            let v = rng.below(7) as usize;
            assert!(v < 7);
            seen[v] = true;
        }
        assert!(seen.iter().all(|s| *s));
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut v: Vec<u32> = (0..100).collect();
        Rng::new(9).shuffle(&mut v);
        let mut sorted = v.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..100).collect::<Vec<u32>>());
        assert_ne!(v, sorted);
    }
}
