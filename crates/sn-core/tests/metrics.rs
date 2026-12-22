#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use sn_core::Metrics;

const GOLDEN: &str = include_str!("golden/metrics_render.txt");

// The expected text in golden/metrics_render.txt, worked out by hand:
//
// - Families sort by name and series by label set, so sn_disk_free_bytes comes first, then sn_escape_total, and the
//   two sn_http_requests_total series follow in label order (status 200, then 500), whichever
//   order or label order they were registered in.
// - sn_http_request_duration_us{route="/feed"} holds 0, 1, 3, 1000 and 70,000,000 us. Bounds
//   are 1, 2, 4, ... 2^26 = 67,108,864. Cumulative counts: le 1 holds 0 and 1 (2); le 2 the
//   same (2); le 4 adds 3 (3); le 8 to le 512 stay 3; le 1024 adds 1000 (4); up to le 2^26
//   stays 4; +Inf adds 70,000,000, which is above 2^26 (5). The sum is
//   0 + 1 + 3 + 1000 + 70,000,000 = 70,001,004.
// - The /a series holds 2 us: le 1 is 0, le 2 onwards is 1, sum 2.
// - sn_metrics_conflicts_total is always present and reads 0 when nothing clashed.
// - The label value a"b\c<newline>d is written a\"b\\c\nd.

/// Registers series in an order that differs from the output order, with label values that
/// need escaping.
fn populated() -> Metrics {
    let metrics = Metrics::new();
    let slow = metrics.histogram("sn_http_request_duration_us", &[("route", "/feed")]);
    let fast = metrics.histogram("sn_http_request_duration_us", &[("route", "/a")]);
    let gauge = metrics.gauge("sn_ws_connections", &[]);
    let disk = metrics.gauge("sn_disk_free_bytes", &[("path", "/srv/media")]);
    let ok = metrics.counter(
        "sn_http_requests_total",
        &[("route", "/feed"), ("status", "200")],
    );
    let bad = metrics.counter(
        "sn_http_requests_total",
        &[("status", "500"), ("route", "/feed")],
    );
    let tricky = metrics.counter("sn_escape_total", &[("v", "a\"b\\c\nd")]);
    let plain = metrics.counter("sn_jobs_dead_total", &[]);

    for micros in [0, 1, 3, 1000, 70_000_000] {
        slow.observe_us(micros);
    }
    fast.observe_us(2);
    disk.set(123_456_789);
    gauge.set(-4);
    gauge.set(12);
    ok.inc();
    ok.add(41);
    // The same name and labels in another order is the same series.
    bad.inc();
    tricky.inc();
    plain.add(0);
    metrics
}

#[test]
fn metrics_render() {
    let metrics = populated();
    let rendered = metrics.render();
    assert_eq!(rendered, GOLDEN.replace("\r\n", "\n"));
    // Rendering twice gives the same text.
    assert_eq!(metrics.render(), rendered);
}

#[test]
fn metrics_same_series_shares_one_value() {
    let metrics = Metrics::new();
    let a = metrics.counter("sn_x_total", &[("k", "v")]);
    let b = metrics.counter("sn_x_total", &[("k", "v")]);
    a.inc();
    b.add(2);
    assert!(metrics.render().contains("sn_x_total{k=\"v\"} 3\n"));
}

#[test]
fn metrics_empty_renders_only_the_conflict_counter() {
    assert_eq!(
        Metrics::new().render(),
        "# TYPE sn_metrics_conflicts_total counter\nsn_metrics_conflicts_total 0\n"
    );
}

