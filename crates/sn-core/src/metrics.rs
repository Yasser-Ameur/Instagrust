//! A small metrics registry that renders the Prometheus text exposition format.
//!
//! Registering a series takes a lock; updating one does not. A handle holds an `Arc` to atomics,
//! so `inc`, `add`, `set` and `observe_us` are lock free relaxed atomic operations and callers on
//! a hot path keep the handle they registered once. Looking up an existing series takes the read
//! lock and allocates nothing when the labels are given in key order (otherwise one small copy
//! is sorted). Names are written in full by the caller.
//!
//! `render` reads each atomic on its own: a histogram's buckets, `_sum` and `_count` are not a
//! common snapshot, so a scrape taken during traffic can show a sum slightly ahead or behind its
//! count. Each observation adds at most 2^40 microseconds to `_sum`.
//!
//! A series that cannot be rendered validly (a bad name or label key, the label `le` on a
//! histogram, a repeated label key, a name used for two types, a name that collides with a
//! histogram's `_bucket`, `_sum` or `_count`) is a programming error: it asserts in debug builds.
//! In release builds the call returns a handle that is not rendered and counts the call in
//! `sn_metrics_conflicts_total`, which `render` always shows.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

type Labels = Vec<(&'static str, &'static str)>;

/// Finite bucket bounds are `2^0 ..= 2^BUCKET_BITS` microseconds (1 us to about 67 s); one more
/// slot counts everything above.
const BUCKET_BITS: usize = 26;
const SLOTS: usize = BUCKET_BITS + 2;
/// The most one observation adds to a histogram's sum.
const MAX_OBSERVATION_US: u64 = 1 << 40;
/// A counter or sum at or above this renders as `u64::MAX`. Values below it are exact, so the
/// range is 63 bits, and the common add is one `fetch_add` with no compare and swap loop; the
/// writer that sees the limit crossed stores `SATURATED`, which leaves room for later small adds
/// so the value never wraps back to a small number (see `saturating_add`).
const SATURATION_LIMIT: u64 = 1 << 63;
const SATURATED: u64 = SATURATION_LIMIT + (SATURATION_LIMIT >> 1);

/// The largest add that takes the plain `fetch_add` path.
const SMALL_ADD: u64 = 1 << 40;

/// `fetch_add` that saturates (see `SATURATION_LIMIT`).
///
/// A small add (at most 2^40, which covers `inc` and every histogram observation) is one
/// `fetch_add`. If it crosses the limit, the writer stores `SATURATED`. Until that store lands the
/// value is above the limit and shows as `u64::MAX`, and it cannot wrap: after the limit it sits
/// at most 2^62 below the top of the range, and each writer has one add in flight, so wrapping
/// would take 2^22 threads. A larger add could wrap on its own, so it takes a compare and swap
/// that caps the value at `SATURATED`; it is rare, and only the common path is kept free of
/// the loop.
fn saturating_add(cell: &AtomicU64, n: u64) {
    if n <= SMALL_ADD {
        let before = cell.fetch_add(n, Ordering::Relaxed);
        // `before` below the limit plus a small `n` cannot overflow.
        if before >= SATURATION_LIMIT || before + n >= SATURATION_LIMIT {
            cell.store(SATURATED, Ordering::Relaxed);
        }
    } else {
        let _ = cell.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(
                if v >= SATURATION_LIMIT || v.saturating_add(n) >= SATURATION_LIMIT {
                    SATURATED
                } else {
                    v + n
                },
            )
        });
    }
}

/// What a counter or sum shows: the stored value, or `u64::MAX` once saturated.
fn shown(cell: &AtomicU64) -> u64 {
    let v = cell.load(Ordering::Relaxed);
    if v >= SATURATION_LIMIT { u64::MAX } else { v }
}
const CONFLICTS: &str = "sn_metrics_conflicts_total";

struct HistogramData {
    /// Observations per bucket, not cumulative; the last slot is above the last finite bound.
    slots: [AtomicU64; SLOTS],
    sum_us: AtomicU64,
}

