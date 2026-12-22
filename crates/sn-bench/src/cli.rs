//! The command line: every command of PERFORMANCE section 3 parses as written there.
//!
//! No argument parser crate is in DESIGN 6.6's table, and the grammar is one verb, one noun and
//! `--flag value` pairs, so it is read by hand. An unknown flag, a flag without its value or a
//! value that does not parse is an error naming the flag, never a silent default.

use std::collections::BTreeMap;
use std::time::Duration;

pub const USAGE: &str = "usage: sn-bench <command> [flags]
  seed --db <url> --users N --zipf S --mean-follows N --posts N --reels N --days N --seed N
       [--end-date YYYY-MM-DD] [--max-followers N] [--cohort-follows N] [--cohort-users N]
       [--login-users N] [--publishers N]
  load feed --rate N --duration D [--addr A] [--warmup D] [--mode chronological|ranked]
       [--surface home|reels (reels takes --mode popular|ranked)]
       [--users-from-dataset D1|D2|DIR] [--path sql-pull] [--cold --follows N] [--db URL]
  load like --rate N --duration D [--addr A] [--warmup D] [--users-from-dataset D1] [--db URL]
  load chat --connections N --conversations N --rate N --duration D [--addr A] [--db URL]
  load idle-ws --connections N --hold D [--addr A] [--pid PID] [--db URL]
  load login --rate N --duration D --users N [--addr A] [--pid PID]
       [--users-from-dataset D1] [--db URL]
  load publish --author-followers N --rate N [--duration D] [--addr A]
       [--users-from-dataset D1] [--db URL]
  media image|video --file F --runs N [--baseline vips] [--addr A] [--users-from-dataset D1]
  rss --after start|p1 [--pid PID]
  startup --runs N [--snd PATH] [--config PATH] [--addr A]
  sql like-direct [--db URL] [--rate N] [--duration D] [--users-from-dataset D1]
  baseline lemmy (--load D1 | --run) [--addr A] [--rate N] [--duration D] [--warmup D]
       [--tokens FILE]
every command also takes [--results-dir DIR] [--id NAME] [--data-dir DIR] [--origin URL]
  [--connections N] [--timeout D]; only seed takes --seed, and the load commands draw with
  seed 0. For load chat and load idle-ws, --connections is the number of WebSockets and is
  required. A load command has no default target but 127.0.0.1:8080, so name the listener you
  mean with --addr. --db names the database of the server under test, so machine.txt can
  carry its PostgreSQL version; load chat also writes its conversations there.";

pub const DEFAULT_ADDR: &str = "127.0.0.1:8080";
pub use crate::http::DEFAULT_TIMEOUT;
pub const DEFAULT_CONNECTIONS: usize = 256;
pub const DEFAULT_DURATION: Duration = Duration::from_secs(120);

