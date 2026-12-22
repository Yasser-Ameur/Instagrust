//! P7 and P8: a file uploaded the way a client does it, timed from `POST /uploads/{id}/complete`
//! to the media being `ready`.
//!
//! `snd media-worker` is spawned by the server inside its sandbox with confinement arguments
//! the server builds, so the benchmark drives the server instead of the worker: the time it
//! reports includes the spawn, the worker and the rows the server writes, which is the number
//! P7 asks for ("including process spawn") and a little more (the answer and the polling).
//! The peak memory of the worker child and the CPU seconds per input second of P8 are
//! measured by the machine, not by this client, and are not reported here.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use hyper::Method;
use hyper::body::Bytes;
use serde_json::json;

use crate::cli::MediaKind;
use crate::http::{Call, Client};
use crate::load::{Env, load_dataset, origin_of};
use crate::openloop::new_histogram;
use crate::results::{self, Report};

const CHUNK: usize = 256 * 1024;

fn status(what: &str, want: u16, got: u16, body: &[u8]) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!(
            "{what}: status {got}, wanted {want}: {}",
            String::from_utf8_lossy(body)
                .chars()
                .take(160)
                .collect::<String>()
        ))
    }
}

/// One upload. Returns the time from sending `complete` to the first `GET /media/{id}` that
/// says `ready`.
async fn one_run(
    client: &Client,
    token: &str,
    file: &[u8],
    purpose: &str,
    content_type: &str,
    poll: Duration,
) -> Result<Duration, String> {
    let create = json!({"purpose": purpose, "byte_size": file.len(), "content_type": content_type})
        .to_string();
    let reply = client
        .send_json(Method::POST, "/api/v1/uploads", Some(token), create)
        .await?;
    status("create upload", 201, reply.status, &reply.body)?;
    let upload = serde_json::from_slice::<serde_json::Value>(&reply.body)
        .ok()
        .and_then(|v| {
            v.get("upload_id")
                .and_then(|i| i.as_str())
                .map(str::to_owned)
        })
        .ok_or("the upload answer has no upload_id")?;
    let mut offset = 0;
    for chunk in file.chunks(CHUNK) {
        let call = Call {
            token: Some(token),
            raw: Some(Bytes::copy_from_slice(chunk)),
            headers: vec![
                ("upload-offset", offset.to_string()),
                ("content-type", "application/offset+octet-stream".to_owned()),
            ],
            ..Call::default()
        };
        let reply = client
            .request(Method::PUT, &format!("/api/v1/uploads/{upload}"), call)
            .await?;
        status("append", 204, reply.status, &reply.body)?;
        offset += chunk.len();
    }
    let started = Instant::now();
    let reply = client
        .send_json(
            Method::POST,
            &format!("/api/v1/uploads/{upload}/complete"),
            Some(token),
            "{}".to_owned(),
        )
        .await?;
    status("complete", 202, reply.status, &reply.body)?;
    let media = serde_json::from_slice::<serde_json::Value>(&reply.body)
        .ok()
        .and_then(|v| {
            v.pointer("/media/id")
                .and_then(|i| i.as_str())
                .map(str::to_owned)
        })
        .ok_or("the complete answer has no media id")?;
    loop {
        let reply = client
            .get(&format!("/api/v1/media/{media}"), Some(token))
            .await?;
        status("media", 200, reply.status, &reply.body)?;
        let state = serde_json::from_slice::<serde_json::Value>(&reply.body)
            .ok()
            .and_then(|v| v.get("state").and_then(|s| s.as_str()).map(str::to_owned));
        match state.as_deref() {
            Some("ready") => return Ok(started.elapsed()),
            Some("failed") => {
                return Err(format!(
                    "the media failed: {}",
                    String::from_utf8_lossy(&reply.body)
                ));
            }
            _ => {}
        }
        if started.elapsed() > Duration::from_secs(300) {
            return Err("the media was not ready in 300 s".to_owned());
        }
        tokio::time::sleep(poll).await;
    }
}