impl HistogramData {
    fn new() -> HistogramData {
        HistogramData {
            slots: std::array::from_fn(|_| AtomicU64::new(0)),
            sum_us: AtomicU64::new(0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Counter,
    Gauge,
    Histogram,
}

#[derive(Clone)]
enum Series {
    Counter(Arc<AtomicU64>),
    Gauge(Arc<AtomicI64>),
    Histogram(Arc<HistogramData>),
}

impl Series {
    fn new(kind: Kind) -> Series {
        match kind {
            Kind::Counter => Series::Counter(Arc::default()),
            Kind::Gauge => Series::Gauge(Arc::default()),
            Kind::Histogram => Series::Histogram(Arc::new(HistogramData::new())),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Series::Counter(_) => Kind::Counter,
            Series::Gauge(_) => Kind::Gauge,
            Series::Histogram(_) => Kind::Histogram,
        }
    }

    fn type_name(&self) -> &'static str {
        match self.kind() {
            Kind::Counter => "counter",
            Kind::Gauge => "gauge",
            Kind::Histogram => "histogram",
        }
    }
}

type Family = BTreeMap<Labels, Series>;

struct Inner {
    families: RwLock<BTreeMap<&'static str, Family>>,
    conflicts: Arc<AtomicU64>,
}

/// The registry. Cloning shares it.
#[derive(Clone)]
pub struct Metrics {
    inner: Arc<Inner>,
}

impl Default for Metrics {
    fn default() -> Metrics {
        Metrics::new()
    }
}

/// A monotonic count.
#[derive(Clone)]
pub struct Counter(Arc<AtomicU64>);

/// A value that goes up and down.
#[derive(Clone)]
pub struct Gauge(Arc<AtomicI64>);

/// A distribution of durations in microseconds with fixed power of two buckets.
#[derive(Clone)]
pub struct Histogram(Arc<HistogramData>);

impl Counter {
    pub fn inc(&self) {
        self.add(1);
    }

    /// Adds `n`; the counter shows `u64::MAX` once it passes 2^63 and stays there.
    pub fn add(&self, n: u64) {
        saturating_add(&self.0, n);
    }
}

impl Gauge {
    pub fn set(&self, v: i64) {
        self.0.store(v, Ordering::Relaxed);
    }
}

impl Histogram {
    /// Counts one observation: one atomic add for its bucket and one for the sum.
    pub fn observe_us(&self, micros: u64) {
        // The smallest k with micros <= 2^k, so a value on a bound lands in that bound's bucket.
        let k = if micros <= 1 {
            0
        } else {
            (u64::BITS - (micros - 1).leading_zeros()) as usize
        };
        if let Some(slot) = self.0.slots.get(k.min(SLOTS - 1)) {
            slot.fetch_add(1, Ordering::Relaxed);
        }
        saturating_add(&self.0.sum_us, micros.min(MAX_OBSERVATION_US));
    }
}

/// `[a-zA-Z_][a-zA-Z0-9_]*`, and with `colon` also `:` anywhere.
fn valid_name(s: &str, colon: bool) -> bool {
    let ok = |c: char, first: bool| {
        c.is_ascii_alphabetic() || c == '_' || (colon && c == ':') || (!first && c.is_ascii_digit())
    };
    let mut chars = s.chars();
    chars.next().is_some_and(|c| ok(c, true)) && chars.all(|c| ok(c, false))
}

const HISTOGRAM_SUFFIXES: [&str; 3] = ["_bucket", "_sum", "_count"];

impl Metrics {
    pub fn new() -> Metrics {
        let conflicts = Arc::new(AtomicU64::new(0));
        let mut families = BTreeMap::new();
        let mut family = Family::new();
        family.insert(Vec::new(), Series::Counter(conflicts.clone()));
        families.insert(CONFLICTS, family);
        Metrics {
            inner: Arc::new(Inner {
                families: RwLock::new(families),
                conflicts,
            }),
        }
    }

    /// The counter for `name` and `labels`, created at zero on first use. The same name and
    /// labels, in any label order, give handles to one value.
    pub fn counter(&self, name: &'static str, labels: &[(&'static str, &'static str)]) -> Counter {
        match self.series(name, labels, Kind::Counter) {
            Some(Series::Counter(c)) => Counter(c),
            _ => Counter(Arc::default()),
        }
    }

    /// The histogram for `name` and `labels`; see [`Metrics::counter`].
    pub fn histogram(
        &self,
        name: &'static str,
        labels: &[(&'static str, &'static str)],
    ) -> Histogram {
        match self.series(name, labels, Kind::Histogram) {
            Some(Series::Histogram(h)) => Histogram(h),
            _ => Histogram(Arc::new(HistogramData::new())),
        }
    }

    /// The gauge for `name` and `labels`; see [`Metrics::counter`].
    pub fn gauge(&self, name: &'static str, labels: &[(&'static str, &'static str)]) -> Gauge {
        match self.series(name, labels, Kind::Gauge) {
            Some(Series::Gauge(g)) => Gauge(g),
            _ => Gauge(Arc::default()),
        }
    }

    /// Finds or creates a series; `None` when it cannot be rendered validly, after counting the
    /// conflict (and asserting, in debug builds).
    fn series(
        &self,
        name: &'static str,
        labels: &[(&'static str, &'static str)],
        kind: Kind,
    ) -> Option<Series> {
        let verdict = self.register(name, labels, kind);
        debug_assert!(
            verdict.is_ok(),
            "metric {name}: {}",
            verdict.as_ref().err().copied().unwrap_or("")
        );
        if verdict.is_err() {
            saturating_add(&self.inner.conflicts, 1);
        }
        verdict.ok()
    }

    fn register(
        &self,
        name: &'static str,
        labels: &[(&'static str, &'static str)],
        kind: Kind,
    ) -> Result<Series, &'static str> {
        let sorted_copy: Labels;
        let key: &[(&'static str, &'static str)] =
            if labels.windows(2).all(|w| matches!(w, [a, b] if a <= b)) {
                labels
            } else {
                sorted_copy = {
                    let mut copy = labels.to_vec();
                    copy.sort_unstable();
                    copy
                };
                &sorted_copy
            };
        {
            let read = self
                .inner
                .families
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(found) = read.get(name).and_then(|family| family.get(key)) {
                return if found.kind() == kind {
                    Ok(found.clone())
                } else {
                    Err("a name is used for two types")
                };
            }
        }
        if !valid_name(name, true) {
            return Err("invalid metric name");
        }
        if key.iter().any(|(k, _)| !valid_name(k, false)) {
            return Err("invalid label key");
        }
        if key.iter().any(|(k, _)| k.starts_with("__")) {
            return Err("label keys starting with __ are reserved");
        }
        if key.windows(2).any(|w| matches!(w, [a, b] if a.0 == b.0)) {
            return Err("repeated label key");
        }
        if kind == Kind::Histogram && key.iter().any(|(k, _)| *k == "le") {
            return Err("a histogram cannot carry the label le");
        }
        let mut write = self
            .inner
            .families
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        match write.get(name) {
            Some(family) => {
                if family.values().next().is_some_and(|s| s.kind() != kind) {
                    return Err("a name is used for two types");
                }
            }
            None => {
                let is_histogram = |base: &str, map: &BTreeMap<&'static str, Family>| {
                    map.get(base)
                        .and_then(|f| f.values().next())
                        .is_some_and(|s| s.kind() == Kind::Histogram)
                };
                // A histogram `x` writes `x_bucket`, `x_sum` and `x_count`, so none of those names
                // may be taken by another family, whichever is registered first.
                let takes_a_histogram_name = HISTOGRAM_SUFFIXES.iter().any(|suffix| {
                    name.strip_suffix(suffix)
                        .is_some_and(|base| is_histogram(base, &write))
                });
                let histogram_takes_a_name = kind == Kind::Histogram
                    && HISTOGRAM_SUFFIXES
                        .iter()
                        .any(|suffix| write.contains_key(format!("{name}{suffix}").as_str()));
                let collides = takes_a_histogram_name || histogram_takes_a_name;
                if collides {
                    return Err("the name collides with a histogram's _bucket, _sum or _count");
                }
            }
        }
        let series = write
            .entry(name)
            .or_default()
            .entry(key.to_vec())
            .or_insert_with(|| Series::new(kind));
        Ok(series.clone())
    }

