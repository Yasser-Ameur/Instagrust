//! Datasets read from CSV into one interaction list per part, with users and items renumbered
//! densely in the order of their original ids.
//!
//! - KuaiRec: `small_matrix.csv` and `big_matrix.csv` in `--data`, each one part, with the columns
//!   `user_id`, `video_id`, `timestamp` (seconds) and `watch_ratio`. A play is positive and a
//!   completion when `watch_ratio >= 1.0`. A row whose timestamp or watch ratio is empty or NaN
//!   is dropped and counted.
//! - VK-LSVD: every `*.csv` file in `--data`, in name order, as one part, with the columns
//!   `user_id`, `item_id`, `timestamp` (seconds), `timespent`, `duration`, `like` and `dislike`.
//!   These names are assumed, not read from the published files (DECISIONS Revision 42): a file
//!   that lacks one fails with the names it has. Positive for a like or for `timespent >= 0.9 *
//!   duration` (a completion); a dislike is negative and never positive.
//! - Our own log: `feed_impressions.csv` (`ts_ms`, `viewer_id`, `post_id`), `view_events.csv`
//!   (`ts_ms`, `viewer_id`, `post_id`, `completed`) and `engagement_events.csv` (`ts_ms`,
//!   `viewer_id`, `post_id`, `kind`), exported as DESIGN 4.8.4 gives. A completed view, a like, a
//!   comment, a share or a save is positive; not interested is negative. The candidates of a user
//!   are the posts served to them in the window.
//!
//! A file named `SYNTHETIC.txt` in `--data` marks generated data (`sn-eval synth`); the run
//! carries that mark into every file it writes.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub const POSITIVE: u8 = 1;
pub const NEGATIVE: u8 = 2;
pub const COMPLETED: u8 = 4;
pub const LIKED: u8 = 8;
pub const COMMENTED: u8 = 16;
pub const IMPRESSION: u8 = 32;
/// A like withdrawn.
pub const UNLIKED: u8 = 64;

/// One event: a user met an item at a time, with what it says about the user's taste.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Interaction {
    pub ts_ms: i64,
    pub user: u32,
    pub item: u32,
    pub flags: u8,
}

impl Interaction {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// Which items a user's ranking is evaluated over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Candidates {
    /// Items that appear in the history, less those the user already met there.
    HistoryItems,
    /// The items served to the user (impressions) in the window.
    Impressed,
}

pub struct Part {
    pub name: String,
    /// Sorted by time, then user, item and flags.
    pub interactions: Vec<Interaction>,
    pub users: usize,
    pub items: usize,
    /// The original id of each dense user, ascending: `user_ids[u]` is the id user `u` had in
    /// the file. Likewise `item_ids`.
    pub user_ids: Vec<i64>,
    pub item_ids: Vec<i64>,
    pub dropped_rows: u64,
    pub candidates: Candidates,
}

pub struct Dataset {
    pub name: String,
    /// Every file read, the marker included, in the order read.
    pub files: Vec<PathBuf>,
    /// The first line of `SYNTHETIC.txt` when the data was generated.
    pub synthetic: Option<String>,
    pub parts: Vec<Part>,
}

pub const SYNTHETIC_MARKER: &str = "SYNTHETIC.txt";