/// Options every command takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    pub results_dir: String,
    pub id: Option<String>,
    pub data_dir: String,
    pub origin: Option<String>,
    pub connections: usize,
    /// How long one request may take before it is an error, from the time it was due.
    pub timeout: Duration,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub db: String,
    pub users: u64,
    pub zipf: f64,
    pub mean_follows: u64,
    pub posts: u64,
    pub reels: u64,
    pub days: u64,
    pub end_date: String,
    pub max_followers: u64,
    pub cohort_follows: u64,
    pub cohort_users: Option<u64>,
    pub login_users: u64,
    pub publishers: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Feed {
    pub addr: String,
    pub rate: u64,
    pub duration: Duration,
    pub warmup: Duration,
    pub mode: String,
    /// `home` (the default) or `reels`.
    pub surface: String,
    pub dataset: String,
    pub sql_pull: bool,
    pub cold: bool,
    pub follows: u64,
    /// The database of the server under test, asked for its version only.
    pub db: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    Feed(Feed),
    Like {
        addr: String,
        rate: u64,
        duration: Duration,
        warmup: Duration,
        dataset: String,
        db: Option<String>,
    },
    Chat {
        addr: String,
        connections: u64,
        conversations: u64,
        rate: u64,
        duration: Duration,
        db: Option<String>,
    },
    IdleWs {
        addr: String,
        connections: u64,
        hold: Duration,
        pid: Option<u32>,
        db: Option<String>,
    },
    Login {
        addr: String,
        rate: u64,
        duration: Duration,
        users: u64,
        dataset: String,
        pid: Option<u32>,
        db: Option<String>,
    },
    Publish {
        addr: String,
        author_followers: u64,
        rate: u64,
        duration: Duration,
        dataset: String,
        db: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Seed(Seed),
    Load(Load),
    Media {
        kind: MediaKind,
        file: String,
        runs: u64,
        baseline: Option<String>,
        addr: String,
        dataset: String,
    },
    Rss {
        after: String,
        pid: Option<u32>,
    },
    Startup {
        runs: u64,
        snd: String,
        config: String,
        addr: String,
    },
    SqlLikeDirect {
        db: Option<String>,
        rate: u64,
        duration: Duration,
        dataset: String,
    },
    BaselineLemmy {
        load: Option<String>,
        run: bool,
        addr: String,
        rate: u64,
        duration: Duration,
        warmup: Duration,
        tokens: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub cmd: Cmd,
    pub common: Common,
}

/// `120s`, `500ms`, `2m`, `1h`, or a bare number of seconds.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let bad = || format!("{text:?} is not a duration (use 500ms, 30s, 2m or 1h)");
    let (digits, unit) = match text.find(|c: char| !c.is_ascii_digit()) {
        Some(at) => text.split_at(at),
        None => (text, "s"),
    };
    let n: u64 = digits.parse().map_err(|_| bad())?;
    match unit {
        "ms" => Ok(Duration::from_millis(n)),
        "s" => Ok(Duration::from_secs(n)),
        "m" => Ok(Duration::from_secs(n.checked_mul(60).ok_or_else(bad)?)),
        "h" => Ok(Duration::from_secs(n.checked_mul(3600).ok_or_else(bad)?)),
        _ => Err(bad()),
    }
}

/// The `--name value` pairs of one command line, taken out one at a time so what is left over
/// is an unknown flag.
struct Flags {
    values: BTreeMap<String, String>,
}

impl Flags {
    fn parse(args: &[String], switches: &[&str]) -> Result<Flags, String> {
        let mut values = BTreeMap::new();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let name = arg
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {arg:?}"))?;
            let value = if switches.contains(&name) {
                String::new()
            } else {
                it.next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("--{name} needs a value"))?
                    .clone()
            };
            if values.insert(name.to_owned(), value).is_some() {
                return Err(format!("--{name} given twice"));
            }
        }
        Ok(Flags { values })
    }

    fn text(&mut self, name: &str) -> Option<String> {
        self.values.remove(name)
    }

    fn switch(&mut self, name: &str) -> bool {
        self.values.remove(name).is_some()
    }

    fn need(&mut self, name: &str) -> Result<String, String> {
        self.text(name)
            .ok_or_else(|| format!("--{name} is required"))
    }

    fn number<T: std::str::FromStr>(&mut self, name: &str) -> Result<Option<T>, String> {
        self.text(name)
            .map(|v| {
                v.parse::<T>()
                    .map_err(|_| format!("--{name}: {v:?} is not a number"))
            })
            .transpose()
    }

    fn need_number<T: std::str::FromStr>(&mut self, name: &str) -> Result<T, String> {
        self.number(name)?
            .ok_or_else(|| format!("--{name} is required"))
    }

    fn span(&mut self, name: &str) -> Result<Option<Duration>, String> {
        self.text(name)
            .map(|v| parse_duration(&v).map_err(|e| format!("--{name}: {e}")))
            .transpose()
    }

    fn need_span(&mut self, name: &str) -> Result<Duration, String> {
        self.span(name)?
            .ok_or_else(|| format!("--{name} is required"))
    }

    fn addr(&mut self) -> String {
        self.text("addr").unwrap_or_else(|| DEFAULT_ADDR.to_owned())
    }

    fn dataset(&mut self) -> String {
        self.text("users-from-dataset")
            .unwrap_or_else(|| "D1".to_owned())
    }

    fn done(self) -> Result<(), String> {
        match self.values.keys().next() {
            None => Ok(()),
            Some(name) => Err(format!("unknown flag --{name}")),
        }
    }
}

fn common(flags: &mut Flags, fixed_seed: Option<u64>) -> Result<Common, String> {
    Ok(Common {
        results_dir: flags
            .text("results-dir")
            .unwrap_or_else(|| "bench/results".to_owned()),
        id: flags.text("id"),
        data_dir: flags.text("data-dir").unwrap_or_else(|| {
            std::env::var("SN_BENCH_DATA").unwrap_or_else(|_| "bench-data".to_owned())
        }),
        origin: flags.text("origin"),
        connections: flags.number("connections")?.unwrap_or(DEFAULT_CONNECTIONS),
        timeout: flags.span("timeout")?.unwrap_or(DEFAULT_TIMEOUT),
        seed: fixed_seed.unwrap_or(0),
    })
}

