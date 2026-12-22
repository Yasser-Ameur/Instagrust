//! Measurements of the `snd` process itself: resident memory (P6, P9, P10) and the time from
//! process start to `/readyz` (P11).

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cli::Cmd;
use crate::load::Env;
use crate::results::{self, Report};

/// `VmRSS` of a `/proc/<pid>/status`, in KiB.
pub fn parse_vmrss(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

/// The resident set of a process in KiB, where `/proc` exists. P6 and P10 name Linux, so on
/// any other system there is no number, and the result says so instead of guessing.
pub fn rss_kib(pid: u32) -> Option<u64> {
    parse_vmrss(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

/// The first process whose `comm` is `snd`.
pub fn find_snd() -> Option<u32> {
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let pid: u32 = e.file_name().to_str()?.parse().ok()?;
        let comm = std::fs::read_to_string(e.path().join("comm")).ok()?;
        (comm.trim() == "snd").then_some(pid)
    })
}

/// P10: the resident memory of `snd serve`, against the bound of the stage.
pub fn rss(env: &Env, after: &str, pid: Option<u32>) -> Result<bool, String> {
    let pid = pid.or_else(find_snd).ok_or(
        "no snd process found: pass --pid (RSS is read from /proc, so this runs on Linux)",
    )?;
    let kib = rss_kib(pid).ok_or_else(|| {
        format!("cannot read /proc/{pid}/status: RSS is read from /proc, so this runs on Linux")
    })?;
    let (bound_kib, bound_text) = if after == "start" {
        (60 * 1024, "60 MiB after start against an empty database")
    } else {
        (1536 * 1024, "1.5 GiB after P1 at D1")
    };
    let within = kib <= bound_kib;
    let sentence = format!(
        "P10 memory {after}: snd (pid {pid}) holds {:.1} MiB resident, {} the bound of {bound_text}.",
        kib as f64 / 1024.0,
        if within { "within" } else { "OVER" }
    );
    let report = Report {
        id: env
            .common
            .id
            .clone()
            .unwrap_or_else(|| format!("p10-rss-{after}")),
        argv: env.argv.clone(),
        sentence: sentence.clone(),
        body: json!({"scenario": "rss", "after": after, "pid": pid, "rss_kib": kib, "bound_kib": bound_kib, "within_bound": within}),
        histogram: None,
        failed_histogram: None,
        warmup: Duration::ZERO,
        duration: Duration::ZERO,
    };
    let dir = results::write_today(
        Path::new(&env.common.results_dir),
        &report,
        &results::machine_text(results::NO_DB, Some(Path::new("deploy/bench.toml"))),
    )?;
    println!("{sentence}\nresult: {}", dir.display());
    Ok(within)
}

/// P11: starts `snd serve` `runs` times and times each start to the first 200 from `/readyz`.
/// The caller names the listener the config binds. Each child is stopped by its handle.
pub async fn startup(env: &Env, cmd: &Cmd) -> Result<bool, String> {
    let Cmd::Startup {
        runs,
        snd,
        config,
        addr,
    } = cmd
    else {
        return Err("not a startup command".to_owned());
    };
    let client = crate::http::Client::new(addr, &crate::load::origin_of(&env.common))
        .with_timeout(env.common.timeout);
    let mut times = Vec::new();
    for run in 0..*runs {
        let started = Instant::now();
        let mut child = tokio::process::Command::new(snd)
            .args(["serve", "--config", config])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("starting {snd}: {e}"))?;
        let ready = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!(
                    "run {run}: {snd} exited with {status} before /readyz answered"
                ));
            }
            if started.elapsed() > Duration::from_secs(60) {
                let _ = child.kill().await;
                return Err(format!("run {run}: no 200 from /readyz within 60 s"));
            }
            if client
                .get("/api/v1/readyz", None)
                .await
                .is_ok_and(|r| r.status == 200)
            {
                break started.elapsed();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        times.push(ready);
        let _ = child.kill().await;
        let _ = child.wait().await;
        // The listener is free again before the next start.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    times.sort();
    let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
    let median = times.get(times.len() / 2).map_or(0.0, ms);
    let worst = times.last().map_or(0.0, ms);
    let within = worst <= 2000.0;
    let sentence = format!(
        "P11 start to ready: median {median:.0} ms and worst {worst:.0} ms over {} starts of `{snd} serve --config {config}`, {} the 2 s bound; the dataset loaded is whatever the database behind that config holds.",
        times.len(),
        if within { "within" } else { "OVER" }
    );
    let report = Report {
        id: env
            .common
            .id
            .clone()
            .unwrap_or_else(|| "p11-startup".to_owned()),
        argv: env.argv.clone(),
        sentence: sentence.clone(),
        body: json!({"scenario": "startup", "runs": times.len(), "ready_ms": times.iter().map(ms).collect::<Vec<_>>(), "median_ms": median, "worst_ms": worst, "within_bound": within, "config": config, "addr": addr}),
        histogram: None,
        failed_histogram: None,
        warmup: Duration::ZERO,
        duration: Duration::ZERO,
    };
    let dir = results::write_today(
        Path::new(&env.common.results_dir),
        &report,
        &results::machine_text(results::NO_DB, Some(Path::new(config))),
    )?;
    println!("{sentence}\nresult: {}", dir.display());
    Ok(within)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vmrss_is_read_from_a_status_file() {
        let status = "Name:\tsnd\nVmPeak:\t  200000 kB\nVmRSS:\t   58123 kB\nThreads:\t12\n";
        assert_eq!(parse_vmrss(status), Some(58_123));
        assert_eq!(parse_vmrss("Name:\tsnd\n"), None);
    }
}
