#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Measurements, ignored by default. Run in release:
//! `cargo test --release -p sn-media --test bench -- --ignored --nocapture --test-threads=1`

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{
    image_fixture, image_request, job_with_input, media_config, photo_pixels, scratch,
    worker_env_ready,
};
use image::ImageEncoder;
use sn_media::worker::{ImageRequest, process_image, run_image};

const RUNS: usize = 20;

fn p50(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

/// Writes the 12 megapixel JPEG and PNG into a scratch directory and returns their paths.
fn twelve_megapixel_files(dir: &Path) -> (PathBuf, PathBuf) {
    let pixels = photo_pixels();
    let jpeg = dir.join("12mp.jpg");
    let png = dir.join("12mp.png");
    let file = std::io::BufWriter::new(std::fs::File::create(&jpeg).unwrap());
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 90)
        .write_image(&pixels, 4000, 3000, image::ExtendedColorType::Rgb8)
        .unwrap();
    let file = std::io::BufWriter::new(std::fs::File::create(&png).unwrap());
    image::codecs::png::PngEncoder::new(file)
        .write_image(&pixels, 4000, 3000, image::ExtendedColorType::Rgb8)
        .unwrap();
    (jpeg, png)
}

fn time_process(req: &ImageRequest) -> Duration {
    p50((0..RUNS)
        .map(|_| {
            let started = Instant::now();
            process_image(req).unwrap();
            started.elapsed()
        })
        .collect())
}

#[test]
#[ignore = "a measurement"]
fn bench_image_12mp() {
    let dir = scratch("bench-12mp");
    let (jpeg, png) = twelve_megapixel_files(&dir);
    println!("12 megapixel files in {}", dir.display());
    for source in [&jpeg, &png] {
        let size = std::fs::metadata(source).unwrap().len();
        let (input, out) = job_with_input("bench-input", source);
        let bytes = std::fs::read(&input).unwrap();
        let decode = p50((0..RUNS)
            .map(|_| {
                let started = Instant::now();
                std::hint::black_box(image::load_from_memory(&bytes).unwrap());
                started.elapsed()
            })
            .collect());
        let mut req = image_request(&input, &out);
        let all = time_process(&req);
        println!(
            "{} ({size} bytes): decode alone p50 {}, widths 1080+640+320 p50 {}",
            source.display(),
            ms(decode),
            ms(all)
        );
        for width in [1080, 640, 320] {
            req.widths = vec![width];
            println!(
                "  width {width} alone (decode, resize, encode, thumbhash) p50 {}",
                ms(time_process(&req))
            );
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn bench_worker_round_trip() {
    if !worker_env_ready("bench_worker_round_trip") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cfg = media_config();
    let (input, out) = job_with_input("bench-rt", &image_fixture("small.png"));
    let req = image_request(&input, &out);
    let in_process = time_process(&req);
    let spawned = p50((0..RUNS)
        .map(|_| {
            let started = Instant::now();
            rt.block_on(run_image(&cfg, &req)).unwrap();
            started.elapsed()
        })
        .collect());
    println!(
        "small.png: in process p50 {}, through the worker p50 {}, spawn and protocol overhead {}",
        ms(in_process),
        ms(spawned),
        ms(spawned.saturating_sub(in_process))
    );
}

#[test]
#[ignore = "a measurement"]
fn bench_transcode_10s_1080p() {
    if !worker_env_ready("bench_transcode_10s_1080p") {
        return;
    }
    let Some((ffmpeg, ffprobe)) =
        sn_media::video::ffmpeg_or_skip("bench::bench_transcode_10s_1080p")
    else {
        return;
    };
    let dir = scratch("bench-video");
    let clip = dir.join("clip.mp4");
    let status = std::process::Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1080x1920:r=30:d=10",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=10",
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            "20",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(status.success());
    let mut cfg = media_config();
    cfg.ffmpeg = ffmpeg;
    cfg.ffprobe = ffprobe;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut samples = Vec::new();
    for run in 0..3 {
        let (input, out) = job_with_input("bench-transcode", &clip);
        let probe = rt.block_on(sn_media::video::probe(&cfg, &input)).unwrap();
        let rungs = sn_media::video::ladder(&probe);
        let started = Instant::now();
        rt.block_on(sn_media::video::transcode(
            &cfg, &input, &out, &probe, &rungs,
        ))
        .unwrap();
        let took = started.elapsed();
        println!(
            "run {run}: {} rungs, {} (real time factor {:.2})",
            rungs.len(),
            ms(took),
            took.as_secs_f64() / 10.0
        );
        samples.push(took);
    }
    let median = p50(samples);
    println!(
        "10 s 1080x1920 to the ladder, p50 of 3: {} (real time factor {:.2})",
        ms(median),
        median.as_secs_f64() / 10.0
    );
}

/// Writes the largest images each accepted format may have under the worker's memory budget
/// (DESIGN 4.9.3) into a scratch folder and prints it: a 5900 x 5900 RGBA PNG at 16 bits, a
/// 50 megapixel baseline JPEG and a 7000 x 7000 lossless RGBA WebP, each near the edge of the budget. Each is checked to pass the
/// budget; their peak memory in the worker is measured outside the test (the report says how).
#[test]
#[ignore = "a measurement"]
fn bench_worst_legal_images() {
    let dir = scratch("bench-worst");
    let side = 5900u32;
    let mut seed: u32 = 7;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 29) as u8
    };
    let rgba16: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let v = ((i % side) * 65535 / side) as u16;
            let mut px = Vec::with_capacity(8);
            for c in [v, 65535 - v, 30000, 50000] {
                px.extend(c.to_be_bytes());
            }
            px
        })
        .collect();
    let png = dir.join("worst16.png");
    image::codecs::png::PngEncoder::new(std::io::BufWriter::new(
        std::fs::File::create(&png).unwrap(),
    ))
    .write_image(&rgba16, side, side, image::ExtendedColorType::Rgba16)
    .unwrap();
    drop(rgba16);
    let (jw, jh) = (8660u32, 5773u32);
    let rgb: Vec<u8> = (0..jw * jh)
        .flat_map(|i| [((i % jw) * 255 / jw) as u8, noise(), 128])
        .collect();
    let jpeg = dir.join("worst50mp.jpg");
    image::codecs::jpeg::JpegEncoder::new_with_quality(
        std::io::BufWriter::new(std::fs::File::create(&jpeg).unwrap()),
        90,
    )
    .write_image(&rgb, jw, jh, image::ExtendedColorType::Rgb8)
    .unwrap();
    drop(rgb);
    let side = 7000u32;
    let rgba: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            [
                ((i % side) * 255 / side) as u8,
                ((i / side) * 255 / side) as u8,
                128,
                200,
            ]
        })
        .collect();
    let webp = dir.join("worst.webp");
    image::codecs::webp::WebPEncoder::new_lossless(std::io::BufWriter::new(
        std::fs::File::create(&webp).unwrap(),
    ))
    .write_image(&rgba, side, side, image::ExtendedColorType::Rgba8)
    .unwrap();
    drop(rgba);
    for file in [&png, &jpeg, &webp] {
        let (input, out) = job_with_input("worst", file);
        let started = Instant::now();
        let result = process_image(&image_request(&input, &out));
        println!(
            "{} ({} bytes): {:?} in {}",
            file.display(),
            std::fs::metadata(file).unwrap().len(),
            result.as_ref().map(|r| (r.width, r.height)),
            ms(started.elapsed())
        );
        assert!(result.is_ok());
    }
    println!("worst legal images in {}", dir.display());
}