/// Each way to register a series that cannot be rendered validly. Every case first registers a
/// good series, so a case that leaves the rest of the output intact can be told apart.
fn trigger(case: usize, m: &Metrics) {
    m.counter("sn_ok_total", &[("k", "v")]).inc();
    match case {
        0 => {
            m.counter("sn_a", &[]).inc();
            m.gauge("sn_a", &[]).set(1);
        }
        1 => {
            m.histogram("sn_h_us", &[("le", "5")]).observe_us(1);
        }
        2 => {
            m.counter("sn_dup_total", &[("a", "1"), ("a", "2")]).inc();
        }
        3 => {
            m.histogram("sn_x", &[]).observe_us(1);
            m.counter("sn_x_count", &[]).inc();
        }
        4 => {
            m.counter("sn_y_sum", &[]).inc();
            m.histogram("sn_y", &[]).observe_us(1);
        }
        5 => {
            m.counter("1bad", &[]).inc();
        }
        6 => {
            m.counter("has-dash_total", &[]).inc();
        }
        7 => {
            m.counter("sn_label_total", &[("bad-key", "v")]).inc();
        }
        8 => {
            m.counter("", &[]).inc();
        }
        9 => {
            m.histogram("sn_z", &[]).observe_us(1);
            m.gauge("sn_z_bucket", &[]).set(1);
        }
        10 => {
            m.histogram("sn_w", &[]).observe_us(1);
            m.histogram("sn_w_count", &[]).observe_us(1);
        }
        11 => {
            m.histogram("sn_v_sum", &[]).observe_us(1);
            m.histogram("sn_v", &[]).observe_us(1);
        }
        12 => {
            m.counter("sn_reserved_total", &[("__name__", "x")]).inc();
        }
        _ => {
            m.histogram("sn_u", &[]).observe_us(1);
            m.histogram("sn_u_bucket", &[("a", "b")]).observe_us(1);
        }
    }
}

const CASES: usize = 14;

/// A strict reading of the exposition: every line is a TYPE line or a sample of a declared
/// family, names and label keys are valid, values are integers, no family is declared twice.
fn assert_strictly_parsable(text: &str) {
    let valid = |s: &str, colon: bool| {
        let mut chars = s.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || (colon && c == ':'))
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || (colon && c == ':'))
    };
    let mut families: Vec<(String, String)> = Vec::new();
    assert!(text.is_empty() || text.ends_with('\n'));
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let (name, kind) = rest.split_once(' ').expect("TYPE has a kind");
            assert!(valid(name, true), "{line}");
            assert!(["counter", "gauge", "histogram"].contains(&kind), "{line}");
            assert!(families.iter().all(|(n, _)| n != name), "twice: {line}");
            families.push((name.to_owned(), kind.to_owned()));
            continue;
        }
        let (series, value) = line.rsplit_once(' ').expect("sample has a value");
        assert!(value.parse::<i64>().is_ok(), "{line}");
        let (name, labels) = match series.split_once('{') {
            Some((name, rest)) => (name, rest.strip_suffix('}').expect("closing brace")),
            None => (series, ""),
        };
        assert!(valid(name, true), "{line}");
        let owner = families.iter().find(|(family, kind)| {
            name == family
                || (kind == "histogram"
                    && ["_bucket", "_sum", "_count"]
                        .iter()
                        .any(|suffix| name == format!("{family}{suffix}")))
        });
        assert!(owner.is_some(), "sample without a TYPE: {line}");
        let mut keys = Vec::new();
        let mut rest = labels;
        while !rest.is_empty() {
            let (key, after) = rest.split_once("=\"").expect("label has a value");
            assert!(valid(key, false), "{line}");
            keys.push(key);
            let mut end = None;
            let mut escaped = false;
            for (i, c) in after.char_indices() {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    end = Some(i);
                    break;
                }
            }
            let end = end.expect("label value closes");
            rest = after[end + 1..].trim_start_matches(',');
        }
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "duplicate label key: {line}");
    }
}

#[test]
fn metrics_the_registry_renders_strictly_parsable_text() {
    assert_strictly_parsable(&populated().render());
}

#[cfg(debug_assertions)]
#[test]
fn metrics_conflicts_are_programming_errors_in_debug() {
    for case in 0..CASES {
        let metrics = Metrics::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            trigger(case, &metrics);
        }));
        assert!(result.is_err(), "case {case} did not assert");
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn metrics_conflicts_are_counted_and_skipped_in_release() {
    for case in 0..CASES {
        let metrics = Metrics::new();
        trigger(case, &metrics);
        let text = metrics.render();
        assert_strictly_parsable(&text);
        assert!(
            text.contains("sn_ok_total{k=\"v\"} 1\n"),
            "case {case}\n{text}"
        );
        assert!(
            text.contains("sn_metrics_conflicts_total 1\n"),
            "case {case}\n{text}"
        );
    }
}

