//! The result folder of PERFORMANCE section 4: `bench/results/YYYY-MM-DD-<id>/` with
//! `result.json`, `histogram.hlog`, `machine.txt`, `command.txt` and `README.md`, holding what
//! rule 1 asks for: the exact command, the commit, the machine, the dataset and the numbers.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hdrhistogram::Histogram;
use hdrhistogram::serialization::V2DeflateSerializer;
use hdrhistogram::serialization::interval_log::{IntervalLogWriterBuilder, Tag};
use serde_json::{Value, json};

use crate::openloop::Pace;
use crate::util::{sha256_hex, today};

/// The latency of a run in the units of the spec: microseconds, with the percentiles of rule 4.
pub fn latency_json(h: &Histogram<u64>) -> Value {
    json!({
        "count": h.len(),
        "min_us": h.min(),
        "mean_us": h.mean(),
        "p50_us": h.value_at_quantile(0.50),
        "p90_us": h.value_at_quantile(0.90),
        "p99_us": h.value_at_quantile(0.99),
        "p99_9_us": h.value_at_quantile(0.999),
        "max_us": h.max(),
    })
}

fn ms(us: u64) -> String {
    format!("{:.2} ms", us as f64 / 1000.0)
}

/// The one sentence a README states: the result and its conditions.
pub fn sentence(label: &str, h: &Histogram<u64>, conditions: &str) -> String {
    format!(
        "{label}: p50 {}, p90 {}, p99 {}, p99.9 {} and max {} over {} successful requests, {conditions}.",
        ms(h.value_at_quantile(0.50)),
        ms(h.value_at_quantile(0.90)),
        ms(h.value_at_quantile(0.99)),
        ms(h.value_at_quantile(0.999)),
        ms(h.max()),
        h.len(),
    )
}

/// The result of a run with its requests and errors counted. `h` holds the successful
/// requests only, and the sentence says so. A run with no success has no percentiles to state,
/// so it states the failure and nothing else: a line of zeros would read as a fast server.
pub fn run_sentence(label: &str, h: &Histogram<u64>, errors: u64, conditions: &str) -> String {
    let ok = h.len();
    let total = ok + errors;
    let share = if total == 0 {
        0.0
    } else {
        errors as f64 * 100.0 / total as f64
    };
    if ok == 0 {
        return format!(
            "{label}: no request succeeded, so there are no latency percentiles; {errors} of {total} requests failed ({share:.1}%), {conditions}."
        );
    }
    format!(
        "{} Requests: {total}, errors: {errors}, error share: {share:.2}%; the percentiles are over the {ok} successful requests only.",
        sentence(label, h, conditions)
    )
}

/// What the run achieved next to what it was asked for, for the README and the console.
pub fn pace_text(p: &Pace) -> String {
    format!(
        "Pace: asked for {} requests a second; over the measured window the tool sent {:.1} a second and completed {:.1} a second, and the whole run took {:.1} s for a plan of {:.1} s.",
        p.asked_rate,
        p.send_rate,
        p.completion_rate,
        p.elapsed.as_secs_f64(),
        p.planned.as_secs_f64(),
    )
}

/// The plain sentence a run that could not keep its schedule says, or `None` for one that did.
/// It never gives the asked for rate as the rate of the run.
pub fn behind_text(p: &Pace) -> Option<String> {
    p.behind.as_ref().map(|why| {
        format!(
            "THE SCHEDULE WAS NOT KEPT: {why}. These latencies describe a run that sent {:.1} requests a second, whatever rate was asked for.",
            p.send_rate
        )
    })
}

/// What one run leaves behind.
pub struct Report {
    /// The folder name after the date, from `--id` or the command.
    pub id: String,
    pub argv: Vec<String>,
    /// The sentence of `README.md`.
    pub sentence: String,
    /// Everything else `result.json` carries: the parameters, the counts, the dataset.
    pub body: Value,
    pub histogram: Option<Histogram<u64>>,
    /// The latencies of the failed requests, kept apart from the successful ones so the
    /// percentiles are not moved by them and a storm of timeouts is still there to see.
    pub failed_histogram: Option<Histogram<u64>>,
    pub warmup: Duration,
    pub duration: Duration,
}

/// The command as it was typed, with any password in a URL replaced.
pub fn command_text(argv: &[String]) -> String {
    argv.iter().map(|a| redact(a)).collect::<Vec<_>>().join(" ")
}