    /// The Prometheus text exposition: families sorted by name, series sorted by their labels,
    /// each family led by its `# TYPE` line. Label values escape backslash, double quote and
    /// newline. A histogram writes cumulative `_bucket` lines, `_sum` and `_count`.
    pub fn render(&self) -> String {
        let read = self
            .inner
            .families
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = String::new();
        for (name, family) in read.iter() {
            let Some(first) = family.values().next() else {
                continue;
            };
            let _ = writeln!(out, "# TYPE {name} {}", first.type_name());
            for (labels, series) in family {
                match series {
                    Series::Counter(c) => {
                        write_line(&mut out, name, "", labels, None, shown(c));
                    }
                    Series::Gauge(g) => {
                        write_line(&mut out, name, "", labels, None, g.load(Ordering::Relaxed));
                    }
                    Series::Histogram(h) => write_histogram(&mut out, name, labels, h),
                }
            }
        }
        out
    }
}

fn write_histogram(out: &mut String, name: &str, labels: &Labels, h: &HistogramData) {
    let mut cumulative = 0u64;
    for (k, slot) in h.slots.iter().enumerate() {
        cumulative = cumulative.saturating_add(slot.load(Ordering::Relaxed));
        let le = if k < SLOTS - 1 {
            (1u64 << k).to_string()
        } else {
            "+Inf".to_owned()
        };
        write_line(out, name, "_bucket", labels, Some(&le), cumulative);
    }
    write_line(out, name, "_sum", labels, None, shown(&h.sum_us));
    write_line(out, name, "_count", labels, None, cumulative);
}