/// The baseline of P7: `vipsthumbnail` producing the three widths at quality 82, spawned like
/// the worker. Errors when libvips is not installed.
fn vips_run(file: &str, dir: &Path) -> Result<Duration, String> {
    let started = Instant::now();
    for width in [1080, 640, 320] {
        let out = dir.join(format!("out_{width}.jpg[Q=82]"));
        let status = std::process::Command::new("vipsthumbnail")
            .args([file, "-s", &width.to_string(), "-o", &out.to_string_lossy()])
            .stdout(Stdio::null())
            .status()
            .map_err(|e| {
                format!("vipsthumbnail is not available ({e}); the vips baseline needs libvips")
            })?;
        if !status.success() {
            return Err(format!("vipsthumbnail exited with {status}"));
        }
    }
    Ok(started.elapsed())
}

#[allow(clippy::too_many_arguments, reason = "the flags of the command")]
pub async fn media(
    env: &Env,
    kind: MediaKind,
    file: &str,
    runs: u64,
    baseline: Option<&str>,
    addr: &str,
    name: &str,
) -> Result<bool, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("reading {file}: {e}"))?;
    let (purpose, content_type, poll, id, label) = match kind {
        MediaKind::Image => (
            "post_image",
            "image/jpeg",
            Duration::from_millis(5),
            "p7-image",
            "P7 image processing",
        ),
        MediaKind::Video => (
            "post_video",
            "video/mp4",
            Duration::from_millis(100),
            "p8-video",
            "P8 upload to playable video",
        ),
    };
    let times = if baseline == Some("vips") {
        if kind != MediaKind::Image {
            return Err("--baseline vips is the baseline of P7, the image".to_owned());
        }
        let dir = std::env::temp_dir().join(format!("sn-bench-vips-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut times = Vec::new();
        for _ in 0..runs {
            times.push(vips_run(file, &dir)?);
        }
        let _ = std::fs::remove_dir_all(&dir);
        times
    } else if let Some(other) = baseline {
        return Err(format!("--baseline is vips, not {other:?}"));
    } else {
        let set = load_dataset(env, name)?;
        // 20 uploads each under the burst of deploy/bench.toml: spread the runs over users.
        if runs > set.tokens.len() as u64 * 20 {
            return Err("more runs than the upload rate limit allows from this dataset".to_owned());
        }
        let client = Client::new(addr, &origin_of(&env.common)).with_timeout(env.common.timeout);
        let mut times = Vec::new();
        for run in 0..runs {
            let token = &set
                .tokens
                .get(usize::try_from(run).unwrap_or(0) % set.tokens.len())
                .ok_or("the dataset has no users")?
                .token;
            times.push(
                one_run(&client, token, &bytes, purpose, content_type, poll)
                    .await
                    .map_err(|e| format!("run {run}: {e}"))?,
            );
        }
        times
    };
    let mut histogram = new_histogram();
    for t in &times {
        histogram.saturating_record(u64::try_from(t.as_micros()).unwrap_or(u64::MAX).max(1));
    }
    let mut sorted = times.clone();
    sorted.sort();
    let secs = |d: &Duration| d.as_secs_f64();
    let median = sorted.get(sorted.len() / 2).map_or(0.0, secs);
    let worst = sorted.last().map_or(0.0, secs);
    let what = if baseline.is_some() {
        "libvips vipsthumbnail, three widths at quality 82"
    } else {
        "complete to ready through the server"
    };
    let sentence = format!(
        "{label}{}: median {median:.3} s and worst {worst:.3} s over {} runs of {file} ({} bytes), {what}, at {addr}.",
        if baseline.is_some() { " baseline" } else { "" },
        times.len(),
        bytes.len()
    );
    let report = Report {
        id: env.common.id.clone().unwrap_or_else(|| {
            if baseline.is_some() {
                format!("{id}-vips")
            } else {
                id.to_owned()
            }
        }),
        argv: env.argv.clone(),
        sentence: sentence.clone(),
        body: json!({
            "scenario": "media", "file": file, "bytes": bytes.len(), "runs": times.len(), "baseline": baseline, "addr": addr,
            "seconds": times.iter().map(secs).collect::<Vec<_>>(), "median_s": median, "worst_s": worst,
            "measured": what,
            "not_measured": ["peak resident memory of the worker child", "CPU seconds per input second", "the resize step alone"],
        }),
        histogram: Some(histogram),
        failed_histogram: None,
        warmup: Duration::ZERO,
        duration: times.iter().sum(),
    };
    let dir = results::write_today(
        Path::new(&env.common.results_dir),
        &report,
        &results::machine_text(results::NO_DB, Some(Path::new("deploy/bench.toml"))),
    )?;
    println!("{sentence}\nresult: {}", dir.display());
    Ok(true)
}
