#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The worst accepted image of every decode path, and the image worker child's peak memory on it
//! (DESIGN 4.9.3). Ignored by default: it makes pictures of up to 50 megapixels with FFmpeg (on
//! PATH) and takes about a quarter of an hour. Run in release:
//! `cargo test --release -p sn-media --test peak -- --ignored --nocapture`
//! `SN_PEAK_PATHS=png-rgb16,jpeg-444` limits the run to the named paths.
//!
//! For each path and each shape (square, 1:8, 8:1) a binary search on the pixel count finds the
//! largest picture the worker accepts, under the server's request (50 megapixels, 30 MiB, widths
//! 1080, 640 and 320, a 512 MiB limit); the child then serves it three times and the largest peak
//! is kept: private commit on Windows, `VmPeak` (address space, what `RLIMIT_AS` counts) on Linux.
//! The test fails when any peak passes 80 percent of the limit.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{image_request, scratch};
use sn_media::worker::{FailCode, WorkerResponse};

const LIMIT: u64 = 512 << 20;
const MAX_PIXELS: u64 = 50_000_000;
const LOWEST_PIXELS: u64 = 1_000_000;
const SEARCH_STEPS: u32 = 7;
const RUNS: u32 = 3;

/// How a path's picture is made: FFmpeg arguments after the input, the file extension, the
/// largest side the format allows, and whether the picture is re-encoded as a grey JPEG (FFmpeg
/// writes no single component JPEG).
struct Kind {
    name: &'static str,
    args: &'static [&'static str],
    ext: &'static str,
    max_side: u32,
    grey_jpeg: bool,
}

const fn png(name: &'static str, args: &'static [&'static str]) -> Kind {
    Kind {
        name,
        args,
        ext: "png",
        max_side: u32::MAX,
        grey_jpeg: false,
    }
}

const fn lossy(
    name: &'static str,
    args: &'static [&'static str],
    ext: &'static str,
    max_side: u32,
) -> Kind {
    Kind {
        name,
        args,
        ext,
        max_side,
        grey_jpeg: false,
    }
}

const PATHS: &[Kind] = &[
    png("png-gray8", &["-c:v", "png", "-pix_fmt", "gray"]),
    png("png-gray16", &["-c:v", "png", "-pix_fmt", "gray16be"]),
    png("png-graya8", &["-c:v", "png", "-pix_fmt", "ya8"]),
    png("png-graya16", &["-c:v", "png", "-pix_fmt", "ya16be"]),
    png("png-rgb8", &["-c:v", "png", "-pix_fmt", "rgb24"]),
    png("png-rgb16", &["-c:v", "png", "-pix_fmt", "rgb48be"]),
    png("png-rgba8", &["-c:v", "png", "-pix_fmt", "rgba"]),
    png("png-rgba16", &["-c:v", "png", "-pix_fmt", "rgba64be"]),
    png("png-palette", &["-c:v", "png", "-pix_fmt", "pal8"]),
    png(
        "png-interlaced-rgb8",
        &["-c:v", "png", "-pix_fmt", "rgb24", "-flags", "+ildct"],
    ),
    png(
        "png-interlaced-rgba16",
        &["-c:v", "png", "-pix_fmt", "rgba64be", "-flags", "+ildct"],
    ),
    png(
        "apng-rgba8",
        &[
            "-frames:v",
            "2",
            "-c:v",
            "apng",
            "-pix_fmt",
            "rgba",
            "-f",
            "apng",
        ],
    ),
    lossy(
        "jpeg-420",
        &[
            "-vf",
            "noise=alls=20:allf=t",
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-pix_fmt",
            "yuvj420p",
        ],
        "jpg",
        65_535,
    ),
    lossy(
        "jpeg-444",
        &[
            "-vf",
            "noise=alls=20:allf=t",
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-pix_fmt",
            "yuvj444p",
        ],
        "jpg",
        65_535,
    ),
    Kind {
        name: "jpeg-gray",
        args: &["-c:v", "png", "-pix_fmt", "gray"],
        ext: "png",
        max_side: 65_535,
        grey_jpeg: true,
    },
    lossy(
        "webp-lossy",
        &[
            "-vf",
            "noise=alls=20:allf=t",
            "-c:v",
            "libwebp",
            "-pix_fmt",
            "yuv420p",
            "-quality",
            "90",
        ],
        "webp",
        16_383,
    ),
    lossy(
        "webp-lossless",
        &["-c:v", "libwebp", "-lossless", "1", "-pix_fmt", "bgra"],
        "webp",
        16_383,
    ),
];

/// Width over height of the three shapes.
const SHAPES: [(&str, f64); 3] = [("1:1", 1.0), ("1:8", 0.125), ("8:1", 8.0)];

