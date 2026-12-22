#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! PERFORMANCE P8, upload to playable video, ignored by default. Run in release, with FFmpeg and
//! ffprobe on PATH and the test database set:
//! `cargo test --release -p sn-media --test video_measure -- --ignored --nocapture --test-threads=1`
//!
//! The input is made here, because the fixture P8 names (`fixtures/video/30s_1080x1920.mp4`)
//! belongs to the benchmark tool: 30 s of FFmpeg's `testsrc2` at 1080 x 1920 and 30 frames per
//! second with temporal noise, H.264 High at CRF 23 (preset medium) and AAC at 128 kbit/s. The
//! pipeline is timed from `POST /uploads/{id}/complete` to the asset's state `ready` with one
//! video job at a time. The baseline is the argument list of `video::ffmpeg_args` for the same
//! input run by hand on the same machine; the pipeline's overhead is its time beyond that. One
//! more hand run with `-benchmark` gives FFmpeg's CPU seconds per input second.

mod common;

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::db::{Env, generous_limits};
use common::{media_config, scratch, worker_env_ready};
use sn_core::Id;

const RUNS: usize = 5;
const SECONDS: u32 = 30;

fn ffmpeg(args: &[std::ffi::OsString]) -> std::process::Output {
    let out = std::process::Command::new("ffmpeg")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
    args.iter().map(std::ffi::OsString::from).collect()
}

fn secs(d: Duration) -> String {
    format!("{:.2} s", d.as_secs_f64())
}

fn median(samples: &mut [Duration]) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release"]
async fn p8_upload_to_playable_video() {
    if sn_media::video::ffmpeg_or_skip("p8_upload_to_playable_video").is_none()
        || !worker_env_ready("p8_upload_to_playable_video")
    {
        return;
    }
    let Some(env) = Env::with(
        "p8_upload_to_playable_video",
        media_config(),
        generous_limits(),
    )
    .await
    else {
        return;
    };
    let version = ffmpeg(&os(&["-version"])).stdout;
    let version = String::from_utf8_lossy(&version);
    println!(
        "MEASURE P8 ffmpeg: {}",
        version.lines().next().unwrap_or("")
    );
    println!(
        "MEASURE P8 machine: {} logical cores, ffmpeg threads {}",
        std::thread::available_parallelism().unwrap(),
        4.min(std::thread::available_parallelism().unwrap().get())
    );

    let dir = scratch("p8");
    let input = dir.join("30s_1080x1920.mp4");
    let mut make = os(&[
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
    ]);
    make.push(format!("testsrc2=s=1080x1920:r=30:d={SECONDS},noise=alls=12:allf=t").into());
    make.extend(os(&["-f", "lavfi", "-i"]));
    make.push(format!("sine=frequency=440:sample_rate=48000:duration={SECONDS}").into());
    make.extend(os(&[
        "-c:v",
        "libx264",
        "-preset",
        "medium",
        "-crf",
        "23",
        "-profile:v",
        "high",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-shortest",
    ]));
    make.push(input.clone().into());
    ffmpeg(&make);
    let bytes = std::fs::read(&input).unwrap();
    println!(
        "MEASURE P8 input: {} bytes, {SECONDS} s, 1080x1920 H.264 High CRF 23 with AAC",
        bytes.len()
    );

    // The pipeline, one video job at a time.
    let user = env.user().await;
    let mut pipeline = Vec::new();
    let mut job_only = Vec::new();
    for run in 0..RUNS {
        let (status, body) = env
            .create(user, "post_video", bytes.len() as u64, "video/mp4")
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let upload = body["upload_id"].as_str().unwrap().to_owned();
        let (status, _, body) = env.put(user, &upload, 0, &bytes).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let began = Instant::now();
        let (status, body) = env.complete(user, &upload).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let media: Id = body["media"]["id"].as_str().unwrap().parse().unwrap();
        let job_began = Instant::now();
        let (_, outcome) = env.drive("media.process_video").await.unwrap();
        assert_eq!(outcome, Ok(()), "run {run}");
        assert_eq!(env.media_state(media).await, (2, None));
        let (elapsed, job) = (began.elapsed(), job_began.elapsed());
        println!(
            "MEASURE P8 run {run}: complete to ready {}, job {}",
            secs(elapsed),
            secs(job)
        );
        pipeline.push(elapsed);
        job_only.push(job);
    }

    // The baseline: the same argument list by hand, into a fresh job like folder each time.
    let cfg = media_config();
    let probe_dir = scratch("p8-probe");
    std::fs::create_dir_all(probe_dir.join("in")).unwrap();
    std::fs::create_dir_all(probe_dir.join("out")).unwrap();
    let probe_input = probe_dir.join("in").join("input");
    std::fs::copy(&input, &probe_input).unwrap();
    let probe = sn_media::video::probe(&cfg, &probe_input).await.unwrap();
    let ladder = sn_media::video::ladder(&probe);
    let threads =
        4.min(u32::try_from(std::thread::available_parallelism().unwrap().get()).unwrap());
    let mut baseline = Vec::new();
    for run in 0..=RUNS {
        let out = scratch("p8-baseline").join("out");
        for rung in &ladder {
            std::fs::create_dir_all(out.join(rung.name)).unwrap();
        }
        let mut args = sn_media::video::ffmpeg_args(&input, &out, &probe, &ladder, 60_000, threads);
        if run == RUNS {
            // One more run for FFmpeg's own CPU count; its time is not a sample.
            let at = args.iter().position(|a| a == "error").unwrap();
            args[at] = "info".into();
            args.insert(0, "-benchmark".into());
            let stderr = String::from_utf8_lossy(&ffmpeg(&args).stderr).into_owned();
            let line = stderr
                .lines()
                .find(|l| l.contains("bench: utime="))
                .unwrap_or("bench: missing")
                .to_owned();
            let field = |name: &str| -> f64 {
                line.split_whitespace()
                    .find_map(|w| w.strip_prefix(name))
                    .and_then(|v| v.trim_end_matches('s').parse().ok())
                    .unwrap_or(f64::NAN)
            };
            let cpu = field("utime=") + field("stime=");
            println!(
                "MEASURE P8 ffmpeg cpu: {line}; {:.2} CPU s per input s",
                cpu / f64::from(SECONDS)
            );
            break;
        }
        let began = Instant::now();
        ffmpeg(&args);
        let elapsed = began.elapsed();
        println!("MEASURE P8 baseline run {run}: {}", secs(elapsed));
        baseline.push(elapsed);
    }
    let (p, j, b) = (
        median(&mut pipeline),
        median(&mut job_only),
        median(&mut baseline),
    );
    let overhead = p.as_secs_f64() - b.as_secs_f64();
    println!(
        "MEASURE P8 median: complete to ready {}, job {}, baseline {}, overhead {} ({:.1} percent of the baseline), target 30 s",
        secs(p),
        secs(j),
        secs(b),
        format_args!("{overhead:.2} s"),
        100.0 * overhead / b.as_secs_f64()
    );
}
