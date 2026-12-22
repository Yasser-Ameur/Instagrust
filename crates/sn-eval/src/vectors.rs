//! User and item vectors for stage 2 retrieval (DESIGN 4.8.5): iALS trained on the positives of
//! the log, and the vector file `sn-rank` reads.
//!
//! The file layout is in DESIGN 4.8.5 ("Vector files"): a 24 byte header (`SNV1`, version, kind,
//! dim, count) and then `count` records of an i64 id and `dim` f32 values, all little endian,
//! ids strictly ascending, no footer. A user or item with no positive interaction has no record.

use crate::ials::{self, Params};

pub const MAGIC: [u8; 4] = *b"SNV1";
pub const VERSION: u32 = 1;
pub const HEADER_LEN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    User = 1,
    Item = 2,
}

/// The vectors of one side, in memory. `values` holds `ids.len() * dim` numbers, row after row.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorFile {
    pub kind: Kind,
    pub dim: u32,
    /// Strictly ascending.
    pub ids: Vec<i64>,
    pub values: Vec<f32>,
}

impl VectorFile {
    /// The vector of `id`, or None when the file has none: no positive interaction, or an id the
    /// training never saw.
    pub fn get(&self, id: i64) -> Option<&[f32]> {
        let at = self.ids.binary_search(&id).ok()?;
        let dim = self.dim as usize;
        self.values.get(at * dim..(at + 1) * dim)
    }

    /// The bytes of the file. Fails when the file would not read back: a dimension of 0, ids
    /// that do not ascend, a count of values that is not `ids * dim`, or a value that is not
    /// finite.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let dim = self.dim as usize;
        let mut out = Vec::with_capacity(HEADER_LEN + self.ids.len() * (8 + 4 * dim));
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.kind as u32).to_le_bytes());
        out.extend_from_slice(&self.dim.to_le_bytes());
        out.extend_from_slice(&(self.ids.len() as u64).to_le_bytes());
        for (id, row) in self.ids.iter().zip(self.values.chunks_exact(dim)) {
            out.extend_from_slice(&id.to_le_bytes());
            for v in row {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Ok(out)
    }

    fn check(&self) -> Result<(), String> {
        if self.dim == 0 {
            return Err("a dimension of 0".into());
        }
        if self.values.len() != self.ids.len() * self.dim as usize {
            return Err(format!(
                "{} values for {} ids of dimension {}",
                self.values.len(),
                self.ids.len(),
                self.dim
            ));
        }
        if !ascending(&self.ids) {
            return Err("ids are not strictly ascending".into());
        }
        if self.values.iter().any(|v| !v.is_finite()) {
            return Err("a value is not finite".into());
        }
        Ok(())
    }

    /// Reads a file, whole or not at all.
    pub fn from_bytes(bytes: &[u8]) -> Result<VectorFile, String> {
        let header = bytes.get(..HEADER_LEN).ok_or_else(|| {
            format!(
                "{} bytes is shorter than the {HEADER_LEN} byte header",
                bytes.len()
            )
        })?;
        if header.get(..4) != Some(&MAGIC[..]) {
            return Err("not a vector file: the magic is not SNV1".into());
        }
        let u32_at = |at: usize| {
            header
                .get(at..at + 4)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map(u32::from_le_bytes)
                .unwrap_or(0)
        };
        let version = u32_at(4);
        if version != VERSION {
            return Err(format!("unknown version {version}"));
        }
        let kind = match u32_at(8) {
            1 => Kind::User,
            2 => Kind::Item,
            other => return Err(format!("unknown kind {other}")),
        };
        let dim = u32_at(12);
        if dim == 0 {
            return Err("a dimension of 0".into());
        }
        let count = header
            .get(16..24)
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .map(u64::from_le_bytes)
            .unwrap_or(0);
        let record = 8 + 4 * dim as usize;
        // The length is checked before anything is allocated from the count.
        let want = usize::try_from(count)
            .ok()
            .and_then(|c| c.checked_mul(record))
            .and_then(|n| n.checked_add(HEADER_LEN));
        if want != Some(bytes.len()) {
            return Err(format!(
                "{} bytes where the header says {count} records of dimension {dim}",
                bytes.len()
            ));
        }
        let mut ids = Vec::with_capacity(count as usize);
        let mut values = Vec::with_capacity(count as usize * dim as usize);
        for rec in bytes
            .get(HEADER_LEN..)
            .unwrap_or_default()
            .chunks_exact(record)
        {
            let (id, row) = rec.split_at(8);
            ids.push(i64::from_le_bytes(
                <[u8; 8]>::try_from(id).map_err(|e| e.to_string())?,
            ));
            values.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|v| f32::from_le_bytes(*v)),
            );
        }
        let file = VectorFile {
            kind,
            dim,
            ids,
            values,
        };
        file.check()?;
        Ok(file)
    }
}

