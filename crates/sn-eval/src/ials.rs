//! Implicit alternating least squares (Hu, Koren and Volinsky, 2008), with a hand written
//! Cholesky solve and no linear algebra crate (DESIGN 4.8.3).
//!
//! Every (user, item) pair with a positive in the history has preference 1 and confidence
//! `1 + alpha`; every other pair has preference 0 and confidence 1. One half step solves, for
//! each user u, `(YtY + alpha * sum_i y_i y_i^T + reg * I) x_u = (1 + alpha) * sum_i y_i` over
//! the items i of u's positives, then the same for items with the user factors.

use crate::rng::Rng;

/// Parameters of one fit.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub factors: usize,
    pub reg: f64,
    pub alpha: f64,
    pub iterations: usize,
    pub seed: u64,
    /// Worker threads for the row solves. Each row is solved alone from shared inputs, so the
    /// result does not depend on this number.
    pub threads: usize,
}

/// The fitted factors, row major: user u is `users[u * factors..(u + 1) * factors]`.
pub struct Model {
    pub factors: usize,
    pub users: Vec<f64>,
    pub items: Vec<f64>,
}

impl Model {
    /// The predicted preference of `user` for `item`; 0 for an index outside the fit.
    pub fn score(&self, user: u32, item: u32) -> f64 {
        let k = self.factors;
        let x = self.users.get(user as usize * k..(user as usize + 1) * k);
        let y = self.items.get(item as usize * k..(item as usize + 1) * k);
        match (x, y) {
            (Some(x), Some(y)) => dot(x, y),
            _ => 0.0,
        }
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The matrix is not positive definite (a pivot was not above zero).
#[derive(Debug, PartialEq)]
pub struct NotPositiveDefinite;

/// Solves `a x = b` for a symmetric positive definite `a` (n by n, row major) by Cholesky
/// factorisation `a = L L^T`, overwriting `a` with L in its lower triangle and `b` with x.
/// `a` must hold n * n values and `b` n.
// Dense triangular arithmetic reads best with indices; every index is below n * n by the loop
// bounds, and the callers pass matrices of exactly that size.
#[allow(clippy::indexing_slicing)]
pub fn cholesky_solve(a: &mut [f64], b: &mut [f64], n: usize) -> Result<(), NotPositiveDefinite> {
    for j in 0..n {
        let mut d = a[j * n + j];
        for p in 0..j {
            d -= a[j * n + p] * a[j * n + p];
        }
        // Also refuses NaN.
        if d.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Err(NotPositiveDefinite);
        }
        let d = d.sqrt();
        a[j * n + j] = d;
        for i in j + 1..n {
            let mut s = a[i * n + j];
            for p in 0..j {
                s -= a[i * n + p] * a[j * n + p];
            }
            a[i * n + j] = s / d;
        }
    }
    // L y = b, then L^T x = y.
    for i in 0..n {
        let mut s = b[i];
        for p in 0..i {
            s -= a[i * n + p] * b[p];
        }
        b[i] = s / a[i * n + i];
    }
    for i in (0..n).rev() {
        let mut s = b[i];
        for p in i + 1..n {
            s -= a[p * n + i] * b[p];
        }
        b[i] = s / a[i * n + i];
    }
    Ok(())
}

/// Fits user and item factors to the positive pairs `(user, item)`, which may repeat. The item
/// factors start uniform in `[-0.05, 0.05)` from the seed; each iteration solves every user, then
/// every item.
pub fn fit(n_users: usize, n_items: usize, positives: &[(u32, u32)], p: &Params) -> Model {
    fit_traced(n_users, n_items, positives, p).0
}

/// The fit and, after each of the `iterations` sweeps, the value of the objective that every
/// half step minimises exactly (`objective`), so the list falls with each sweep.
pub fn fit_traced(
    n_users: usize,
    n_items: usize,
    positives: &[(u32, u32)],
    p: &Params,
) -> (Model, Vec<f64>) {
    let k = p.factors;
    let mut pairs = positives.to_vec();
    pairs.sort_unstable();
    pairs.dedup();
    let mut by_user = vec![Vec::new(); n_users];
    let mut by_item = vec![Vec::new(); n_items];
    for &(u, i) in &pairs {
        if let (Some(ur), Some(ir)) = (by_user.get_mut(u as usize), by_item.get_mut(i as usize)) {
            ur.push(i);
            ir.push(u);
        }
    }
    let mut rng = Rng::new(p.seed);
    let mut items: Vec<f64> = (0..n_items * k).map(|_| (rng.unit() - 0.5) * 0.1).collect();
    let mut users = vec![0.0; n_users * k];
    let mut trace = Vec::with_capacity(p.iterations);
    for _ in 0..p.iterations {
        solve_rows(&mut users, &items, &by_user, p);
        solve_rows(&mut items, &users, &by_item, p);
        trace.push(objective(&users, &items, &by_user, p));
    }
    (
        Model {
            factors: k,
            users,
            items,
        },
        trace,
    )
}

/// The weighted squared error of the model against the preferences, plus the regularisation:
/// `sum over all pairs c * (pref - x.y)^2 + reg * (|X|^2 + |Y|^2)`, with preference 1 and
/// confidence `1 + alpha` for a positive and preference 0 and confidence 1 for every other pair.
/// Written as `sum_u x_u G x_u` over all pairs (G is the Gram matrix of the item factors) with a
/// correction for each positive pair, so it costs one pass over the positives.
pub fn objective(users: &[f64], items: &[f64], by_user: &[Vec<u32>], p: &Params) -> f64 {
    let k = p.factors;
    if k == 0 {
        return 0.0;
    }
    let mut gram = vec![0.0; k * k];
    for y in items.chunks_exact(k) {
        add_outer(&mut gram, y, 1.0);
    }
    let mut total = 0.0;
    for (x, list) in users.chunks_exact(k).zip(by_user) {
        // x G x
        for (row, xa) in gram.chunks_exact(k).zip(x) {
            total += xa * dot(row, x);
        }
        for &i in list {
            if let Some(y) = items.get(i as usize * k..(i as usize + 1) * k) {
                let s = dot(x, y);
                total += (1.0 + p.alpha) * (1.0 - s) * (1.0 - s) - s * s;
            }
        }
    }
    let norm = |v: &[f64]| v.iter().map(|a| a * a).sum::<f64>();
    total + p.reg * (norm(users) + norm(items))
}

/// Solves every row of `out` against the fixed factors, `rows[r]` naming the fixed rows that
/// row r has a positive with.
fn solve_rows(out: &mut [f64], fixed: &[f64], rows: &[Vec<u32>], p: &Params) {
    let k = p.factors;
    if k == 0 || rows.is_empty() {
        return;
    }
    let mut gram = vec![0.0; k * k];
    for y in fixed.chunks_exact(k) {
        add_outer(&mut gram, y, 1.0);
    }
    let per_thread = rows.len().div_ceil(p.threads.max(1));
    let gram = &gram;
    std::thread::scope(|s| {
        for (out, rows) in out.chunks_mut(per_thread * k).zip(rows.chunks(per_thread)) {
            s.spawn(move || {
                let mut a = vec![0.0; k * k];
                let mut b = vec![0.0; k];
                for (x, list) in out.chunks_exact_mut(k).zip(rows) {
                    a.copy_from_slice(gram);
                    b.fill(0.0);
                    for &r in list {
                        if let Some(y) = fixed.get(r as usize * k..(r as usize + 1) * k) {
                            add_outer(&mut a, y, p.alpha);
                            for (bv, yv) in b.iter_mut().zip(y) {
                                *bv += (1.0 + p.alpha) * yv;
                            }
                        }
                    }
                    for d in a.iter_mut().step_by(k + 1) {
                        *d += p.reg;
                    }
                    // A row with no positive has a zero right side, so its solution is zero.
                    if list.is_empty() || cholesky_solve(&mut a, &mut b, k).is_err() {
                        x.fill(0.0);
                    } else {
                        x.copy_from_slice(&b);
                    }
                }
            });
        }
    });
}

/// `m += w * y y^T` for a k by k row major `m`.
fn add_outer(m: &mut [f64], y: &[f64], w: f64) {
    for (row, ya) in m.chunks_exact_mut(y.len()).zip(y) {
        for (cell, yb) in row.iter_mut().zip(y) {
            *cell += w * ya * yb;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::auc;

    #[test]
    fn cholesky_solves() {
        // a = [[4, 12, -16], [12, 37, -43], [-16, -43, 98]] = L L^T with
        // L = [[2, 0, 0], [6, 1, 0], [-8, 5, 3]]. With x = [1, 2, 3], b = a x = [-20, -43, 192].
        let mut a = vec![4.0, 12.0, -16.0, 12.0, 37.0, -43.0, -16.0, -43.0, 98.0];
        let mut b = vec![-20.0, -43.0, 192.0];
        cholesky_solve(&mut a, &mut b, 3).unwrap();
        for (got, want) in b.iter().zip([1.0, 2.0, 3.0]) {
            assert!((got - want).abs() < 1e-12, "{b:?}");
        }
        for (got, want) in [
            (a[0], 2.0),
            (a[3], 6.0),
            (a[4], 1.0),
            (a[6], -8.0),
            (a[7], 5.0),
            (a[8], 3.0),
        ] {
            assert!((got - want).abs() < 1e-12, "{a:?}");
        }
        // [[1, 2], [2, 1]] has eigenvalues 3 and -1.
        let mut bad = vec![1.0, 2.0, 2.0, 1.0];
        assert_eq!(
            cholesky_solve(&mut bad, &mut [1.0, 1.0], 2),
            Err(NotPositiveDefinite)
        );
        assert_eq!(
            cholesky_solve(&mut [0.0], &mut [1.0], 1),
            Err(NotPositiveDefinite)
        );
    }

    /// 60 users and 80 items in two planted groups: each user likes the items of its own group
    /// and, with a few exceptions, none of the other's. Two factors suffice to separate them.
    fn planted() -> (Vec<(u32, u32)>, Vec<Vec<bool>>) {
        let mut rng = Rng::new(9);
        let mut liked = vec![vec![false; 80]; 60];
        let mut pairs = Vec::new();
        for (u, row) in liked.iter_mut().enumerate() {
            for (i, cell) in row.iter_mut().enumerate() {
                let same = (u % 2) == (i % 2);
                if same && rng.unit() < 0.5 {
                    *cell = true;
                    pairs.push((u as u32, i as u32));
                }
            }
        }
        (pairs, liked)
    }

    fn params(threads: usize) -> Params {
        Params {
            factors: 2,
            reg: 0.1,
            alpha: 10.0,
            iterations: 15,
            seed: 3,
            threads,
        }
    }

    #[test]
    fn ials_recovers_planted_factors() {
        // Fit on a random half of the positives; the held out half must rank above the items of
        // the other group for every user, so the user AUC over (held out, other group) is near 1.
        let (pairs, liked) = planted();
        let mut coin = Rng::new(5);
        let (train, held): (Vec<_>, Vec<_>) = pairs.iter().partition(|_| coin.unit() < 0.5);
        let model = fit(60, 80, &train, &params(1));
        let mut aucs = Vec::new();
        for u in 0..60u32 {
            let held_u: Vec<u32> = held.iter().filter(|p| p.0 == u).map(|p| p.1).collect();
            let mut scored: Vec<(f64, bool)> =
                held_u.iter().map(|&i| (model.score(u, i), true)).collect();
            for i in 0..80u32 {
                if (i % 2) != (u % 2) && !liked[u as usize][i as usize] {
                    scored.push((model.score(u, i), false));
                }
            }
            if let Some(a) = auc(&scored) {
                aucs.push(a);
            }
        }
        let mean = aucs.iter().sum::<f64>() / aucs.len() as f64;
        assert!(aucs.len() >= 55, "{}", aucs.len());
        assert!(mean > 0.99, "mean held out AUC {mean}");
        // The fit reconstructs the training preferences: positives near 1, the other group near 0.
        let pos = train.iter().map(|&(u, i)| model.score(u, i)).sum::<f64>() / train.len() as f64;
        assert!(pos > 0.6, "mean score of a training positive {pos}");
        assert!(model.score(0, 1).abs() < 0.2, "{}", model.score(0, 1));
    }

    #[test]
    fn ials_does_not_depend_on_threads() {
        let (pairs, _) = planted();
        let one = fit(60, 80, &pairs, &params(1));
        let three = fit(60, 80, &pairs, &params(3));
        assert_eq!(one.users, three.users);
        assert_eq!(one.items, three.items);
        assert!(one.users.iter().any(|v| *v != 0.0));
    }
    /// The objective written out pair by pair, on a model that is not a fit.
    #[test]
    fn objective_is_the_weighted_error_over_every_pair() {
        let (nu, ni, k) = (5usize, 4usize, 2usize);
        let mut rng = Rng::new(77);
        let users: Vec<f64> = (0..nu * k).map(|_| rng.unit() - 0.5).collect();
        let items: Vec<f64> = (0..ni * k).map(|_| rng.unit() - 0.5).collect();
        let positives = [(0u32, 1u32), (0, 3), (2, 0), (4, 1), (4, 2)];
        let mut by_user = vec![Vec::new(); nu];
        for &(u, i) in &positives {
            by_user[u as usize].push(i);
        }
        let p = Params {
            factors: k,
            reg: 0.3,
            alpha: 10.0,
            iterations: 1,
            seed: 1,
            threads: 1,
        };
        let mut want = 0.0;
        for u in 0..nu {
            for i in 0..ni {
                let s = dot(&users[u * k..(u + 1) * k], &items[i * k..(i + 1) * k]);
                let pos = positives.contains(&(u as u32, i as u32));
                let (pref, conf) = if pos {
                    (1.0, 1.0 + p.alpha)
                } else {
                    (0.0, 1.0)
                };
                want += conf * (pref - s) * (pref - s);
            }
        }
        want += p.reg * (users.iter().chain(&items).map(|v| v * v).sum::<f64>());
        let got = objective(&users, &items, &by_user, &p);
        assert!((got - want).abs() < 1e-9, "{got} against {want}");
        // The trace of a fit ends at the objective of the model it returns.
        let (model, trace) = fit_traced(nu, ni, &positives, &p);
        let mut lists = vec![Vec::new(); nu];
        for &(u, i) in &positives {
            lists[u as usize].push(i);
        }
        let last = objective(&model.users, &model.items, &lists, &p);
        assert_eq!(trace.len(), 1);
        assert!((trace[0] - last).abs() < 1e-12);
    }
}