/// `postgres://user:secret@host/db` becomes `postgres://user:***@host/db`.
pub fn redact(arg: &str) -> String {
    let Some(scheme_end) = arg.find("://") else {
        return arg.to_owned();
    };
    let rest = &arg[scheme_end + 3..];
    let Some(at) = rest.rfind('@') else {
        return arg.to_owned();
    };
    let (userinfo, tail) = rest.split_at(at);
    match userinfo.split_once(':') {
        Some((user, _)) => format!("{}{}:***{}", &arg[..scheme_end + 3], user, tail),
        None => arg.to_owned(),
    }
}

fn run_line(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        Ok(out) => format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(e) => format!("{program} not available ({e})"),
    }
}

/// What `machine.txt` says of PostgreSQL when the command line named no database.
pub const NO_DB: &str = "no --db given, so no PostgreSQL was asked";

/// The answer of `select version()` at `url`, or the reason there is none. It is asked through
/// the database driver, not the `psql` program, which a benchmark machine may not have; the
/// text of a failure never carries the URL, so no password reaches the result folder.
pub async fn postgres_version(url: Option<&str>) -> String {
    use sqlx::Connection;
    let Some(url) = url else {
        return NO_DB.to_owned();
    };
    let asked = async {
        let mut conn = sqlx::PgConnection::connect(url).await?;
        sqlx::query_scalar::<_, String>("select version()")
            .fetch_one(&mut conn)
            .await
    };
    match tokio::time::timeout(Duration::from_secs(10), asked).await {
        Ok(Ok(version)) => version,
        Ok(Err(e)) => format!(
            "select version() failed: {}",
            e.to_string()
                .split_whitespace()
                .map(redact)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Err(_) => "select version() timed out after 10 s".to_owned(),
    }
}

/// `machine.txt`: the commands PERFORMANCE section 4 names, each with its output or the reason
/// it has none (`lscpu`, `free` and `uname` do not exist on Windows), the PostgreSQL version
/// (`postgres`, from `postgres_version`), the commit, and the hash of the configuration the run
/// used (rule 7).
pub fn machine_text(postgres: &str, config: Option<&Path>) -> String {
    let mut out = String::new();
    let mut section = |title: &str, body: String| {
        out.push_str(&format!("== {title}\n{body}\n\n"));
    };
    section("lscpu", run_line("lscpu", &[]));
    section("free -g", run_line("free", &["-g"]));
    section("uname -a", run_line("uname", &["-a"]));
    section(
        "environment",
        format!(
            "os={} arch={} logical_cpus={} PROCESSOR_IDENTIFIER={}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
            std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default(),
        ),
    );
    section("PostgreSQL select version()", postgres.to_owned());
    section("commit", run_line("git", &["rev-parse", "HEAD"]));
    if let Some(path) = config {
        let hash =
            std::fs::read(path).map_or_else(|e| format!("unreadable ({e})"), |b| sha256_hex(&b));
        section("configuration", format!("{} sha256 {hash}", path.display()));
    }
    let settings = Path::new("deploy/postgresql.conf.d/snd.conf");
    let hash =
        std::fs::read(settings).map_or_else(|e| format!("unreadable ({e})"), |b| sha256_hex(&b));
    section(
        "PostgreSQL settings file",
        format!("{} sha256 {hash}", settings.display()),
    );
    out
}

fn io(what: &str, e: std::io::Error) -> String {
    format!("{what}: {e}")
}

/// The raw histogram as an HdrHistogram interval log.
fn hlog(
    h: &Histogram<u64>,
    warmup: Duration,
    duration: Duration,
    id: &str,
    tag: &'static str,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut serializer = V2DeflateSerializer::new();
    let mut writer = IntervalLogWriterBuilder::new()
        .add_comment(&format!(
            "sn-bench {id}: latency in microseconds, charged from the scheduled time"
        ))
        .with_start_time(std::time::SystemTime::now())
        .begin_log_with(&mut bytes, &mut serializer)
        .map_err(|e| format!("histogram log: {e:?}"))?;
    writer
        .write_histogram(h, warmup, duration, Tag::new(tag))
        .map_err(|e| format!("histogram log: {e:?}"))?;
    drop(writer);
    Ok(bytes)
}

/// Writes the folder under `root` and returns its path.
pub fn write(root: &Path, date: &str, report: &Report, machine: &str) -> Result<PathBuf, String> {
    let dir = root.join(format!("{date}-{}", report.id));
    std::fs::create_dir_all(&dir).map_err(|e| io(&format!("creating {}", dir.display()), e))?;
    let put =
        |name: &str, data: &[u8]| std::fs::write(dir.join(name), data).map_err(|e| io(name, e));
    put(
        "command.txt",
        format!("{}\n", command_text(&report.argv)).as_bytes(),
    )?;
    put("machine.txt", machine.as_bytes())?;
    let mut body = report.body.clone();
    if let (Some(map), Some(h)) = (body.as_object_mut(), &report.histogram) {
        map.insert("latency".to_owned(), latency_json(h));
    }
    if let Some(map) = body.as_object_mut() {
        map.insert("warmup_s".to_owned(), json!(report.warmup.as_secs_f64()));
        map.insert(
            "duration_s".to_owned(),
            json!(report.duration.as_secs_f64()),
        );
        map.insert("command".to_owned(), json!(command_text(&report.argv)));
        if let Some(h) = &report.failed_histogram {
            map.insert("failed_latency".to_owned(), latency_json(h));
        }
        map.insert("date".to_owned(), json!(date));
    }
    let json = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
    put("result.json", format!("{json}\n").as_bytes())?;
    if let Some(h) = &report.histogram {
        put(
            "histogram.hlog",
            &hlog(h, report.warmup, report.duration, &report.id, "latency_us")?,
        )?;
    }
    if let Some(h) = &report.failed_histogram {
        put(
            "histogram-failed.hlog",
            &hlog(
                h,
                report.warmup,
                report.duration,
                &report.id,
                "latency_us_failed",
            )?,
        )?;
    }
    let failed_note = if report.failed_histogram.is_some() {
        " The latencies of the failed requests are in `histogram-failed.hlog`, apart from the percentiles."
    } else {
        ""
    };
    put("README.md", format!("{}\n\nCommand: `{}`. See `machine.txt` for the machine and `result.json` for every number.{failed_note}\n", report.sentence, command_text(&report.argv)).as_bytes())?;
    Ok(dir)
}

/// `today()` is the date of the run; tests pass their own.
pub fn write_today(root: &Path, report: &Report, machine: &str) -> Result<PathBuf, String> {
    write(root, &today(), report, machine)
}

#[cfg(test)]
mod tests {
    use hdrhistogram::serialization::interval_log::IntervalLogIterator;

    use super::*;
    use crate::openloop::new_histogram;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sn-bench-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sample() -> Report {
        let mut h = new_histogram();
        for us in [800, 900, 1_000, 1_200, 40_000] {
            h.record(us).unwrap();
        }
        Report {
            id: "p1-feed-chronological".to_owned(),
            argv: [
                "sn-bench",
                "seed",
                "--db",
                "postgres://u:hunter2@127.0.0.1:5433/d",
                "--seed",
                "1",
            ]
            .map(str::to_owned)
            .to_vec(),
            sentence: sentence(
                "P1 feed",
                &h,
                "500 requests/s for 120 s after 60 s of warm-up",
            ),
            body: json!({"dataset": {"seed": 1, "users": 100000}, "errors": 0}),
            histogram: Some(h),
            failed_histogram: None,
            warmup: Duration::from_secs(60),
            duration: Duration::from_secs(120),
        }
    }

    #[test]
    fn the_result_folder_has_the_layout_of_section_4() {
        let root = scratch("layout");
        let dir = write(&root, "2026-12-19", &sample(), "== commit\nabc\n").unwrap();
        assert!(dir.ends_with("2026-12-19-p1-feed-chronological"));
        for name in [
            "result.json",
            "histogram.hlog",
            "machine.txt",
            "command.txt",
            "README.md",
        ] {
            assert!(dir.join(name).is_file(), "{name} is missing");
        }
        let result: Value =
            serde_json::from_slice(&std::fs::read(dir.join("result.json")).unwrap()).unwrap();
        assert_eq!(result["latency"]["count"], 5);
        // Three significant digits: the histogram reports the top of the 40,000 us bucket.
        assert!((40_000..40_100).contains(&result["latency"]["max_us"].as_u64().unwrap()));
        assert_eq!(result["dataset"]["users"], 100_000);
        assert_eq!(result["warmup_s"], 60.0);
        assert_eq!(result["duration_s"], 120.0);
        for key in ["p50_us", "p90_us", "p99_us", "p99_9_us", "max_us"] {
            assert!(result["latency"][key].is_u64(), "{key} is missing");
        }
        let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(readme.starts_with("P1 feed: p50 "), "{readme}");
        assert!(readme.contains("p99.9") && readme.contains("over 5 successful requests"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn each_percentile_is_read_at_its_own_quantile() {
        // 1,000 requests of 1 ms to 1,000 ms, one each: the percentile of rule 4 is the value
        // at that rank, so a percentile read at a neighbouring quantile is off by 1 % or more.
        let mut h = new_histogram();
        for ms in 1..=1000u64 {
            h.record(ms * 1000).unwrap();
        }
        let json = latency_json(&h);
        for (key, want) in [
            ("p50_us", 500_000u64),
            ("p90_us", 900_000),
            ("p99_us", 990_000),
            ("p99_9_us", 999_000),
            ("max_us", 1_000_000),
        ] {
            let got = json[key].as_u64().unwrap();
            assert!(
                got.abs_diff(want) <= want / 500,
                "{key} is {got}, not near {want}"
            );
        }
        let line = sentence("P1 feed", &h, "conditions");
        for part in [
            "p50 500.",
            "p90 900.",
            "p99 990.",
            "p99.9 999.",
            "max 1000.",
        ] {
            assert!(line.contains(part), "{part} is missing from {line}");
        }
    }

    #[test]
    fn the_command_file_keeps_the_command_and_loses_the_password() {
        let root = scratch("command");
        let dir = write(&root, "2026-12-19", &sample(), "").unwrap();
        let command = std::fs::read_to_string(dir.join("command.txt")).unwrap();
        assert_eq!(
            command.trim(),
            "sn-bench seed --db postgres://u:***@127.0.0.1:5433/d --seed 1"
        );
        assert!(!command.contains("hunter2"));
        let result = std::fs::read_to_string(dir.join("result.json")).unwrap();
        assert!(!result.contains("hunter2"));
        assert_eq!(redact("127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(redact("postgres://u@h/d"), "postgres://u@h/d");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_histogram_log_reads_back_with_its_counts() {
        let root = scratch("hlog");
        let dir = write(&root, "2026-12-19", &sample(), "").unwrap();
        let bytes = std::fs::read(dir.join("histogram.hlog")).unwrap();
        let mut intervals = 0;
        for entry in IntervalLogIterator::new(&bytes) {
            if let hdrhistogram::serialization::interval_log::LogEntry::Interval(i) = entry.unwrap()
            {
                assert_eq!(i.tag().map(|t| t.as_str()), Some("latency_us"));
                intervals += 1;
            }
        }
        assert_eq!(intervals, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn the_postgresql_version_is_asked_for_or_said_not_to_be() {
        let text = machine_text(&postgres_version(None).await, None);
        assert!(
            text.contains("PostgreSQL select version()\nno --db given, so no PostgreSQL was asked"),
            "{text}"
        );
        // A database that cannot be reached is a reason in the file, with no password in it.
        let said = postgres_version(Some("postgres://bench:hunter2@127.0.0.1:1/none")).await;
        assert!(said.starts_with("select version() failed"), "{said}");
        assert!(!said.contains("hunter2"), "{said}");
        let text = machine_text("PostgreSQL 17.4 on test", None);
        assert!(text.contains("\nPostgreSQL 17.4 on test\n"), "{text}");
    }

    #[tokio::test]
    async fn a_live_database_answers_with_its_version() {
        let Ok(url) = std::env::var("SN_TEST_DATABASE_URL") else {
            assert!(
                std::env::var("SN_REQUIRE_DB").is_err(),
                "SN_REQUIRE_DB is set and SN_TEST_DATABASE_URL is not"
            );
            return;
        };
        let version = postgres_version(Some(&url)).await;
        assert!(version.starts_with("PostgreSQL "), "{version}");
        assert!(!version.contains("postgres://"));
    }

    #[test]
    fn the_machine_file_names_every_command_of_the_section() {
        let text = machine_text(NO_DB, None);
        for title in [
            "== lscpu",
            "== free -g",
            "== uname -a",
            "== PostgreSQL select version()",
            "== commit",
            "== PostgreSQL settings file",
        ] {
            assert!(text.contains(title), "{title} is missing");
        }
    }
}
