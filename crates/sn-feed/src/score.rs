//! The `ranked-0` score on plain numbers (DESIGN 4.7.3). This file imports nothing, because
//! `sn-eval` compiles it by path: the offline harness evaluates the formula the feed serves
//! without depending on any workspace crate (DESIGN 4.8.3).

/// `(likes + 2 * comments + 5 * completions + 1) / (age_hours + 2) ^ 1.5`. A negative count, or
/// a negative age (a clock behind a feed id), counts as zero.
pub fn score_parts(likes: i64, comments: i64, completions: i64, age_hours: f64) -> f64 {
    let n = |v: i64| v.max(0) as f64;
    let top = n(likes) + 2.0 * n(comments) + 5.0 * n(completions) + 1.0;
    top / (age_hours.max(0.0) + 2.0).powf(1.5)
}

/// Hours between a feed id's time and `now_ms`.
pub fn age_hours(feed_unix_ms: i64, now_ms: i64) -> f64 {
    now_ms.saturating_sub(feed_unix_ms) as f64 / 3_600_000.0
}
