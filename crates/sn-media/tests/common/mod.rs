//! Helpers shared by the sn-media integration tests: fixture paths, scratch directories, the
//! media configuration of the tests and the environment that names the harness worker.

#![allow(
    dead_code,
    reason = "each test file uses a different subset of these helpers"
)]

pub mod db;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sn_core::MediaConfig;

/// The repository root, two levels above this crate.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

pub fn image_fixture(name: &str) -> PathBuf {
    repo_root().join("fixtures").join("images").join(name)
}

pub fn video_fixture(name: &str) -> PathBuf {
    repo_root().join("fixtures").join("video").join(name)
}

/// A fresh, empty directory under Cargo's scratch directory for integration tests.
pub fn scratch(label: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-media")
        .join(format!("{label}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A job directory laid out like `work/{job_id}` (DESIGN 4.6): `in/` holding a copy of the
/// fixture under the server chosen name `input`, and an empty `out/`.
pub fn job_with_input(label: &str, fixture: &Path) -> (PathBuf, PathBuf) {
    let job = scratch(label);
    let input_dir = job.join("in");
    let out = job.join("out");
    std::fs::create_dir_all(&input_dir).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let input = input_dir.join("input");
    std::fs::copy(fixture, &input).unwrap();
    (input, out)
}

/// The media section of `deploy/dev.toml`, with ffmpeg and ffprobe from PATH.
pub fn media_config() -> MediaConfig {
    MediaConfig {
        video_enabled: true,
        ffmpeg: PathBuf::from("ffmpeg"),
        ffprobe: PathBuf::from("ffprobe"),
        max_image_bytes: 31_457_280,
        max_video_bytes: 536_870_912,
        max_attachment_bytes: 104_857_600,
        max_archive_bytes: 1_073_741_824,
        max_video_duration_ms: 60_000,
        max_image_pixels: 50_000_000,
        image_widths: vec![1080, 640, 320],
        jpeg_quality: 82,
        image_workers: 4,
        video_workers: 2,
        worker_memory_limit_bytes: 536_870_912,
        worker_cpu_seconds: 20,
        av1_enabled: false,
        quota_daily_bytes: 2_147_483_648,
        quota_total_bytes: 21_474_836_480,
        max_open_media_per_user: 10,
        max_open_uploads_per_user: 20,
        upload_idle_timeout_ms: 30_000,
        upload_idle_expiry_minutes: 60,
        max_running_media_jobs_per_user: 2,
        allow_weak_sandbox: true,
        min_free_disk_percent: 5,
    }
}

/// True when this process may call `worker::run_image`, which reads `SN_MEDIA_WORKER_BIN` (the
/// tests' configuration allows the weak sandbox, so the variable is honoured).
///
/// Edition 2024 makes `std::env::set_var` unsafe and the workspace forbids unsafe code, so a test
/// cannot set the variable for itself. When it is unset, this runs the named test again in a
/// child copy of the test binary whose environment names the harness worker, asserts that the
/// child passed, and returns false so the caller returns at once.
pub fn worker_env_ready(test_name: &str) -> bool {
    worker_env_ready_with(test_name, &[])
}

/// `worker_env_ready`, with more variables set in the child copy of the test binary.
pub fn worker_env_ready_with(test_name: &str, extra: &[(&str, &str)]) -> bool {
    if std::env::var_os("SN_MEDIA_WORKER_BIN").is_some() {
        if sn_media::sandbox::level(true) == sn_media::sandbox::SandboxLevel::Weak {
            println!("SANDBOX WEAK: development only");
        }
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            test_name,
            "--exact",
            "--nocapture",
            "--include-ignored",
            "--test-threads=1",
        ])
        .env(
            "SN_MEDIA_WORKER_BIN",
            env!("CARGO_BIN_EXE_media-worker-test"),
        )
        .envs(extra.iter().copied())
        .status()
        .unwrap();
    assert!(
        status.success(),
        "{test_name} failed in the worker environment: {status}"
    );
    false
}

/// The image request of the server for one job (DESIGN 4.9.3).
pub fn image_request(input: &Path, out: &Path) -> sn_media::worker::ImageRequest {
    let cfg = media_config();
    sn_media::worker::ImageRequest {
        input: input.to_path_buf(),
        out_dir: out.to_path_buf(),
        max_pixels: cfg.max_image_pixels,
        max_input_bytes: cfg.max_image_bytes,
        widths: cfg.image_widths.clone(),
        jpeg_quality: cfg.jpeg_quality,
        max_memory_bytes: cfg.worker_memory_limit_bytes,
    }
}

/// The JPEG markers of a file, in order, up to its first start of scan.
pub fn jpeg_markers(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    assert_eq!(&bytes[..2], &[0xFF, 0xD8], "not a JPEG");
    let mut markers = Vec::new();
    let mut pos = 2;
    while pos + 4 <= bytes.len() {
        assert_eq!(
            bytes[pos], 0xFF,
            "segment does not start with 0xFF at {pos}"
        );
        let marker = bytes[pos + 1];
        let length = usize::from(u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]));
        markers.push((marker, bytes[pos + 4..pos + 2 + length].to_vec()));
        if marker == 0xDA {
            break;
        }
        pos += 2 + length;
    }
    markers
}

/// A 4000 x 3000 picture with gradients and pseudo random grain, so it compresses like a photo.
pub fn photo_pixels() -> Vec<u8> {
    let (w, h) = (4000u32, 3000u32);
    let mut seed: u32 = 0x1234_5678;
    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = (seed >> 29) as u8;
            pixels.push(((x * 255 / w) as u8).wrapping_add(grain));
            pixels.push(((y * 255 / h) as u8).wrapping_add(grain));
            pixels.push((((x + y) * 127 / (w + h)) as u8).wrapping_add(grain));
        }
    }
    pixels
}