#[test]
fn metrics_counter_add_saturates() {
    let metrics = Metrics::new();
    let c = metrics.counter("sn_sat_total", &[]);
    c.add(5);
    c.add(u64::MAX);
    c.inc();
    assert!(
        metrics
            .render()
            .contains(&format!("sn_sat_total {}\n", u64::MAX))
    );
}

#[test]
fn metrics_histogram_bucket_edges() {
    let metrics = Metrics::new();
    let h = metrics.histogram("sn_h_us", &[]);
    // 2^26 microseconds is the last finite bound; one more is only in +Inf.
    h.observe_us(1 << 26);
    h.observe_us((1 << 26) + 1);
    h.observe_us(u64::MAX);
    let text = metrics.render();
    assert!(text.contains("sn_h_us_bucket{le=\"33554432\"} 0\n"));
    assert!(text.contains("sn_h_us_bucket{le=\"67108864\"} 1\n"));
    assert!(text.contains("sn_h_us_bucket{le=\"+Inf\"} 3\n"));
    assert!(text.contains("sn_h_us_count 3\n"));
    // One observation adds at most 2^40 to the sum, so a wild value cannot wrap it.
    let expected = (1u64 << 26) + ((1 << 26) + 1) + (1 << 40);
    assert!(
        text.contains(&format!("sn_h_us_sum {expected}\n")),
        "{text}"
    );
}

#[test]
fn metrics_concurrent_updates_are_not_lost() {
    let metrics = Metrics::new();
    let counter = metrics.counter("sn_c_total", &[]);
    let hist = metrics.histogram("sn_h_us", &[]);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for n in 0..10_000u64 {
                    counter.inc();
                    hist.observe_us(n % 50);
                }
            });
        }
    });
    let text = metrics.render();
    assert!(text.contains("sn_c_total 80000\n"), "{text}");
    assert!(text.contains("sn_h_us_count 80000\n"), "{text}");
}

/// Wall time per operation on a contended counter, beside a raw `fetch_add`. Run with
/// `cargo test --release -p sn-core --test metrics -- --ignored --nocapture`.
#[test]
#[ignore = "prints timings; run with --release"]
fn metrics_counter_cost_per_op() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    const PER_THREAD: u64 = 2_000_000;
    fn run(threads: usize, op: impl Fn() + Sync) -> f64 {
        let start = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    for _ in 0..PER_THREAD {
                        op();
                    }
                });
            }
        });
        start.elapsed().as_nanos() as f64 / (PER_THREAD as f64 * threads as f64)
    }
    let metrics = Metrics::new();
    let counter = metrics.counter("sn_bench_total", &[]);
    let hist = metrics.histogram("sn_bench_us", &[]);
    let raw = AtomicU64::new(0);
    for threads in [1, 16] {
        let raw_ns = run(threads, || {
            raw.fetch_add(1, Ordering::Relaxed);
        });
        let inc_ns = run(threads, || counter.inc());
        let add_ns = run(threads, || counter.add(3));
        let obs_ns = run(threads, || hist.observe_us(7));
        println!(
            "{threads:>2} threads, wall ns per op: raw fetch_add {raw_ns:.1}, inc {inc_ns:.1}, add {add_ns:.1}, observe_us {obs_ns:.1}"
        );
    }
}

#[test]
fn metrics_saturated_counter_never_reads_lower_under_concurrent_adds() {
    let metrics = Metrics::new();
    let counter = metrics.counter("sn_race_total", &[]);
    counter.add(u64::MAX);
    let read = || -> u64 {
        let text = metrics.render();
        let line = text
            .lines()
            .find(|l| l.starts_with("sn_race_total "))
            .expect("the counter is rendered");
        line.rsplit(' ').next().unwrap().parse().unwrap()
    };
    std::thread::scope(|scope| {
        let writers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    for _ in 0..200_000 {
                        counter.add(u64::MAX);
                    }
                })
            })
            .collect();
        let mut lowest = u64::MAX;
        while !writers.iter().all(|w| w.is_finished()) {
            lowest = lowest.min(read());
        }
        assert_eq!(lowest, u64::MAX, "a saturated counter was read lower");
    });
    assert_eq!(read(), u64::MAX);
}
