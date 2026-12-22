//! The files a seed leaves for the load step: `manifest.json`, `tokens.txt` (the session
//! tokens PERFORMANCE section 4 promises, so login cost stays out of feed numbers) and
//! `publishers.txt`.
//!
//! They sit in `<data dir>/seed-<seed>/`. A load command names the dataset as `D1`, `D2`
//! (PERFORMANCE section 2: seeds 1 and 2), `seed-N` or a folder.

use std::path::{Path, PathBuf};

use crate::seed::{Dataset, Manifest, Publisher, TokenRow};

pub fn folder(data_dir: &str, seed: u64) -> PathBuf {
    Path::new(data_dir).join(format!("seed-{seed}"))
}

/// The folder a dataset name stands for.
pub fn resolve(name: &str, data_dir: &str) -> PathBuf {
    match name {
        "D1" => folder(data_dir, 1),
        "D2" => folder(data_dir, 2),
        other
            if other
                .strip_prefix("seed-")
                .is_some_and(|n| n.parse::<u64>().is_ok()) =>
        {
            Path::new(data_dir).join(other)
        }
        other => PathBuf::from(other),
    }
}

pub fn write(dir: &Path, set: &Dataset) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let put = |name: &str, text: String| {
        std::fs::write(dir.join(name), text).map_err(|e| format!("writing {name}: {e}"))
    };
    let manifest = serde_json::to_string_pretty(&set.manifest).map_err(|e| e.to_string())?;
    put("manifest.json", format!("{manifest}\n"))?;
    let mut tokens = String::with_capacity(set.tokens.len() * 100);
    for t in &set.tokens {
        tokens.push_str(&format!(
            "{} {} {} {} {}\n",
            t.index, t.user_id, t.token, t.following, t.followers
        ));
    }
    put("tokens.txt", tokens)?;
    let mut publishers = String::new();
    for p in &set.publishers {
        let media: Vec<String> = p.media_ids.iter().map(ToString::to_string).collect();
        publishers.push_str(&format!(
            "{} {} {} {}\n",
            p.user_id,
            p.token,
            p.followers,
            media.join(",")
        ));
    }
    put("publishers.txt", publishers)
}

#[derive(Debug)]
pub struct Loaded {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub tokens: Vec<TokenRow>,
    pub publishers: Vec<Publisher>,
}

fn field<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    what: &str,
    line: &str,
) -> Result<&'a str, String> {
    parts.next().ok_or_else(|| format!("no {what} in {line:?}"))
}

fn number<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{what} {text:?} is not a number"))
}

pub fn read(dir: &Path) -> Result<Loaded, String> {
    let text = |name: &str| {
        std::fs::read_to_string(dir.join(name)).map_err(|e| {
            format!(
                "{}: {e} (run `sn-bench seed` first, or name the folder with --users-from-dataset)",
                dir.join(name).display()
            )
        })
    };
    let manifest: Manifest =
        serde_json::from_str(&text("manifest.json")?).map_err(|e| format!("manifest.json: {e}"))?;
    let mut tokens = Vec::new();
    for line in text("tokens.txt")?.lines() {
        let mut p = line.split(' ');
        tokens.push(TokenRow {
            index: number(field(&mut p, "index", line)?, "index")?,
            user_id: number(field(&mut p, "user id", line)?, "user id")?,
            token: field(&mut p, "token", line)?.to_owned(),
            following: number(field(&mut p, "following", line)?, "following")?,
            followers: number(field(&mut p, "followers", line)?, "followers")?,
        });
    }
    let mut publishers = Vec::new();
    for line in text("publishers.txt")?.lines() {
        let mut p = line.split(' ');
        let user_id = number(field(&mut p, "user id", line)?, "user id")?;
        let token = field(&mut p, "token", line)?.to_owned();
        let followers = number(field(&mut p, "followers", line)?, "followers")?;
        let media_ids = field(&mut p, "media", line)?
            .split(',')
            .map(|m| number(m, "media id"))
            .collect::<Result<Vec<i64>, String>>()?;
        publishers.push(Publisher {
            user_id,
            token,
            followers,
            media_ids,
        });
    }
    Ok(Loaded {
        dir: dir.to_path_buf(),
        manifest,
        tokens,
        publishers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Seed;
    use crate::seed::{Sink, Table, generate};

    struct Null;
    impl Sink for Null {
        fn row(&mut self, _: Table, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_dataset_reads_back_as_it_was_written() {
        let args = Seed {
            db: String::new(),
            users: 40,
            zipf: 1.1,
            mean_follows: 5,
            posts: 30,
            reels: 5,
            days: 10,
            end_date: "2026-12-01".to_owned(),
            max_followers: 30,
            cohort_follows: 8,
            cohort_users: Some(4),
            login_users: 5,
            publishers: 2,
        };
        let set = generate(&args, 9, "phc", &mut Null).unwrap();
        let dir =
            std::env::temp_dir().join(format!("sn-bench-test-dataset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write(&dir, &set).unwrap();
        let back = read(&dir).unwrap();
        assert_eq!(back.manifest, set.manifest);
        assert_eq!(back.tokens, set.tokens);
        assert_eq!(back.publishers, set.publishers);
        assert!(
            read(&dir.join("nowhere"))
                .unwrap_err()
                .contains("sn-bench seed")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dataset_names_resolve_to_folders() {
        assert_eq!(resolve("D1", "data"), Path::new("data").join("seed-1"));
        assert_eq!(resolve("D2", "data"), Path::new("data").join("seed-2"));
        assert_eq!(resolve("seed-7", "data"), Path::new("data").join("seed-7"));
        assert_eq!(resolve("some/dir", "data"), PathBuf::from("some/dir"));
    }
}