/// Reads the dataset `dataset` (`kuairec`, `vklsvd` or `own`) from the directory `dir`.
pub fn load(dataset: &str, dir: &Path) -> Result<Dataset, String> {
    let mut files = Vec::new();
    let parts = match dataset {
        "kuairec" => {
            let mut parts = Vec::new();
            for name in ["small_matrix", "big_matrix"] {
                let path = dir.join(format!("{name}.csv"));
                if path.is_file() {
                    let (rows, dropped) = kuairec_rows(&path)?;
                    files.push(path);
                    parts.push(part(name, rows, dropped, Candidates::HistoryItems));
                }
            }
            if parts.is_empty() {
                return Err(format!(
                    "{}: neither small_matrix.csv nor big_matrix.csv is here",
                    dir.display()
                ));
            }
            parts
        }
        "vklsvd" => {
            let mut paths: Vec<PathBuf> = fs::read_dir(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "csv"))
                .collect();
            paths.sort();
            if paths.is_empty() {
                return Err(format!("{}: no .csv file here", dir.display()));
            }
            let (mut rows, mut dropped) = (Vec::new(), 0);
            for path in paths {
                let (r, d) = vklsvd_rows(&path)?;
                rows.extend(r);
                dropped += d;
                files.push(path);
            }
            vec![part("slice", rows, dropped, Candidates::HistoryItems)]
        }
        "own" => {
            let (mut rows, mut dropped) = (Vec::new(), 0);
            for name in ["feed_impressions", "view_events", "engagement_events"] {
                let path = dir.join(format!("{name}.csv"));
                let (r, d) = own_rows(name, &path)?;
                rows.extend(r);
                dropped += d;
                files.push(path);
            }
            vec![part("log", rows, dropped, Candidates::Impressed)]
        }
        other => {
            return Err(format!(
                "unknown dataset {other:?}: expected kuairec|vklsvd|own"
            ));
        }
    };
    let marker = dir.join(SYNTHETIC_MARKER);
    let synthetic = if marker.is_file() {
        let text = fs::read_to_string(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
        files.push(marker);
        Some(
            text.lines()
                .next()
                .unwrap_or("synthetic")
                .trim()
                .to_string(),
        )
    } else {
        None
    };
    Ok(Dataset {
        name: dataset.to_string(),
        files,
        synthetic,
        parts,
    })
}

/// The scores of a candidate ranker from a CSV file with the columns `viewer_id`, `post_id` and
/// `score`, one row per pair. A pair twice, or a score that is not a finite number, is an error:
/// the file is read whole or not at all.
pub fn load_scores(path: &Path) -> Result<std::collections::HashMap<(i64, i64), f64>, String> {
    let mut scores = std::collections::HashMap::new();
    read_csv(path, &["viewer_id", "post_id", "score"], |f| {
        let [v, p, s] = f else {
            return Err("short row".into());
        };
        let score = number(s)?.ok_or_else(|| "an empty or NaN score".to_string())?;
        let key = (int(v)?, int(p)?);
        if scores.insert(key, score).is_some() {
            return Err(format!("viewer {} and post {} appear twice", key.0, key.1));
        }
        Ok(())
    })?;
    Ok(scores)
}

/// A row before renumbering: time, user id, item id, flags.
type Raw = (i64, i64, i64, u8);

fn part(name: &str, rows: Vec<Raw>, dropped_rows: u64, candidates: Candidates) -> Part {
    let dense = |pick: fn(&Raw) -> i64| {
        let mut ids: Vec<i64> = rows.iter().map(pick).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let users = dense(|r| r.1);
    let items = dense(|r| r.2);
    let index = |ids: &[i64], id: i64| ids.binary_search(&id).unwrap_or(0) as u32;
    let mut interactions: Vec<Interaction> = rows
        .iter()
        .map(|&(ts_ms, u, i, flags)| Interaction {
            ts_ms,
            user: index(&users, u),
            item: index(&items, i),
            flags,
        })
        .collect();
    interactions.sort_unstable();
    Part {
        name: name.to_string(),
        interactions,
        users: users.len(),
        items: items.len(),
        user_ids: users,
        item_ids: items,
        dropped_rows,
        candidates,
    }
}

/// Calls `row` with the needed columns of every data line of a CSV file with a header. Fields
/// are split on commas; none of the files read here quotes a field.
fn read_csv(
    path: &Path,
    needed: &[&str],
    mut row: impl FnMut(&[&str]) -> Result<(), String>,
) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut lines = BufReader::new(fs::File::open(path).map_err(at)?).lines();
    let header = lines.next().transpose().map_err(at)?.unwrap_or_default();
    let header: Vec<&str> = header
        .trim_end_matches('\r')
        .split(',')
        .map(str::trim)
        .collect();
    let mut cols = Vec::new();
    let mut missing = Vec::new();
    for name in needed {
        match header.iter().position(|h| h == name) {
            Some(c) => cols.push(c),
            None => missing.push(*name),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "{}: missing column(s) {}; the header has {}",
            path.display(),
            missing.join(", "),
            header.join(", ")
        ));
    }
    for (n, line) in lines.enumerate() {
        let line = line.map_err(at)?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let all: Vec<&str> = line.split(',').collect();
        let fields: Vec<&str> = cols
            .iter()
            .map(|&c| all.get(c).copied().unwrap_or("").trim())
            .collect();
        row(&fields).map_err(|e| format!("{} line {}: {e}", path.display(), n + 2))?;
    }
    Ok(())
}