/// Parses everything after the program name.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let verb = args.first().ok_or("no command given")?.as_str();
    let rest = args.get(1..).unwrap_or_default();
    match verb {
        "seed" => seed(rest),
        "load" => {
            let noun = rest
                .first()
                .ok_or("load needs feed, like, chat, idle-ws, login or publish")?;
            load(noun, rest.get(1..).unwrap_or_default())
        }
        "media" => {
            let noun = rest.first().ok_or("media needs image or video")?;
            let kind = match noun.as_str() {
                "image" => MediaKind::Image,
                "video" => MediaKind::Video,
                other => return Err(format!("unknown media kind {other:?}")),
            };
            let mut f = Flags::parse(rest.get(1..).unwrap_or_default(), &[])?;
            let c = common(&mut f, None)?;
            let cmd = Cmd::Media {
                kind,
                file: f.need("file")?,
                runs: f.need_number("runs")?,
                baseline: f.text("baseline"),
                addr: f.addr(),
                dataset: f.dataset(),
            };
            f.done()?;
            Ok(Parsed { cmd, common: c })
        }
        "rss" => {
            let mut f = Flags::parse(rest, &[])?;
            let c = common(&mut f, None)?;
            let after = f.need("after")?;
            if after != "start" && after != "p1" {
                return Err(format!("--after is start or p1, not {after:?}"));
            }
            let cmd = Cmd::Rss {
                after,
                pid: f.number("pid")?,
            };
            f.done()?;
            Ok(Parsed { cmd, common: c })
        }
        "startup" => {
            let mut f = Flags::parse(rest, &[])?;
            let c = common(&mut f, None)?;
            let cmd = Cmd::Startup {
                runs: f.need_number("runs")?,
                snd: f.text("snd").unwrap_or_else(|| "snd".to_owned()),
                config: f
                    .text("config")
                    .unwrap_or_else(|| "deploy/bench.toml".to_owned()),
                addr: f.addr(),
            };
            f.done()?;
            Ok(Parsed { cmd, common: c })
        }
        "sql" => {
            let noun = rest.first().ok_or("sql needs like-direct")?;
            if noun != "like-direct" {
                return Err(format!("unknown sql benchmark {noun:?}"));
            }
            let mut f = Flags::parse(rest.get(1..).unwrap_or_default(), &[])?;
            let c = common(&mut f, None)?;
            let cmd = Cmd::SqlLikeDirect {
                db: f.text("db"),
                rate: f.number("rate")?.unwrap_or(1000),
                duration: f.span("duration")?.unwrap_or(DEFAULT_DURATION),
                dataset: f.dataset(),
            };
            f.done()?;
            Ok(Parsed { cmd, common: c })
        }
        "baseline" => {
            let noun = rest.first().ok_or("baseline needs lemmy")?;
            if noun != "lemmy" {
                return Err(format!("unknown baseline {noun:?}"));
            }
            let mut f = Flags::parse(rest.get(1..).unwrap_or_default(), &["run"])?;
            let c = common(&mut f, None)?;
            let cmd = Cmd::BaselineLemmy {
                load: f.text("load"),
                run: f.switch("run"),
                addr: f
                    .text("addr")
                    .unwrap_or_else(|| "127.0.0.1:8536".to_owned()),
                rate: f.number("rate")?.unwrap_or(500),
                duration: f.span("duration")?.unwrap_or(DEFAULT_DURATION),
                warmup: f.span("warmup")?.unwrap_or(Duration::ZERO),
                tokens: f.text("tokens"),
            };
            f.done()?;
            if let Cmd::BaselineLemmy {
                load: None,
                run: false,
                ..
            } = cmd
            {
                return Err("baseline lemmy needs --load D1 or --run".to_owned());
            }
            Ok(Parsed { cmd, common: c })
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

fn seed(args: &[String]) -> Result<Parsed, String> {
    let mut f = Flags::parse(args, &[])?;
    let mut c = common(&mut f, None)?;
    let seed_value: u64 = f.need_number("seed")?;
    c.seed = seed_value;
    let s = Seed {
        db: f.need("db")?,
        users: f.need_number("users")?,
        zipf: f.need_number("zipf")?,
        mean_follows: f.need_number("mean-follows")?,
        posts: f.need_number("posts")?,
        reels: f.need_number("reels")?,
        days: f.need_number("days")?,
        end_date: f
            .text("end-date")
            .unwrap_or_else(|| "2026-12-01".to_owned()),
        max_followers: f.number("max-followers")?.unwrap_or(50_000),
        cohort_follows: f.number("cohort-follows")?.unwrap_or(1_000),
        cohort_users: f.number("cohort-users")?,
        login_users: f.number("login-users")?.unwrap_or(1_000),
        publishers: f.number("publishers")?.unwrap_or(64),
    };
    f.done()?;
    if s.users < 2 {
        return Err("--users must be at least 2".to_owned());
    }
    Ok(Parsed {
        cmd: Cmd::Seed(s),
        common: c,
    })
}

fn load(noun: &str, args: &[String]) -> Result<Parsed, String> {
    let switches: &[&str] = if noun == "feed" { &["cold"] } else { &[] };
    let mut f = Flags::parse(args, switches)?;
    // For chat and idle-ws `--connections` is the number of WebSockets, not the HTTP pool.
    let sockets = if matches!(noun, "chat" | "idle-ws") {
        Some(f.need_number("connections")?)
    } else {
        None
    };
    let c = common(&mut f, None)?;
    // Every scenario takes the database of the server under test, so `machine.txt` can carry
    // its version (PERFORMANCE rule 1); `load chat` also writes its conversations there.
    let db = f.text("db");
    let load = match noun {
        "feed" => {
            let cold = f.switch("cold");
            let follows = f.number("follows")?.unwrap_or(0);
            if cold && follows == 0 {
                return Err("--cold needs --follows".to_owned());
            }
            let surface = f.text("surface").unwrap_or_else(|| "home".to_owned());
            if surface != "home" && surface != "reels" {
                return Err(format!("--surface is home or reels, not {surface:?}"));
            }
            let plain = if surface == "home" {
                "chronological"
            } else {
                "popular"
            };
            let mode = f.text("mode").unwrap_or_else(|| plain.to_owned());
            if mode != plain && mode != "ranked" {
                return Err(format!(
                    "--mode is {plain} or ranked on {surface}, not {mode:?}"
                ));
            }
            let path = f.text("path");
            if path.as_deref().is_some_and(|p| p != "sql-pull") {
                return Err("--path is sql-pull".to_owned());
            }
            Load::Feed(Feed {
                addr: f.addr(),
                rate: f.need_number("rate")?,
                duration: f.need_span("duration")?,
                warmup: f.span("warmup")?.unwrap_or(Duration::ZERO),
                mode,
                surface,
                dataset: f.dataset(),
                sql_pull: path.is_some(),
                cold,
                follows,
                db,
            })
        }
        "like" => Load::Like {
            addr: f.addr(),
            rate: f.need_number("rate")?,
            duration: f.need_span("duration")?,
            warmup: f.span("warmup")?.unwrap_or(Duration::ZERO),
            dataset: f.dataset(),
            db,
        },
        "chat" => Load::Chat {
            addr: f.addr(),
            connections: sockets.unwrap_or(0),
            conversations: f.need_number("conversations")?,
            rate: f.need_number("rate")?,
            duration: f.need_span("duration")?,
            db,
        },
        "idle-ws" => Load::IdleWs {
            addr: f.addr(),
            connections: sockets.unwrap_or(0),
            hold: f.need_span("hold")?,
            pid: f.number("pid")?,
            db,
        },
        "login" => Load::Login {
            addr: f.addr(),
            rate: f.need_number("rate")?,
            duration: f.need_span("duration")?,
            users: f.need_number("users")?,
            dataset: f.dataset(),
            pid: f.number("pid")?,
            db,
        },
        "publish" => Load::Publish {
            addr: f.addr(),
            author_followers: f.need_number("author-followers")?,
            rate: f.need_number("rate")?,
            duration: f.span("duration")?.unwrap_or(Duration::from_secs(10)),
            dataset: f.dataset(),
            db,
        },
        other => return Err(format!("unknown load scenario {other:?}")),
    };
    f.done()?;
    Ok(Parsed {
        cmd: Cmd::Load(load),
        common: c,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Parsed {
        let args: Vec<String> = line
            .replace("$DB", "postgres://u@127.0.0.1:5433/d")
            .split_whitespace()
            .skip(1)
            .map(str::to_owned)
            .collect();
        parse(&args).unwrap_or_else(|e| panic!("{line}: {e}"))
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn seed_commands_of_d1_and_d2_parse_as_written() {
        let d1 = p(
            "sn-bench seed --db $DB --users 100000 --zipf 1.1 --mean-follows 150 --posts 5000000 --reels 200000 --days 180 --seed 1",
        );
        let Cmd::Seed(s) = d1.cmd else {
            panic!("not a seed")
        };
        assert_eq!(
            (s.users, s.mean_follows, s.posts, s.reels, s.days),
            (100_000, 150, 5_000_000, 200_000, 180)
        );
        assert_eq!((s.zipf, s.max_followers), (1.1, 50_000));
        assert_eq!(d1.common.seed, 1);
        let d2 = p(
            "sn-bench seed --db $DB --users 1000000 --zipf 1.1 --mean-follows 150 --posts 30000000 --reels 1000000 --days 365 --seed 2",
        );
        let Cmd::Seed(s) = d2.cmd else {
            panic!("not a seed")
        };
        assert_eq!(
            (s.users, s.posts, s.reels, s.days),
            (1_000_000, 30_000_000, 1_000_000, 365)
        );
        assert_eq!(d2.common.seed, 2);
    }

    #[test]
    fn p1_feed_commands_parse_as_written() {
        let line = "sn-bench load feed --addr 127.0.0.1:8080 --rate 500 --duration 120s --warmup 60s --mode chronological --users-from-dataset D1";
        let Cmd::Load(Load::Feed(f)) = p(line).cmd else {
            panic!("not feed")
        };
        assert_eq!(f.addr, "127.0.0.1:8080");
        assert_eq!((f.rate, f.duration, f.warmup), (500, secs(120), secs(60)));
        assert_eq!(
            (f.mode.as_str(), f.dataset.as_str(), f.sql_pull, f.cold),
            ("chronological", "D1", false, false)
        );
        let Cmd::Load(Load::Feed(f)) = p(&line.replace("chronological", "ranked")).cmd else {
            panic!()
        };
        assert_eq!(f.mode, "ranked");
        let base = "sn-bench load feed --path sql-pull --addr 127.0.0.1:8080 --rate 500 --duration 120s --warmup 60s --mode chronological --users-from-dataset D1";
        let Cmd::Load(Load::Feed(f)) = p(base).cmd else {
            panic!()
        };
        assert!(f.sql_pull);
    }

    #[test]
    fn the_reels_surface_takes_popular_or_ranked() {
        let Cmd::Load(Load::Feed(f)) = p("sn-bench load feed --rate 1 --duration 1s").cmd else {
            panic!()
        };
        assert_eq!(
            (f.surface.as_str(), f.mode.as_str()),
            ("home", "chronological")
        );
        let Cmd::Load(Load::Feed(f)) =
            p("sn-bench load feed --surface reels --rate 1 --duration 1s").cmd
        else {
            panic!()
        };
        assert_eq!((f.surface.as_str(), f.mode.as_str()), ("reels", "popular"));
        let Cmd::Load(Load::Feed(f)) =
            p("sn-bench load feed --surface reels --mode ranked --rate 1 --duration 1s").cmd
        else {
            panic!()
        };
        assert_eq!(f.mode, "ranked");
        for bad in [
            "sn-bench load feed --surface reels --mode chronological --rate 1 --duration 1s",
            "sn-bench load feed --surface home --mode popular --rate 1 --duration 1s",
            "sn-bench load feed --surface stories --rate 1 --duration 1s",
        ] {
            let args: Vec<String> = bad.split_whitespace().skip(1).map(str::to_owned).collect();
            let e = parse(&args).expect_err(bad);
            assert!(
                e.contains("--surface") || e.contains("--mode"),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn p2_cold_feed_command_parses_as_written() {
        let Cmd::Load(Load::Feed(f)) =
            p("sn-bench load feed --cold --follows 1000 --rate 50 --duration 60s").cmd
        else {
            panic!()
        };
        assert!(f.cold);
        assert_eq!(
            (f.follows, f.rate, f.duration, f.addr.as_str()),
            (1000, 50, secs(60), DEFAULT_ADDR)
        );
    }

    #[test]
    fn p3_to_p6_load_commands_parse_as_written() {
        let Cmd::Load(Load::Publish {
            author_followers,
            rate,
            ..
        }) = p("sn-bench load publish --author-followers 10000 --rate 5").cmd
        else {
            panic!()
        };
        assert_eq!((author_followers, rate), (10_000, 5));
        let Cmd::Load(Load::Like { rate, duration, .. }) =
            p("sn-bench load like --rate 1000 --duration 120s").cmd
        else {
            panic!()
        };
        assert_eq!((rate, duration), (1000, secs(120)));
        let Cmd::Load(Load::Chat { connections, conversations, rate, duration, .. }) = p("sn-bench load chat --connections 10000 --conversations 5000 --rate 2000 --duration 120s").cmd else { panic!() };
        assert_eq!(
            (connections, conversations, rate, duration),
            (10_000, 5000, 2000, secs(120))
        );
        let parsed = p(
            "sn-bench load chat --connections 10000 --conversations 5000 --rate 2000 --duration 120s",
        );
        assert_eq!(parsed.common.connections, DEFAULT_CONNECTIONS);
        let Cmd::Load(Load::IdleWs {
            connections, hold, ..
        }) = p("sn-bench load idle-ws --connections 50000 --hold 120s").cmd
        else {
            panic!()
        };
        assert_eq!((connections, hold), (50_000, secs(120)));
    }

    #[test]
    fn p9_login_commands_parse_as_written() {
        let Cmd::Load(Load::Login {
            rate,
            duration,
            users,
            ..
        }) = p("sn-bench load login --rate 10 --duration 60s --users 1000").cmd
        else {
            panic!()
        };
        assert_eq!((rate, duration, users), (10, secs(60), 1000));
        let Cmd::Load(Load::Login { rate, duration, .. }) =
            p("sn-bench load login --rate 200 --duration 30s --users 1000").cmd
        else {
            panic!()
        };
        assert_eq!((rate, duration), (200, secs(30)));
    }

    #[test]
    fn media_rss_startup_sql_and_baseline_commands_parse_as_written() {
        let Cmd::Media {
            kind,
            file,
            runs,
            baseline,
            ..
        } = p("sn-bench media image --file fixtures/images/12mp.jpg --runs 50").cmd
        else {
            panic!()
        };
        assert_eq!(
            (kind, file.as_str(), runs, baseline),
            (MediaKind::Image, "fixtures/images/12mp.jpg", 50, None)
        );
        let Cmd::Media { baseline, .. } =
            p("sn-bench media image --file fixtures/images/12mp.jpg --runs 50 --baseline vips").cmd
        else {
            panic!()
        };
        assert_eq!(baseline.as_deref(), Some("vips"));
        let Cmd::Media { kind, runs, .. } =
            p("sn-bench media video --file fixtures/video/30s_1080x1920.mp4 --runs 5").cmd
        else {
            panic!()
        };
        assert_eq!((kind, runs), (MediaKind::Video, 5));
        assert!(
            matches!(p("sn-bench rss --after start").cmd, Cmd::Rss { ref after, .. } if after == "start")
        );
        assert!(
            matches!(p("sn-bench rss --after p1").cmd, Cmd::Rss { ref after, .. } if after == "p1")
        );
        assert!(matches!(
            p("sn-bench startup --runs 10").cmd,
            Cmd::Startup { runs: 10, .. }
        ));
        assert!(matches!(
            p("sn-bench sql like-direct").cmd,
            Cmd::SqlLikeDirect { .. }
        ));
        assert!(
            matches!(p("sn-bench baseline lemmy --load D1").cmd, Cmd::BaselineLemmy { load: Some(ref d), run: false, .. } if d == "D1")
        );
        assert!(matches!(
            p("sn-bench baseline lemmy --run").cmd,
            Cmd::BaselineLemmy {
                load: None,
                run: true,
                ..
            }
        ));
    }

    #[test]
    fn bad_command_lines_name_the_problem() {
        let err = |line: &str| {
            let args: Vec<String> = line.split_whitespace().skip(1).map(str::to_owned).collect();
            parse(&args).expect_err(line)
        };
        assert!(err("sn-bench load like --rate 10").contains("--duration is required"));
        assert!(err("sn-bench load like --rate ten --duration 5s").contains("--rate"));
        assert!(err("sn-bench load like --rate 10 --duration 5s --bogus 1").contains("--bogus"));
        assert!(err("sn-bench load like --rate 10 --duration").contains("needs a value"));
        assert!(
            err("sn-bench load feed --rate 1 --duration 1s --mode sideways").contains("--mode")
        );
        assert!(err("sn-bench load feed --cold --rate 1 --duration 1s").contains("--follows"));
        assert!(err("sn-bench rss --after later").contains("--after"));
        assert!(err("sn-bench baseline lemmy").contains("--load"));
        assert!(err("sn-bench nothing").contains("unknown command"));
        assert!(err("sn-bench load like --rate 1 --rate 2 --duration 1s").contains("twice"));
    }

    #[test]
    fn every_load_scenario_takes_a_db_to_ask_for_its_version() {
        let lines = [
            "sn-bench load feed --rate 1 --duration 1s",
            "sn-bench load feed --cold --follows 1000 --rate 50 --duration 60s",
            "sn-bench load like --rate 1 --duration 1s",
            "sn-bench load chat --connections 10 --conversations 5 --rate 2 --duration 1s",
            "sn-bench load idle-ws --connections 10 --hold 1s",
            "sn-bench load login --rate 1 --duration 1s --users 10",
            "sn-bench load publish --author-followers 10 --rate 1",
        ];
        for line in lines {
            let with = p(&format!("{line} --db $DB"));
            let db = match with.cmd {
                Cmd::Load(Load::Feed(f)) => f.db,
                Cmd::Load(
                    Load::Like { db, .. }
                    | Load::Chat { db, .. }
                    | Load::IdleWs { db, .. }
                    | Load::Login { db, .. }
                    | Load::Publish { db, .. },
                ) => db,
                other => panic!("{line}: {other:?}"),
            };
            assert_eq!(
                db.as_deref(),
                Some("postgres://u@127.0.0.1:5433/d"),
                "{line}"
            );
            let without = p(line);
            let none = match without.cmd {
                Cmd::Load(Load::Feed(f)) => f.db,
                Cmd::Load(
                    Load::Like { db, .. }
                    | Load::Chat { db, .. }
                    | Load::IdleWs { db, .. }
                    | Load::Login { db, .. }
                    | Load::Publish { db, .. },
                ) => db,
                other => panic!("{line}: {other:?}"),
            };
            assert_eq!(none, None, "{line}");
        }
    }

    /// The flags the USAGE text names for one command: its own line and the lines under it.
    fn usage_flags(key: &str) -> std::collections::BTreeSet<String> {
        let lines: Vec<&str> = USAGE.lines().collect();
        let start = lines
            .iter()
            .position(|l| l.starts_with(&format!("  {key} ")))
            .unwrap_or_else(|| panic!("USAGE has no line for {key}"));
        let mut text = lines[start].to_owned();
        for l in &lines[start + 1..] {
            if !l.starts_with("       ") {
                break;
            }
            text.push(' ');
            text.push_str(l);
        }
        flags_in(&text)
    }

    fn flags_in(text: &str) -> std::collections::BTreeSet<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter_map(|w| w.strip_prefix("--"))
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_usage_names_the_flags_each_command_truly_takes() {
        // (the USAGE line, a command line that parses, the other flags it takes with a value
        // that parses, and the switches it takes).
        type Row = (
            &'static str,
            &'static str,
            &'static [(&'static str, &'static str)],
            &'static [&'static str],
        );
        let rows: &[Row] = &[
            (
                "seed",
                "seed --db $DB --users 10 --zipf 1.1 --mean-follows 5 --posts 10 --reels 1 --days 3 --seed 1",
                &[
                    ("end-date", "2026-12-01"),
                    ("max-followers", "9"),
                    ("cohort-follows", "3"),
                    ("cohort-users", "2"),
                    ("login-users", "4"),
                    ("publishers", "2"),
                ],
                &[],
            ),
            (
                "load feed",
                "load feed --rate 1 --duration 1s",
                &[
                    ("addr", "127.0.0.1:1"),
                    ("warmup", "1s"),
                    ("mode", "ranked"),
                    ("surface", "reels"),
                    ("users-from-dataset", "D2"),
                    ("path", "sql-pull"),
                    ("follows", "9"),
                    ("db", "$DB"),
                ],
                &["cold"],
            ),
            (
                "load like",
                "load like --rate 1 --duration 1s",
                &[
                    ("addr", "127.0.0.1:1"),
                    ("warmup", "1s"),
                    ("users-from-dataset", "D1"),
                    ("db", "$DB"),
                ],
                &[],
            ),
            (
                "load chat",
                "load chat --connections 4 --conversations 2 --rate 1 --duration 1s",
                &[("addr", "127.0.0.1:1"), ("db", "$DB")],
                &[],
            ),
            (
                "load idle-ws",
                "load idle-ws --connections 4 --hold 1s",
                &[("addr", "127.0.0.1:1"), ("pid", "7"), ("db", "$DB")],
                &[],
            ),
            (
                "load login",
                "load login --rate 1 --duration 1s --users 5",
                &[
                    ("addr", "127.0.0.1:1"),
                    ("pid", "7"),
                    ("users-from-dataset", "D1"),
                    ("db", "$DB"),
                ],
                &[],
            ),
            (
                "load publish",
                "load publish --author-followers 10 --rate 1",
                &[
                    ("duration", "1s"),
                    ("addr", "127.0.0.1:1"),
                    ("users-from-dataset", "D1"),
                    ("db", "$DB"),
                ],
                &[],
            ),
            (
                "media",
                "media image --file f.jpg --runs 2",
                &[
                    ("baseline", "vips"),
                    ("addr", "127.0.0.1:1"),
                    ("users-from-dataset", "D1"),
                ],
                &[],
            ),
            ("rss", "rss --after start", &[("pid", "7")], &[]),
            (
                "startup",
                "startup --runs 2",
                &[
                    ("snd", "snd"),
                    ("config", "c.toml"),
                    ("addr", "127.0.0.1:1"),
                ],
                &[],
            ),
            (
                "sql like-direct",
                "sql like-direct",
                &[
                    ("db", "$DB"),
                    ("rate", "5"),
                    ("duration", "1s"),
                    ("users-from-dataset", "D1"),
                ],
                &[],
            ),
            (
                "baseline lemmy",
                "baseline lemmy --run",
                &[
                    ("addr", "127.0.0.1:1"),
                    ("rate", "5"),
                    ("duration", "1s"),
                    ("warmup", "1s"),
                    ("tokens", "t.txt"),
                    ("load", "D1"),
                ],
                &[],
            ),
        ];
        let common = [
            ("results-dir", "r"),
            ("id", "x"),
            ("data-dir", "d"),
            ("origin", "https://o.test"),
            ("connections", "5"),
            ("timeout", "5s"),
        ];
        let usage_common = flags_in(USAGE.split("every command also takes").nth(1).unwrap());
        for (key, base, extra, switches) in rows {
            let base_flags = flags_in(base);
            // Every flag the command takes beyond the base is accepted, and nothing else is named.
            let mut named: std::collections::BTreeSet<String> = base_flags.clone();
            for (flag, value) in *extra {
                let line = format!("sn-bench {base} --{flag} {value}");
                if *key == "baseline lemmy" && *flag == "load" {
                    // `--load` and `--run` are the two ways in; each parses alone.
                    p(&format!("sn-bench baseline lemmy --load {value}"));
                } else {
                    p(&line);
                }
                named.insert((*flag).to_owned());
            }
            for flag in *switches {
                let needs = if *flag == "cold" { " --follows 9" } else { "" };
                p(&format!("sn-bench {base} --{flag}{needs}"));
                named.insert((*flag).to_owned());
            }
            assert_eq!(
                usage_flags(key),
                named,
                "USAGE for {key} names other flags than it takes"
            );
            // The flags every command takes are accepted here, `--connections` apart for the
            // two commands that use it for their WebSockets.
            for (flag, value) in common {
                if flag == "connections" && base_flags.contains("connections") {
                    continue;
                }
                p(&format!("sn-bench {base} --{flag} {value}"));
                assert!(usage_common.contains(flag), "USAGE leaves out --{flag}");
            }
        }
        assert!(USAGE.contains("only seed takes --seed"));
        // `--seed` is the seed command's alone.
        let err = parse(&[
            "load".to_owned(),
            "like".to_owned(),
            "--rate".to_owned(),
            "1".to_owned(),
            "--duration".to_owned(),
            "1s".to_owned(),
            "--seed".to_owned(),
            "3".to_owned(),
        ])
        .unwrap_err();
        assert!(err.contains("unknown flag --seed"), "{err}");
    }

    #[test]
    fn a_request_timeout_has_a_default_and_a_flag() {
        let line = "sn-bench load like --rate 1 --duration 1s";
        assert_eq!(p(line).common.timeout, DEFAULT_TIMEOUT);
        assert_eq!(DEFAULT_TIMEOUT, secs(30));
        assert_eq!(
            p(&format!("{line} --timeout 2500ms")).common.timeout,
            Duration::from_millis(2500)
        );
        assert_eq!(
            p("sn-bench rss --after start --timeout 5s").common.timeout,
            secs(5)
        );
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("120s"), Ok(secs(120)));
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration("2m"), Ok(secs(120)));
        assert_eq!(parse_duration("1h"), Ok(secs(3600)));
        assert_eq!(parse_duration("7"), Ok(secs(7)));
        assert!(parse_duration("fast").is_err());
        assert!(parse_duration("10x").is_err());
    }
}