fn write_line(
    out: &mut String,
    name: &str,
    suffix: &str,
    labels: &Labels,
    le: Option<&str>,
    value: impl std::fmt::Display,
) {
    out.push_str(name);
    out.push_str(suffix);
    if !labels.is_empty() || le.is_some() {
        out.push('{');
        let mut first = true;
        for (key, val) in labels {
            if !first {
                out.push(',');
            }
            first = false;
            let _ = write!(out, "{key}=\"");
            escape_into(out, val);
            out.push('"');
        }
        if let Some(le) = le {
            if !first {
                out.push(',');
            }
            let _ = write!(out, "le=\"{le}\"");
        }
        out.push('}');
    }
    let _ = writeln!(out, " {value}");
}

fn escape_into(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_sum_saturates_instead_of_wrapping() {
        let metrics = Metrics::new();
        let h = metrics.histogram("sn_sat_us", &[]);
        // A sum a few observations from the top of the range, reached without 2^24 calls.
        h.0.sum_us.store(u64::MAX - 5, Ordering::Relaxed);
        for _ in 0..4 {
            h.observe_us(1 << 40);
        }
        assert!(
            metrics.render().contains(&format!(
                "sn_sat_us_sum {}
",
                u64::MAX
            )),
            "{}",
            metrics.render()
        );
    }

    #[test]
    fn counter_stays_saturated_under_more_increments() {
        let metrics = Metrics::new();
        let c = metrics.counter("sn_sat_total", &[]);
        c.add(u64::MAX - 1);
        for _ in 0..10 {
            c.inc();
        }
        c.add(u64::MAX);
        assert!(metrics.render().contains(&format!(
            "sn_sat_total {}
",
            u64::MAX
        )));
    }
}