fn ascending(ids: &[i64]) -> bool {
    ids.windows(2).all(|w| matches!(w, [a, b] if a < b))
}

/// Trains on the positives of our own log (`dataset` must be `own`) in `data` and writes
/// `user_vectors.snv` and `item_vectors.snv` into `out`. Returns the lines to print: how many
/// vectors each file holds and the objective after the first and the last sweep (a number about
/// the fit, not about quality). A folder marked synthetic is only written to a folder whose name
/// says synthetic, as `run` does.
pub fn train_dataset(
    dataset: &str,
    data: &std::path::Path,
    out: &std::path::Path,
    p: &Params,
) -> Result<Vec<String>, String> {
    if dataset != "own" {
        return Err(format!(
            "vectors are trained on our own log, not {dataset:?}"
        ));
    }
    let ds = crate::data::load(dataset, data)?;
    let out_name = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if ds.synthetic.is_some() && !out_name.contains("synthetic") {
        return Err(format!(
            "{} holds generated data; write its vectors to a folder whose name says synthetic",
            data.display()
        ));
    }
    let [part] = ds.parts.as_slice() else {
        return Err("the own log is expected to be one part".into());
    };
    let positives = crate::eval::positive_pairs(&part.interactions);
    let t = train(&part.user_ids, &part.item_ids, &positives, p)?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (name, file) in [
        ("user_vectors.snv", &t.users),
        ("item_vectors.snv", &t.items),
    ] {
        let path = out.join(name);
        std::fs::write(&path, file.to_bytes()?).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let sweep = |v: Option<&f64>| v.map_or("n/a".to_string(), |x| format!("{x:.4}"));
    Ok(vec![
        format!(
            "{} user vectors of {} users, {} item vectors of {} items, {} factors",
            t.users.ids.len(),
            part.users,
            t.items.ids.len(),
            part.items,
            p.factors
        ),
        format!(
            "iALS objective after the first sweep {}, after the last {}",
            sweep(t.sweep_errors.first()),
            sweep(t.sweep_errors.last())
        ),
    ])
}

/// What a training run produced.
pub struct Trained {
    pub users: VectorFile,
    pub items: VectorFile,
    /// The iALS objective after each sweep; it falls with every sweep.
    pub sweep_errors: Vec<f64>,
}

/// Trains on `positives`, pairs of indices into `user_ids` and `item_ids`, and keeps only the
/// users and items that have at least one positive. Both id lists must be strictly ascending (a
/// dataset's dense order is the order of its ids). A user or item with no positive is left out,
/// never given a zero vector.
pub fn train(
    user_ids: &[i64],
    item_ids: &[i64],
    positives: &[(u32, u32)],
    p: &Params,
) -> Result<Trained, String> {
    if p.factors == 0 {
        return Err("the number of factors must be at least 1".into());
    }
    let dim = u32::try_from(p.factors).map_err(|_| "too many factors".to_string())?;
    for (name, ids) in [("user", user_ids), ("item", item_ids)] {
        if !ascending(ids) {
            return Err(format!("{name} ids are not strictly ascending"));
        }
    }
    let (model, sweep_errors) = ials::fit_traced(user_ids.len(), item_ids.len(), positives, p);
    let side = |kind: Kind, ids: &[i64], rows: &[f64], has: Vec<bool>| {
        let mut file = VectorFile {
            kind,
            dim,
            ids: Vec::new(),
            values: Vec::new(),
        };
        for ((id, row), keep) in ids.iter().zip(rows.chunks_exact(p.factors)).zip(has) {
            if keep {
                file.ids.push(*id);
                file.values.extend(row.iter().map(|v| *v as f32));
            }
        }
        file
    };
    let mut has_user = vec![false; user_ids.len()];
    let mut has_item = vec![false; item_ids.len()];
    for &(u, i) in positives {
        if let Some(h) = has_user.get_mut(u as usize) {
            *h = true;
        }
        if let Some(h) = has_item.get_mut(i as usize) {
            *h = true;
        }
    }
    let users = side(Kind::User, user_ids, &model.users, has_user);
    let items = side(Kind::Item, item_ids, &model.items, has_item);
    users.check()?;
    items.check()?;
    Ok(Trained {
        users,
        items,
        sweep_errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn params(factors: usize, iterations: usize, threads: usize) -> Params {
        Params {
            factors,
            reg: 0.1,
            alpha: 10.0,
            iterations,
            seed: 11,
            threads,
        }
    }

    fn file(kind: Kind, ids: &[i64], values: &[f32], dim: u32) -> VectorFile {
        VectorFile {
            kind,
            dim,
            ids: ids.to_vec(),
            values: values.to_vec(),
        }
    }

    #[test]
    fn the_layout_is_the_one_in_the_design() {
        // Two records of dimension 2, an item file: 24 + 2 * (8 + 8) = 56 bytes.
        let f = file(Kind::Item, &[-5, 9], &[1.0, -2.5, 0.0, 3.0], 2);
        let b = f.to_bytes().unwrap();
        let mut want = Vec::new();
        want.extend_from_slice(b"SNV1");
        want.extend_from_slice(&[1, 0, 0, 0]); // version 1
        want.extend_from_slice(&[2, 0, 0, 0]); // kind item
        want.extend_from_slice(&[2, 0, 0, 0]); // dim 2
        want.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0]); // count 2
        want.extend_from_slice(&(-5i64).to_le_bytes());
        want.extend_from_slice(&1.0f32.to_le_bytes());
        want.extend_from_slice(&(-2.5f32).to_le_bytes());
        want.extend_from_slice(&9i64.to_le_bytes());
        want.extend_from_slice(&0.0f32.to_le_bytes());
        want.extend_from_slice(&3.0f32.to_le_bytes());
        assert_eq!(b, want);
        assert_eq!(b.len(), 56);
        assert_eq!(b[..4], *b"SNV1");
        // 1.0f32 is 0x3f800000, little endian 00 00 80 3f.
        assert_eq!(b[32..36], [0, 0, 0x80, 0x3f]);
    }

    #[test]
    fn a_file_reads_back_bit_for_bit() {
        // Values chosen for their bit patterns: signed zero, the smallest subnormal, the largest
        // and smallest finite numbers, a third that has no exact binary form.
        let values = [
            -0.0f32,
            0.0,
            f32::from_bits(1),
            f32::MAX,
            f32::MIN,
            f32::MIN_POSITIVE,
            1.0 / 3.0,
            -1.0e-30,
        ];
        let f = file(Kind::User, &[i64::MIN, -1, 0, i64::MAX], &values, 2);
        let b = f.to_bytes().unwrap();
        let back = VectorFile::from_bytes(&b).unwrap();
        assert_eq!(back.kind, Kind::User);
        assert_eq!(back.ids, f.ids);
        let bits = |v: &VectorFile| v.values.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&back), bits(&f));
        assert_eq!(
            back.to_bytes().unwrap(),
            b,
            "writing what was read gives the same bytes"
        );
        assert_eq!(back.get(-1).unwrap(), &values[2..4]);
        assert!(back.get(5).is_none());
        // An empty file is a header alone and reads back.
        let empty = file(Kind::Item, &[], &[], 3);
        let b = empty.to_bytes().unwrap();
        assert_eq!(b.len(), HEADER_LEN);
        assert_eq!(VectorFile::from_bytes(&b).unwrap(), empty);
    }

    #[test]
    fn a_reader_refuses_what_the_design_lists() {
        let good = file(Kind::User, &[1, 2], &[1.0, 2.0, 3.0, 4.0], 2)
            .to_bytes()
            .unwrap();
        assert!(VectorFile::from_bytes(&good).is_ok());
        let with = |at: usize, v: &[u8]| {
            let mut b = good.clone();
            b[at..at + v.len()].copy_from_slice(v);
            b
        };
        let refused = |b: Vec<u8>, needle: &str| {
            let e = VectorFile::from_bytes(&b).unwrap_err();
            assert!(e.contains(needle), "{e:?} lacks {needle:?}");
        };
        refused(with(0, b"SNV2"), "magic");
        refused(with(4, &[2, 0, 0, 0]), "version");
        refused(with(8, &[0, 0, 0, 0]), "kind");
        refused(with(8, &[3, 0, 0, 0]), "kind");
        refused(with(12, &[0, 0, 0, 0]), "dimension of 0");
        refused(good[..good.len() - 1].to_vec(), "bytes");
        refused([good.clone(), vec![0]].concat(), "bytes");
        refused(good[..10].to_vec(), "shorter");
        refused(Vec::new(), "shorter");
        // A count that would overflow the length arithmetic, with nothing allocated for it.
        refused(with(16, &u64::MAX.to_le_bytes()), "bytes");
        // Ids equal, then descending.
        refused(with(24 + 16, &1i64.to_le_bytes()), "ascending");
        refused(with(24 + 16, &0i64.to_le_bytes()), "ascending");
        // A value that is not finite.
        refused(with(32, &f32::NAN.to_le_bytes()), "finite");
        refused(with(32, &f32::INFINITY.to_le_bytes()), "finite");
        // The writer refuses the same things.
        assert!(file(Kind::User, &[2, 1], &[0.0; 2], 1).to_bytes().is_err());
        assert!(file(Kind::User, &[1], &[f32::NAN], 1).to_bytes().is_err());
        assert!(file(Kind::User, &[1], &[0.0], 0).to_bytes().is_err());
        assert!(file(Kind::User, &[1], &[0.0, 1.0], 1).to_bytes().is_err());
    }

    /// Three groups of 20 users and 20 items; a user likes each item of its own group with
    /// probability one half and no item of another group. Rank 3 by construction.
    fn planted() -> (Vec<i64>, Vec<i64>, Vec<(u32, u32)>) {
        let mut rng = Rng::new(21);
        let mut pairs = Vec::new();
        for u in 0..60u32 {
            for i in 0..60u32 {
                if u / 20 == i / 20 && rng.unit() < 0.5 {
                    pairs.push((u, i));
                }
            }
        }
        // Original ids are not the dense indices, and ascend with them.
        (
            (0..60).map(|u| 1000 + 7 * u).collect(),
            (0..60).map(|i| 50 + 3 * i).collect(),
            pairs,
        )
    }

    #[test]
    fn the_error_falls_each_sweep_and_planted_neighbours_are_found() {
        let (users, items, pairs) = planted();
        let t = train(&users, &items, &pairs, &params(3, 8, 1)).unwrap();
        let e = &t.sweep_errors;
        assert_eq!(e.len(), 8);
        for w in e.windows(2) {
            assert!(w[1] < w[0], "the error did not fall: {e:?}");
        }
        assert!(e[7] < 0.6 * e[0], "{e:?}");
        // Every item has a vector and its nearest neighbours by cosine are of its own group.
        assert_eq!(t.items.ids.len(), 60);
        let cos = |a: &[f32], b: &[f32]| {
            let d: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
            d / (n(a) * n(b))
        };
        for (at, id) in t.items.ids.iter().enumerate() {
            let me = t.items.get(*id).unwrap();
            let mut others: Vec<(f32, usize)> = t
                .items
                .ids
                .iter()
                .enumerate()
                .filter(|(o, _)| *o != at)
                .map(|(o, oid)| (cos(me, t.items.get(*oid).unwrap()), o))
                .collect();
            others.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, o) in others.iter().take(5) {
                assert_eq!(
                    o / 20,
                    at / 20,
                    "item {at} has a neighbour of another group"
                );
            }
        }
        // And a user's vector scores its own group's items above the others'.
        let u0 = t.users.get(users[0]).unwrap();
        let score = |item: usize| -> f32 {
            t.items
                .get(items[item])
                .unwrap()
                .iter()
                .zip(u0)
                .map(|(a, b)| a * b)
                .sum()
        };
        let own: f32 = (0..20).map(score).sum::<f32>() / 20.0;
        let other: f32 = (20..60).map(score).sum::<f32>() / 40.0;
        assert!(own > 0.5 && other.abs() < 0.2, "own {own}, other {other}");
    }

    #[test]
    fn a_user_or_item_with_no_positive_gets_no_vector() {
        // Four users and three items; user index 2 and 3 and item index 2 never have a positive.
        let users = [10, 20, 30, 40];
        let items = [1, 2, 3];
        let t = train(
            &users,
            &items,
            &[(0, 0), (0, 1), (1, 1), (1, 1)],
            &params(2, 5, 1),
        )
        .unwrap();
        assert_eq!(t.users.ids, [10, 20]);
        assert_eq!(t.items.ids, [1, 2]);
        assert!(t.users.get(30).is_none() && t.users.get(40).is_none());
        assert!(t.items.get(3).is_none());
        assert_eq!(t.users.values.len(), 2 * 2);
        // The ones that have a positive have a vector that is not all zero.
        assert!(t.users.get(10).unwrap().iter().any(|v| *v != 0.0));
        // Nothing at all to learn from: empty files, which still read back.
        let none = train(&users, &items, &[], &params(2, 3, 1)).unwrap();
        assert!(none.users.ids.is_empty() && none.items.ids.is_empty());
        VectorFile::from_bytes(&none.users.to_bytes().unwrap()).unwrap();
    }

    #[test]
    fn training_is_deterministic_under_a_seed() {
        let (users, items, pairs) = planted();
        let a = train(&users, &items, &pairs, &params(4, 4, 1)).unwrap();
        let b = train(&users, &items, &pairs, &params(4, 4, 1)).unwrap();
        let c = train(&users, &items, &pairs, &params(4, 4, 3)).unwrap();
        let bytes = |t: &Trained| (t.users.to_bytes().unwrap(), t.items.to_bytes().unwrap());
        assert_eq!(bytes(&a), bytes(&b), "the same seed writes the same bytes");
        assert_eq!(bytes(&a), bytes(&c), "the thread count changes nothing");
        let other = Params {
            seed: 12,
            ..params(4, 4, 1)
        };
        let d = train(&users, &items, &pairs, &other).unwrap();
        assert_ne!(bytes(&a), bytes(&d), "another seed starts elsewhere");
    }

    #[test]
    fn ids_must_ascend_and_factors_be_positive() {
        assert!(train(&[2, 1], &[1], &[], &params(2, 1, 1)).is_err());
        assert!(train(&[1], &[3, 3], &[], &params(2, 1, 1)).is_err());
        assert!(train(&[1], &[1], &[], &params(0, 1, 1)).is_err());
    }
}