/// An integer, also written as a float with no fraction (`20200704.0`).
fn int(s: &str) -> Result<i64, String> {
    if let Ok(v) = s.parse::<i64>() {
        return Ok(v);
    }
    match s.parse::<f64>() {
        Ok(f) if f.is_finite() && f.fract() == 0.0 => Ok(f as i64),
        _ => Err(format!("{s:?} is not an integer")),
    }
}

/// A finite number, or None for an empty field or NaN (a missing value).
fn number(s: &str) -> Result<Option<f64>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    let v: f64 = s.parse().map_err(|_| format!("{s:?} is not a number"))?;
    if v.is_nan() {
        Ok(None)
    } else if v.is_finite() {
        Ok(Some(v))
    } else {
        Err(format!("{s:?} is not finite"))
    }
}

fn boolean(s: &str) -> Result<bool, String> {
    match s {
        "1" | "t" | "true" | "True" => Ok(true),
        "0" | "f" | "false" | "False" | "" => Ok(false),
        _ => Err(format!("{s:?} is not a boolean")),
    }
}

fn seconds_to_ms(s: f64) -> i64 {
    (s * 1000.0).round() as i64
}

fn kuairec_rows(path: &Path) -> Result<(Vec<Raw>, u64), String> {
    let (mut rows, mut dropped) = (Vec::new(), 0);
    read_csv(
        path,
        &["user_id", "video_id", "timestamp", "watch_ratio"],
        |f| {
            let [u, i, ts, ratio] = f else {
                return Err("short row".into());
            };
            match (number(ts)?, number(ratio)?) {
                (Some(ts), Some(ratio)) => {
                    let flags = if ratio >= 1.0 {
                        POSITIVE | COMPLETED
                    } else {
                        0
                    };
                    rows.push((seconds_to_ms(ts), int(u)?, int(i)?, flags));
                }
                _ => dropped += 1,
            }
            Ok(())
        },
    )?;
    Ok((rows, dropped))
}

fn vklsvd_rows(path: &Path) -> Result<(Vec<Raw>, u64), String> {
    let (mut rows, mut dropped) = (Vec::new(), 0);
    let needed = [
        "user_id",
        "item_id",
        "timestamp",
        "timespent",
        "duration",
        "like",
        "dislike",
    ];
    read_csv(path, &needed, |f| {
        let [u, i, ts, spent, duration, like, dislike] = f else {
            return Err("short row".into());
        };
        let (Some(ts), Some(spent), Some(duration)) =
            (number(ts)?, number(spent)?, number(duration)?)
        else {
            dropped += 1;
            return Ok(());
        };
        let completed = duration > 0.0 && spent >= 0.9 * duration;
        let liked = boolean(like)?;
        let mut flags = if completed { COMPLETED } else { 0 } | if liked { LIKED } else { 0 };
        if boolean(dislike)? {
            flags |= NEGATIVE;
        } else if completed || liked {
            flags |= POSITIVE;
        }
        rows.push((seconds_to_ms(ts), int(u)?, int(i)?, flags));
        Ok(())
    })?;
    Ok((rows, dropped))
}

