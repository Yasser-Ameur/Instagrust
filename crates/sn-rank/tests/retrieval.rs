//! The vector file and the retrieval of the nearest items (DESIGN 4.8.5).

#![cfg_attr(not(feature = "hnsw"), allow(dead_code))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use sn_core::Id;
#[cfg(feature = "hnsw")]
use sn_rank::HnswIndex;
use sn_rank::{
    ExactIndex, ItemIndex, MAX_DIM, MAX_VECTOR_FILE_BYTES, RankError, Retriever, SCAN_CHUNK,
    VectorSet,
};

fn id(v: i64) -> Id {
    Id::from_i64(v)
}

fn set(dim: usize, rows: &[(i64, &[f32])]) -> VectorSet {
    let mut s = VectorSet::new(dim).unwrap();
    for (i, v) in rows {
        s.push(id(*i), v).unwrap();
    }
    s
}

/// A fixed pseudo random stream: the same numbers in every run.
fn lcg(state: &mut u64) -> f32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*state >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
}

fn random_set(n: usize, dim: usize, seed: u64) -> VectorSet {
    let mut st = seed;
    let mut s = VectorSet::new(dim).unwrap();
    for i in 0..n {
        let v: Vec<f32> = (0..dim).map(|_| lcg(&mut st)).collect();
        s.push(id(1000 + i as i64 * 3), &v).unwrap();
    }
    s
}

fn ids(n: &sn_rank::Nearest) -> Vec<i64> {
    n.neighbours.iter().map(|x| x.id.as_i64()).collect()
}

#[test]
fn a_set_round_trips_through_its_bytes() {
    let s = set(
        3,
        &[
            (1, &[1.0, 2.0, 3.0]),
            (5, &[-1.0, 0.5, 0.0]),
            (9, &[0.0, 0.0, 4.0]),
        ],
    );
    let bytes = s.to_bytes();
    assert_eq!(&bytes[..4], b"SNV1");
    assert_eq!(bytes.len(), 4 + 4 + 8 + 3 * (8 + 3 * 4));
    assert_eq!(VectorSet::from_bytes(&bytes).unwrap(), s);
    assert_eq!(s.get(id(5)).unwrap(), &[-1.0, 0.5, 0.0]);
    assert_eq!(s.get(id(6)), None);
    assert_eq!((s.dim(), s.len(), s.is_empty()), (3, 3, false));
}

#[test]
fn a_set_refuses_what_is_not_a_vector() {
    assert!(VectorSet::new(0).is_err());
    assert!(VectorSet::new(MAX_DIM + 1).is_err());
    assert!(VectorSet::new(MAX_DIM).is_ok());
    let mut s = VectorSet::new(2).unwrap();
    assert!(s.push(id(1), &[1.0]).is_err(), "wrong length");
    assert!(s.push(id(1), &[f32::NAN, 1.0]).is_err(), "NaN");
    assert!(s.push(id(1), &[f32::INFINITY, 1.0]).is_err(), "infinite");
    assert!(
        s.push(id(1), &[0.0, 0.0]).is_err(),
        "zero row has no direction"
    );
    assert!(
        s.push(id(1), &[2.0e6, 1.0]).is_err(),
        "too large for the graph's f32 arithmetic"
    );
    assert!(s.push(id(1), &[-2.0e6, 1.0]).is_err());
    s.push(id(5), &[1.0, 0.0]).unwrap();
    assert!(s.push(id(5), &[0.0, 1.0]).is_err(), "repeated id");
    assert!(s.push(id(4), &[0.0, 1.0]).is_err(), "descending id");
    assert_eq!(s.len(), 1, "a refused row leaves the set as it was");
}