fn dims(pixels: u64, ratio: f64, max_side: u32) -> (u32, u32) {
    let w = ((pixels as f64 * ratio).sqrt().floor() as u32).clamp(1, max_side);
    let h = ((pixels / u64::from(w)) as u32).clamp(1, max_side);
    (w, h)
}

/// Makes the picture of `path` at `w` x `h` in `dir` and returns its path.
fn make(dir: &Path, path: &Kind, (w, h): (u32, u32)) -> PathBuf {
    let made = dir.join(format!("{}-{w}x{h}.{}", path.name, path.ext));
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=s={w}x{h}:r=2"))
        .args(if path.args.contains(&"-frames:v") {
            &[][..]
        } else {
            &["-frames:v", "1"][..]
        })
        .args(path.args)
        .arg(&made)
        .status()
        .expect("ffmpeg on PATH");
    assert!(
        status.success(),
        "ffmpeg failed for {} at {w}x{h}",
        path.name
    );
    if !path.grey_jpeg {
        return made;
    }
    // FFmpeg may round a side to an even number; the grey picture keeps its real size.
    let grey = image::open(&made).unwrap().into_luma8();
    let (w, h) = grey.dimensions();
    let jpeg = dir.join(format!("{}-{w}x{h}.jpg", path.name));
    let file = std::io::BufWriter::new(std::fs::File::create(&jpeg).unwrap());
    image::codecs::jpeg::JpegEncoder::new_with_quality(file, 90)
        .encode(grey.as_raw(), w, h, image::ExtendedColorType::L8)
        .unwrap();
    std::fs::remove_file(&made).unwrap();
    jpeg
}

/// The server's request for `input`, as the JSON the child reads.
fn request(input: &Path) -> String {
    let job = input.parent().unwrap().join("job");
    let _ = std::fs::remove_dir_all(&job);
    std::fs::create_dir_all(job.join("in")).unwrap();
    std::fs::create_dir_all(job.join("out")).unwrap();
    let copy = job.join("in").join("input");
    std::fs::copy(input, &copy).unwrap();
    let req = image_request(&copy, &job.join("out"));
    assert_eq!(req.max_memory_bytes, LIMIT);
    assert_eq!(req.max_pixels, MAX_PIXELS);
    serde_json::to_string(&req).unwrap()
}

fn worker() -> &'static str {
    env!("CARGO_BIN_EXE_media-worker-test")
}

/// Serves the request once in the harness worker, unconfined, and returns its reply.
fn serve(request: &str) -> WorkerResponse {
    let mut child = Command::new(worker())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("reply {e}: {}", String::from_utf8_lossy(&out.stdout)))
}

/// True when the worker accepts the picture; a refusal from the header or of the input size is
/// false; any other failure fails the test.
fn accepted(request: &str) -> bool {
    match serve(request) {
        WorkerResponse::Ok { .. } => true,
        WorkerResponse::Err {
            code: FailCode::TooManyPixels | FailCode::TooLarge,
            ..
        } => false,
        WorkerResponse::Err { code, detail } => panic!("{code:?}: {detail}"),
    }
}

/// The child's peak over `RUNS` runs: private commit on Windows, read by `GetProcessMemoryInfo`
/// from PowerShell, since the workspace forbids the unsafe code a direct call would need.
#[cfg(windows)]
fn peak(request: &str, dir: &Path) -> u64 {
    const SCRIPT: &str = r#"param([string]$Exe, [string]$Req, [int]$Runs)
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class PeakCommit {
  [StructLayout(LayoutKind.Sequential)]
  public struct PMC { public uint cb; public uint PageFaultCount; public UIntPtr PeakWorkingSetSize; public UIntPtr WorkingSetSize;
    public UIntPtr QuotaPeakPagedPoolUsage; public UIntPtr QuotaPagedPoolUsage; public UIntPtr QuotaPeakNonPagedPoolUsage;
    public UIntPtr QuotaNonPagedPoolUsage; public UIntPtr PagefileUsage; public UIntPtr PeakPagefileUsage; }
  [DllImport("psapi.dll", SetLastError=true)] public static extern bool GetProcessMemoryInfo(IntPtr h, out PMC c, uint size);
  public static ulong Peak(IntPtr h) { PMC c; c.cb = (uint)Marshal.SizeOf(typeof(PMC)); GetProcessMemoryInfo(h, out c, c.cb); return (ulong)c.PeakPagefileUsage; }
}
"@
$body = Get-Content -Raw $Req
$max = 0
for ($i = 0; $i -lt $Runs; $i++) {
  $psi = New-Object Diagnostics.ProcessStartInfo $Exe
  $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.UseShellExecute = $false
  $p = [Diagnostics.Process]::Start($psi)
  $p.StandardInput.Write($body); $p.StandardInput.Close()
  $reply = $p.StandardOutput.ReadToEnd()
  $p.WaitForExit()
  if (-not $reply.StartsWith('{"t":"ok"')) { Write-Output "reply $reply"; exit 1 }
  $m = [PeakCommit]::Peak($p.Handle)
  if ($m -gt $max) { $max = $m }
  $p.Dispose()
}
Write-Output "peak $max"
"#;
    let script = dir.join("peak.ps1");
    let req = dir.join("request.json");
    std::fs::write(&script, SCRIPT).unwrap();
    std::fs::write(&req, request).unwrap();
    let out = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-Exe")
        .arg(worker())
        .arg("-Req")
        .arg(&req)
        .arg("-Runs")
        .arg(RUNS.to_string())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("peak "))
        .unwrap_or_else(|| panic!("no peak: {text} {}", String::from_utf8_lossy(&out.stderr)))
        .trim()
        .parse()
        .unwrap()
}