/// EngagementKind values (DESIGN 4.2.1) and what they say.
fn engagement_flags(kind: i64) -> Option<u8> {
    match kind {
        1 => Some(POSITIVE | LIKED),
        2 => Some(UNLIKED),
        3 => Some(POSITIVE | COMMENTED),
        5 => Some(NEGATIVE),
        8 | 9 => Some(POSITIVE),
        _ => None,
    }
}

fn own_rows(name: &str, path: &Path) -> Result<(Vec<Raw>, u64), String> {
    let (mut rows, mut dropped) = (Vec::new(), 0);
    let needed: &[&str] = match name {
        "feed_impressions" => &["ts_ms", "viewer_id", "post_id"],
        "view_events" => &["ts_ms", "viewer_id", "post_id", "completed"],
        _ => &["ts_ms", "viewer_id", "post_id", "kind"],
    };
    read_csv(path, needed, |f| {
        let (ts, viewer, post, last) = match f {
            [ts, v, p] => (ts, v, p, None),
            [ts, v, p, x] => (ts, v, p, Some(*x)),
            _ => return Err("short row".into()),
        };
        let flags = match (name, last) {
            ("feed_impressions", _) => Some(IMPRESSION),
            ("view_events", Some(c)) => Some(if boolean(c)? { POSITIVE | COMPLETED } else { 0 }),
            (_, Some(kind)) => engagement_flags(int(kind)?),
            _ => None,
        };
        // An engagement without a post, or of a kind that says nothing about a post's appeal.
        match (flags, post.is_empty()) {
            (Some(flags), false) => rows.push((int(ts)?, int(viewer)?, int(post)?, flags)),
            _ => dropped += 1,
        }
        Ok(())
    })?;
    Ok((rows, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kuairec")
    }

    #[test]
    fn kuairec_loader_on_fixture() {
        let d = load("kuairec", &fixture()).unwrap();
        assert_eq!(d.name, "kuairec");
        assert_eq!(d.synthetic, None);
        assert_eq!(d.parts.len(), 1, "only small_matrix.csv is in the fixture");
        let p = &d.parts[0];
        assert_eq!(p.name, "small_matrix");
        assert_eq!(p.candidates, Candidates::HistoryItems);
        // Seven rows: one with an empty timestamp and one with a NaN watch ratio are dropped.
        assert_eq!(p.dropped_rows, 2);
        assert_eq!(p.interactions.len(), 5);
        // Users 14 and 21 become 0 and 1; videos 148, 183 and 3649 become 0, 1 and 2.
        assert_eq!((p.users, p.items), (2, 3));
        let want = [
            (1_593_898_068_378, 0, 0, POSITIVE | COMPLETED), // watch_ratio 1.0 exactly
            (1_593_898_101_000, 1, 2, 0),                    // 0.75
            (1_593_898_101_000, 1, 1, POSITIVE | COMPLETED), // 2.5, same time as the row above
            (1_593_898_140_500, 0, 1, 0),                    // 0.999
            (1_593_898_200_000, 0, 2, POSITIVE | COMPLETED), // 1.2
        ];
        let mut want: Vec<Interaction> = want
            .iter()
            .map(|&(ts_ms, user, item, flags)| Interaction {
                ts_ms,
                user,
                item,
                flags,
            })
            .collect();
        want.sort();
        assert_eq!(p.interactions, want);
        assert_eq!(d.files, vec![fixture().join("small_matrix.csv")]);
    }

    #[test]
    fn loader_names_missing_columns() {
        let err = load("vklsvd", &fixture()).err().unwrap();
        assert!(err.contains("item_id"), "{err}");
        assert!(
            load("nope", &fixture())
                .err()
                .unwrap()
                .contains("kuairec|vklsvd|own")
        );
    }
}