#[test]
fn a_file_that_is_not_exactly_a_set_is_refused() {
    let good = set(2, &[(1, &[1.0, 0.0]), (2, &[0.0, 1.0])]).to_bytes();
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        VectorSet::from_bytes(&bad_magic),
        Err(RankError::Vectors(_))
    ));
    assert!(
        VectorSet::from_bytes(&good[..good.len() - 1]).is_err(),
        "cut short"
    );
    let mut longer = good.clone();
    longer.push(0);
    assert!(VectorSet::from_bytes(&longer).is_err(), "trailing byte");
    assert!(VectorSet::from_bytes(&[]).is_err());
    assert!(VectorSet::from_bytes(b"SNV1").is_err());
    // a count of 2^60 rows over a tiny body is refused before anything is allocated
    let mut huge = good[..16].to_vec();
    huge[8..16].copy_from_slice(&(1u64 << 60).to_le_bytes());
    assert!(VectorSet::from_bytes(&huge).is_err());
    // dim 0 and dim above the cap
    let mut zero_dim = good.clone();
    zero_dim[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert!(VectorSet::from_bytes(&zero_dim).is_err());
    let mut big_dim = good.clone();
    big_dim[4..8].copy_from_slice(&(MAX_DIM as u32 + 1).to_le_bytes());
    assert!(VectorSet::from_bytes(&big_dim).is_err());
    // ids out of order in the file
    let mut swapped = good.clone();
    let (a, b) = (16, 16 + 8 + 8);
    let first: Vec<u8> = swapped[a..a + 8].to_vec();
    let second: Vec<u8> = swapped[b..b + 8].to_vec();
    swapped[a..a + 8].copy_from_slice(&second);
    swapped[b..b + 8].copy_from_slice(&first);
    assert!(VectorSet::from_bytes(&swapped).is_err());
}