/// The child's peak over `RUNS` runs: `VmPeak`, read from `/proc` until the child exits (it only
/// grows, so the last reading before the exit is the peak).
#[cfg(target_os = "linux")]
fn peak(request: &str, _dir: &Path) -> u64 {
    let mut max = 0;
    for _ in 0..RUNS {
        let mut child = Command::new(worker())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.as_bytes())
            .unwrap();
        let status = format!("/proc/{}/status", child.id());
        let mut last = 0;
        while child.try_wait().unwrap().is_none() {
            if let Some(kb) = std::fs::read_to_string(&status).ok().and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("VmPeak:"))
                    .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            }) {
                last = kb * 1024;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        max = max.max(last);
    }
    max
}

/// The largest accepted pixel count of one path and shape, searched on a log scale between
/// `LOWEST_PIXELS` (assumed accepted, and checked) and the cap.
fn worst(dir: &Path, path: &Kind, ratio: f64) -> Option<((u32, u32), PathBuf)> {
    let try_at = |pixels: u64| {
        let d = dims(pixels, ratio, path.max_side);
        let file = make(dir, path, d);
        let ok = accepted(&request(&file));
        (d, file, ok)
    };
    let (d, file, ok) = try_at(MAX_PIXELS);
    if ok {
        return Some((d, file));
    }
    std::fs::remove_file(&file).unwrap();
    let (mut lo, mut hi) = (LOWEST_PIXELS as f64, MAX_PIXELS as f64);
    let (d, file, ok) = try_at(LOWEST_PIXELS);
    if !ok {
        return None;
    }
    let mut best = (d, file);
    for _ in 0..SEARCH_STEPS {
        let mid = (lo * hi).sqrt();
        let (d, file, ok) = try_at(mid as u64);
        if ok {
            lo = mid;
            std::fs::remove_file(&best.1).unwrap();
            best = (d, file);
        } else {
            hi = mid;
            std::fs::remove_file(&file).unwrap();
        }
    }
    Some(best)
}

#[test]
#[ignore = "generates pictures of up to 50 megapixels and takes minutes; run in release"]
fn worst_accepted_image_per_path_peaks_within_the_budget() {
    let only = std::env::var("SN_PEAK_PATHS").ok();
    let wanted = |name: &str| {
        only.as_deref()
            .is_none_or(|o| o.split(',').any(|n| n == name))
    };
    let mut over = Vec::new();
    println!(
        "| path | shape | accepted at | megapixels | input bytes | peak MiB | share of 512 MiB |"
    );
    println!("|---|---|---|---|---|---|---|");
    for path in PATHS.iter().filter(|p| wanted(p.name)) {
        for (shape, ratio) in SHAPES {
            let dir = scratch(&format!("peak-{}", path.name));
            let Some(((w, h), file)) = worst(&dir, path, ratio) else {
                println!(
                    "| {} | {shape} | refused at {LOWEST_PIXELS} pixels | | | | |",
                    path.name
                );
                over.push(format!("{} {shape}: refused at the lowest size", path.name));
                continue;
            };
            let input = std::fs::metadata(&file).unwrap().len();
            // The size FFmpeg really wrote, which may round a side to an even number.
            let (w, h) = image::image_dimensions(&file).unwrap_or((w, h));
            let request = request(&file);
            let bytes = peak(&request, &dir);
            let share = bytes as f64 * 100.0 / LIMIT as f64;
            println!(
                "| {} | {shape} | {w}x{h} | {:.1} | {input} | {:.1} | {share:.0} percent |",
                path.name,
                f64::from(w) * f64::from(h) / 1e6,
                bytes as f64 / f64::from(1 << 20),
            );
            if bytes > LIMIT / 100 * 80 {
                over.push(format!("{} {shape} {w}x{h}: {share:.0} percent", path.name));
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    assert!(over.is_empty(), "over 80 percent of the limit: {over:?}");
}
