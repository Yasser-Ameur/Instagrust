//! The evaluation gate of DESIGN 4.8.4: a candidate ranker passes only when, in every part of
//! every metrics file given, the lower end of its test NDCG@10 interval lies above the upper end
//! of popularity's and of matrix factorisation's (iALS). Intervals that touch or overlap fail. A
//! run on synthetic data never passes.

use serde_json::Value;

use crate::report::at;

/// The fewest viewers with a positive in the test window of our own log that the gate will answer
/// on. A reading of DESIGN 4.8.4, which names no number (DECISIONS Revision 73).
pub const MIN_OWN_TEST_USERS: u64 = 1000;

/// The shortest span of our own log the gate will answer on: the 8 weeks of ranked mode logs
/// that DESIGN 4.8.4 waits for.
pub const MIN_OWN_DAYS: i64 = 56;

pub const BASELINES: [&str; 2] = ["popularity", "ials"];

pub struct Verdict {
    pub pass: bool,
    pub lines: Vec<String>,
}

fn bounds(m: &Value, part: &str, ranker: &str) -> Result<(f64, f64), String> {
    let iv = at(m, &format!("/parts/{part}/test/rankers/{ranker}/ndcg@10"));
    match (at(iv, "/lo").as_f64(), at(iv, "/hi").as_f64()) {
        (Some(lo), Some(hi)) => Ok((lo, hi)),
        _ => Err(format!(
            "part {part} has no test NDCG@10 interval for ranker {ranker:?}"
        )),
    }
}

/// A run on our own log answers only when the log is long enough and the test window holds enough
/// viewers (DESIGN 4.8.4); otherwise it says it cannot, which is an error and never a failure.
fn own_floor(label: &str, parts: &serde_json::Map<String, Value>) -> Result<(), String> {
    for (name, p) in parts {
        let first = at(p, "/first_ms").as_i64();
        let last = at(p, "/last_ms").as_i64();
        let days = first.zip(last).map(|(f, l)| (l - f) / 86_400_000);
        if days.is_none_or(|d| d < MIN_OWN_DAYS) {
            return Err(format!(
                "{label}: not enough data to answer: part {name} of our own log spans {} days, and the gate waits for 8 weeks ({MIN_OWN_DAYS} days)",
                days.map_or("an unknown number of".to_string(), |d| d.to_string())
            ));
        }
        let users = at(p, "/test/users").as_u64().unwrap_or(0);
        if users < MIN_OWN_TEST_USERS {
            return Err(format!(
                "{label}: not enough data to answer: part {name} has {users} viewers with a positive in the test window, and the gate needs {MIN_OWN_TEST_USERS}"
            ));
        }
    }
    Ok(())
}

/// Checks one metrics file; `label` names it in the lines. An error is a file the gate cannot
/// read (no parts, a ranker missing), or a candidate that is itself a baseline.
pub fn check(m: &Value, label: &str, candidate: &str) -> Result<Verdict, String> {
    if BASELINES.contains(&candidate) {
        return Err(format!("{candidate} is a baseline, not a candidate"));
    }
    let parts = at(m, "/parts")
        .as_object()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| format!("{label}: no parts"))?;
    if at(m, "/dataset").as_str() == Some("own") {
        own_floor(label, parts)?;
    }
    let mut v = Verdict {
        pass: true,
        lines: Vec::new(),
    };
    if let Some(note) = at(m, "/synthetic").as_str() {
        v.pass = false;
        v.lines.push(format!(
            "FAIL {label}: synthetic data ({note}) never passes the gate"
        ));
    }
    for part in parts.keys() {
        let (lo, hi) = bounds(m, part, candidate).map_err(|e| format!("{label}: {e}"))?;
        let unscored = at(m, &format!("/parts/{part}/test/candidate_unscored")).as_u64();
        if let Some(n) = unscored.filter(|n| *n > 0) {
            v.pass = false;
            v.lines.push(format!(
                "FAIL {label} {part}: {candidate} has no score for {n} candidate pairs of the test window, which ranked last"
            ));
        }
        for base in BASELINES {
            let (blo, bhi) = bounds(m, part, base).map_err(|e| format!("{label}: {e}"))?;
            let above = lo > bhi;
            v.pass &= above;
            v.lines.push(format!(
                "{} {label} {part}: {candidate} NDCG@10 [{lo:.4}, {hi:.4}] {} {base} [{blo:.4}, {bhi:.4}]",
                if above { "PASS" } else { "FAIL" },
                if above { "lies above" } else { "does not lie above" },
            ));
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metrics(cand: (f64, f64), synthetic: Option<&str>) -> Value {
        let iv = |lo: f64, hi: f64| json!({ "ndcg@10": { "mean": (lo + hi) / 2.0, "lo": lo, "hi": hi } });
        json!({
            "synthetic": synthetic,
            "parts": { "small_matrix": { "test": { "rankers": {
                "popularity": iv(0.20, 0.25),
                "ials": iv(0.28, 0.30),
                "recency": iv(0.01, 0.02),
                "ranked-0": iv(cand.0, cand.1),
            } } } }
        })
    }

    #[test]
    fn gate_needs_the_interval_above_both_baselines() {
        assert!(
            check(&metrics((0.31, 0.35), None), "m", "ranked-0")
                .unwrap()
                .pass
        );
        // Above popularity but overlapping iALS.
        let v = check(&metrics((0.29, 0.35), None), "m", "ranked-0").unwrap();
        assert!(!v.pass);
        assert!(
            v.lines
                .iter()
                .any(|l| l.starts_with("FAIL") && l.contains("ials")),
            "{:?}",
            v.lines
        );
        // Touching is not above.
        assert!(
            !check(&metrics((0.30, 0.35), None), "m", "ranked-0")
                .unwrap()
                .pass
        );
        assert!(
            !check(&metrics((0.31, 0.35), Some("synthetic")), "m", "ranked-0")
                .unwrap()
                .pass
        );
        assert!(check(&metrics((0.31, 0.35), None), "m", "ials").is_err());
        assert!(check(&metrics((0.31, 0.35), None), "m", "stage-2").is_err());
        assert!(check(&json!({}), "m", "ranked-0").is_err());
    }
}