#[test]
fn a_set_loads_from_a_path_and_a_missing_path_is_an_io_error() {
    let s = set(2, &[(1, &[1.0, 0.0]), (2, &[0.0, 1.0])]);
    let dir = std::env::temp_dir().join(format!("sn-rank-vec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("items.snv");
    std::fs::write(&path, s.to_bytes()).unwrap();
    assert_eq!(VectorSet::load(&path).unwrap(), s);
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    assert!(matches!(VectorSet::load(&path), Err(RankError::Io(_))));
}

#[test]
fn a_vector_file_over_the_size_cap_is_refused_before_it_is_read() {
    assert_eq!(MAX_VECTOR_FILE_BYTES, 256 * 1024 * 1024);
    let dir = std::env::temp_dir().join(format!("sn-rank-vec-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.snv");
    // a size the file says and no content: reading it would allocate that much
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_VECTOR_FILE_BYTES + 1)
        .unwrap();
    let started = std::time::Instant::now();
    let err = VectorSet::load(&path).unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(matches!(err, RankError::Vectors(_)), "{err}");
    assert!(err.to_string().len() < 300, "{err}");
    assert!(err.to_string().contains("268435456"), "{err}");
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

fn square() -> VectorSet {
    set(
        2,
        &[
            (1, &[1.0, 0.0]),
            (2, &[0.0, 1.0]),
            (3, &[1.0, 1.0]),
            (4, &[-1.0, 0.0]),
            (5, &[2.0, 0.0]),
        ],
    )
}

#[test]
fn the_exact_index_orders_by_cosine_and_ties_go_to_the_lower_id() {
    let idx = ExactIndex::new(square());
    let near = idx.nearest(&[1.0, 0.1], 5);
    assert!(near.exact);
    // 1 and 5 point the same way: equal similarity, the lower id first; then (1,1), (0,1), (-1,0)
    assert_eq!(ids(&near), vec![1, 5, 3, 2, 4]);
    let s: Vec<f64> = near.neighbours.iter().map(|n| n.similarity).collect();
    assert!((s[0] - 1.0 / 1.01f64.sqrt()).abs() < 1e-6, "{s:?}");
    assert_eq!(s[0], s[1]);
    assert!((s[2] - 1.1 / (2.0f64.sqrt() * 1.01f64.sqrt())).abs() < 1e-6);
    assert!(s[4] < 0.0);
    assert_eq!(ids(&idx.nearest(&[1.0, 0.1], 2)), vec![1, 5]);
}

#[test]
fn the_exact_index_takes_any_k_and_refuses_a_wrong_query() {
    let idx = ExactIndex::new(square());
    assert_eq!(idx.nearest(&[1.0, 0.0], 100).neighbours.len(), 5);
    assert!(idx.nearest(&[1.0, 0.0], 0).neighbours.is_empty());
    assert!(idx.nearest(&[1.0], 3).neighbours.is_empty(), "wrong length");
    assert!(
        idx.nearest(&[0.0, 0.0], 3).neighbours.is_empty(),
        "no direction"
    );
    assert!(idx.nearest(&[f32::NAN, 1.0], 3).neighbours.is_empty());
    assert!(
        idx.nearest(&[3.0e6, 1.0], 3).neighbours.is_empty(),
        "as large as a set refuses"
    );
    let empty = ExactIndex::new(VectorSet::new(2).unwrap());
    assert!(empty.nearest(&[1.0, 0.0], 3).neighbours.is_empty());
    assert_eq!((idx.len(), idx.dim(), idx.is_empty()), (5, 2, false));
}

#[test]
#[cfg(feature = "hnsw")]
fn the_graph_index_answers_like_the_exact_one_on_a_small_set() {
    let items = square();
    let hnsw = HnswIndex::build(items.clone()).unwrap();
    let exact = ExactIndex::new(items);
    let a = hnsw.nearest(&[1.0, 0.1], 5);
    let b = exact.nearest(&[1.0, 0.1], 5);
    assert_eq!(ids(&a), ids(&b));
    assert_eq!(a.neighbours, b.neighbours, "same similarity numbers too");
    assert_eq!(
        hnsw.nearest(&[1.0, 0.1], 50).neighbours.len(),
        5,
        "k above len gives them all"
    );
    assert!(hnsw.nearest(&[1.0, 0.1], 0).neighbours.is_empty());
    assert!(hnsw.nearest(&[1.0], 2).neighbours.is_empty());
}

#[test]
#[cfg(feature = "hnsw")]
fn the_graph_index_finds_nearly_all_true_neighbours_and_reports_true_similarity() {
    let items = random_set(600, 8, 7);
    let hnsw = HnswIndex::build(items.clone()).unwrap();
    let exact = ExactIndex::new(items.clone());
    let mut st = 99u64;
    let (mut hit, mut total) = (0usize, 0usize);
    for _ in 0..30 {
        let q: Vec<f32> = (0..8).map(|_| lcg(&mut st)).collect();
        let got = hnsw.nearest(&q, 10);
        let want = exact.nearest(&q, 10);
        assert_eq!(got.neighbours.len(), 10);
        // sorted by the stated rule, no repeat, similarity is the exact figure of that id
        for w in got.neighbours.windows(2) {
            assert!(
                w[0].similarity > w[1].similarity
                    || (w[0].similarity == w[1].similarity && w[0].id < w[1].id)
            );
        }
        let truth = exact.nearest(&q, 600);
        for n in &got.neighbours {
            let t = truth.neighbours.iter().find(|t| t.id == n.id).unwrap();
            assert_eq!(t.similarity, n.similarity);
        }
        hit += got
            .neighbours
            .iter()
            .filter(|n| want.neighbours.iter().any(|w| w.id == n.id))
            .count();
        total += 10;
    }
    assert!(
        hit * 100 >= total * 90,
        "recall {hit}/{total} is under 90 percent"
    );
}

#[test]
#[cfg(feature = "hnsw")]
fn one_file_builds_one_graph() {
    let a = HnswIndex::build(random_set(400, 6, 3)).unwrap();
    let b = HnswIndex::build(random_set(400, 6, 3)).unwrap();
    let mut st = 5u64;
    for _ in 0..25 {
        let q: Vec<f32> = (0..6).map(|_| lcg(&mut st)).collect();
        assert_eq!(a.nearest(&q, 15), b.nearest(&q, 15));
    }
}

#[test]
#[cfg(feature = "hnsw")]
fn a_k_above_the_item_count_is_clamped_in_both_indexes() {
    let graph = HnswIndex::build(square()).unwrap();
    let exact = ExactIndex::new(square());
    for k in [5, 6, 1_000, 100_000_000, usize::MAX / 4 + 1, usize::MAX] {
        let got = graph.nearest(&[1.0, 0.1], k);
        assert_eq!(got.neighbours.len(), 5, "graph, k = {k}");
        assert_eq!(ids(&got), ids(&exact.nearest(&[1.0, 0.1], k)), "k = {k}");
        assert_eq!(
            exact.nearest(&[1.0, 0.1], k).neighbours.len(),
            5,
            "exact, k = {k}"
        );
    }
}

#[test]
#[cfg(feature = "hnsw")]
fn the_graph_index_can_return_every_item_it_was_built_from() {
    let items = random_set(1000, 32, 61);
    let graph = HnswIndex::build(items.clone()).unwrap();
    let mut lost = Vec::new();
    for n in 0..1000 {
        let i = id(1000 + n * 3);
        let got = graph.nearest(items.get(i).unwrap(), 3);
        if got.neighbours.first().map(|x| x.id) != Some(i) {
            lost.push(i.as_i64());
        }
    }
    assert!(
        lost.is_empty(),
        "{} items are not their own nearest: {lost:?}",
        lost.len()
    );
}

#[test]
#[cfg(feature = "hnsw")]
fn the_graph_index_of_nothing_answers_nothing() {
    let h = HnswIndex::build(VectorSet::new(4).unwrap()).unwrap();
    assert!(h.nearest(&[1.0, 0.0, 0.0, 0.0], 5).neighbours.is_empty());
    assert!(h.is_empty());
}

#[test]
fn a_viewer_with_a_vector_gets_neighbours_and_one_without_gets_none() {
    let users = set(2, &[(10, &[1.0, 0.1]), (20, &[0.0, 1.0])]);
    let r = Retriever::new(users, Box::new(ExactIndex::new(square()))).unwrap();
    let got = r.for_viewer(id(10), 3).unwrap();
    assert_eq!(ids(&got), vec![1, 5, 3]);
    assert_eq!(ids(&r.for_viewer(id(20), 1).unwrap()), vec![2]);
    assert!(
        r.for_viewer(id(30), 3).is_none(),
        "no vector: the timeline alone"
    );
}

#[test]
fn a_retriever_refuses_vectors_of_two_sizes() {
    let users = set(3, &[(10, &[1.0, 0.1, 0.0])]);
    let err = Retriever::new(users, Box::new(ExactIndex::new(square())));
    assert!(matches!(err, Err(RankError::Vectors(_))));
}

#[test]
fn a_scan_told_to_stop_gives_up_and_a_scan_left_alone_is_the_plain_one() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // More rows than one chunk of the scan, so the flag is read before the work is done.
    let idx = ExactIndex::new(random_set(SCAN_CHUNK * 3 + 17, 8, 5));
    let query = [0.3f32, -0.2, 0.9, 0.1, -0.7, 0.4, 0.0, 0.5];
    let stop = AtomicBool::new(false);
    let plain = idx.nearest(&query, 10);
    assert_eq!(idx.nearest_until(&query, 10, &stop), plain);
    stop.store(true, Ordering::SeqCst);
    let told = idx.nearest_until(&query, 10, &stop);
    assert!(told.neighbours.is_empty(), "a stopped scan returns nothing");
}

#[test]
fn a_retriever_passes_the_stop_to_its_index() {
    use std::sync::atomic::AtomicBool;
    let items = random_set(SCAN_CHUNK + 5, 4, 9);
    let users = set(4, &[(42, &[0.5, 0.5, 0.1, 0.1])]);
    let r = Retriever::new(users, Box::new(ExactIndex::new(items))).unwrap();
    let go = AtomicBool::new(false);
    assert_eq!(r.for_viewer_until(id(42), 5, &go), r.for_viewer(id(42), 5));
    let stop = AtomicBool::new(true);
    let told = r.for_viewer_until(id(42), 5, &stop).unwrap();
    assert!(told.neighbours.is_empty());
    assert!(r.for_viewer_until(id(1), 5, &go).is_none(), "no vector");
}
