#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The worker protocol and the parent side of `worker::run_image`, through the harness binary
//! `media-worker-test` (DESIGN 4.2.6, 4.9.3; THREAT-MODEL T14, T17).

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{
    image_fixture, image_request, job_with_input, media_config, scratch, worker_env_ready,
};
use proptest::prelude::*;
use sn_media::worker::{FailCode, ImageRequest, WorkerResponse, child_main, run_image};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A request whose input file name selects a behaviour of the harness binary.
fn harness_request(mode: &str) -> ImageRequest {
    let job = scratch(mode);
    std::fs::create_dir_all(job.join("in")).unwrap();
    std::fs::create_dir_all(job.join("out")).unwrap();
    image_request(
        &job.join("in").join(format!("test-mode-{mode}")),
        &job.join("out"),
    )
}

fn run_child_main(input: &[u8]) -> (i32, Vec<u8>) {
    let mut out = Vec::new();
    let code = child_main(input, &mut out);
    (code, out)
}

fn reply(out: &[u8]) -> WorkerResponse {
    assert_eq!(
        out.iter().filter(|b| **b == b'\n').count(),
        1,
        "one reply line"
    );
    assert_eq!(out.last(), Some(&b'\n'));
    serde_json::from_slice(out).unwrap()
}

fn valid_request_bytes(label: &str) -> (Vec<u8>, PathBuf) {
    let (input, out) = job_with_input(label, &image_fixture("landscape.jpg"));
    (
        serde_json::to_vec(&image_request(&input, &out)).unwrap(),
        out,
    )
}

#[test]
fn child_main_protocol() {
    let (request, out) = valid_request_bytes("protocol");
    let (code, stdout) = run_child_main(&request);
    assert_eq!(code, 0);
    match reply(&stdout) {
        WorkerResponse::Ok { result } => {
            assert_eq!(result.outputs.len(), 3);
            for o in &result.outputs {
                assert!(out.join(&o.file).is_file());
            }
        }
        other => panic!("expected ok, got {other:?}"),
    }

    // A processing failure is a reply, with exit code 1.
    let (input, out) = job_with_input("protocol-gif", &image_fixture("tiny.gif"));
    let (code, stdout) = run_child_main(&serde_json::to_vec(&image_request(&input, &out)).unwrap());
    assert_eq!(code, 1);
    assert!(matches!(
        reply(&stdout),
        WorkerResponse::Err {
            code: FailCode::UnsupportedFormat,
            ..
        }
    ));

    // Malformed, truncated, wrongly typed and oversized requests: an internal error reply, exit 2.
    let mut oversized = request.clone();
    oversized.pop();
    oversized.extend(std::iter::repeat_n(b' ', 70 * 1024));
    oversized.push(b'}');
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("not json", b"hello".to_vec()),
        ("truncated", request[..request.len() / 2].to_vec()),
        ("wrong type", br#"{"input":1,"out_dir":"o","max_pixels":1,"max_input_bytes":1,"widths":[1],"jpeg_quality":1}"#.to_vec()),
        ("missing field", br#"{"input":"i"}"#.to_vec()),
        ("oversized", oversized),
    ];
    for (name, bytes) in cases {
        let (code, stdout) = run_child_main(&bytes);
        assert_eq!(code, 2, "{name}");
        match reply(&stdout) {
            WorkerResponse::Err {
                code: FailCode::Internal,
                detail,
            } => {
                assert!(detail.len() < 512, "{name}: the detail is bounded");
            }
            other => panic!("{name}: expected an internal error, got {other:?}"),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Any bytes on stdin give exactly one reply line and an exit code, never a panic.
    #[test]
    fn child_main_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let (code, stdout) = run_child_main(&bytes);
        prop_assert!(matches!(code, 0..=2));
        prop_assert_eq!(stdout.iter().filter(|b| **b == b'\n').count(), 1);
        prop_assert!(serde_json::from_slice::<WorkerResponse>(&stdout).is_ok());
    }

    /// A request cut anywhere is refused, never processed and never a panic.
    #[test]
    fn child_main_refuses_every_prefix(cut in 0usize..400) {
        let request = br#"{"input":"in/input","out_dir":"out","max_pixels":50000000,"max_input_bytes":31457280,"widths":[1080,640,320],"jpeg_quality":82}"#;
        let cut = cut.min(request.len() - 1);
        let (code, stdout) = run_child_main(&request[..cut]);
        prop_assert_eq!(code, 2);
        let refused = matches!(serde_json::from_slice::<WorkerResponse>(&stdout), Ok(WorkerResponse::Err { code: FailCode::Internal, .. }));
        prop_assert!(refused);
    }
}

#[test]
fn run_image_round_trip() {
    if !worker_env_ready("run_image_round_trip") {
        return;
    }
    let (input, out) = job_with_input("round-trip", &image_fixture("landscape.jpg"));
    let result = runtime()
        .block_on(run_image(&media_config(), &image_request(&input, &out)))
        .unwrap();
    assert_eq!(result.outputs.len(), 3);
    assert!(!result.thumbhash.is_empty());
}

/// Every output the parent accepts satisfies the blob store's source contract (DESIGN 4.6): a
/// regular file with one name, directly inside the job's `out` directory, writable by the server.
/// A reply naming `../x` or an absolute path is refused (THREAT-MODEL T17).
#[test]
fn worker_output_paths() {
    if !worker_env_ready("worker_output_paths") {
        return;
    }
    let rt = runtime();
    let cfg = media_config();
    let (input, out) = job_with_input("paths", &image_fixture("landscape.jpg"));
    let result = rt
        .block_on(run_image(&cfg, &image_request(&input, &out)))
        .unwrap();
    for o in &result.outputs {
        let path = out.join(&o.file);
        assert_eq!(Path::new(&o.file).components().count(), 1);
        assert_eq!(path.parent().unwrap(), out);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert!(!meta.permissions().readonly());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(meta.nlink(), 1);
        }
    }

    for mode in ["escape", "absolute", "wrong-size", "unrequested"] {
        let req = harness_request(mode);
        let (code, detail) = rt.block_on(run_image(&cfg, &req)).unwrap_err();
        assert_eq!(code, FailCode::Internal, "{mode}: {detail}");
        assert!(detail.contains("reply"), "{mode}: {detail}");
    }
    assert!(!out.parent().unwrap().join("escape.jpg").exists());
}

/// A child that never answers is killed at the 30 second wall timeout and reported as `timeout`.
#[test]
fn hung_child_killed_at_timeout() {
    if !worker_env_ready("hung_child_killed_at_timeout") {
        return;
    }
    let started = Instant::now();
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &harness_request("hang")))
        .unwrap_err();
    let elapsed = started.elapsed();
    assert_eq!(code, FailCode::Timeout, "{detail}");
    assert!(
        elapsed >= Duration::from_secs(30) && elapsed < Duration::from_secs(40),
        "{elapsed:?}"
    );
}

/// A child that writes 64 MiB to stdout is cut off at the reply limit and killed.
#[test]
fn reply_flood_does_not_exhaust_parent() {
    if !worker_env_ready("reply_flood_does_not_exhaust_parent") {
        return;
    }
    let started = Instant::now();
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &harness_request("stdout-flood")))
        .unwrap_err();
    assert_eq!(code, FailCode::Internal);
    assert!(detail.contains("exceeds"), "{detail}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A child that prints 16 MiB to stderr before its reply is drained without keeping it: the
/// parent keeps a bounded head and still reads the reply.
#[test]
fn stderr_flood_does_not_exhaust_parent() {
    if !worker_env_ready("stderr_flood_does_not_exhaust_parent") {
        return;
    }
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &harness_request("stderr-flood")))
        .unwrap_err();
    assert_eq!(code, FailCode::Internal, "{detail}");
    assert!(
        detail.contains("read input"),
        "the child's own reply came through: {detail}"
    );
    assert!(detail.len() < 8 * 1024);
}

/// Without the explicit development setting, a weak sandbox processes nothing (DESIGN 4.9.5).
#[test]
fn weak_sandbox_refused_unless_allowed() {
    if !worker_env_ready("weak_sandbox_refused_unless_allowed") {
        return;
    }
    let mut cfg = media_config();
    cfg.allow_weak_sandbox = false;
    let (input, out) = job_with_input("weak", &image_fixture("landscape.jpg"));
    let result = runtime().block_on(run_image(&cfg, &image_request(&input, &out)));
    if sn_media::sandbox::level(true) == sn_media::sandbox::SandboxLevel::Weak {
        let (code, detail) = result.unwrap_err();
        assert_eq!(code, FailCode::Internal);
        assert!(detail.contains("weak"), "{detail}");
        assert_eq!(
            std::fs::read_dir(&out).unwrap().count(),
            0,
            "nothing was spawned"
        );
    } else {
        // A strict config does not run the harness (`SN_MEDIA_WORKER_BIN` is honoured with the weak
        // sandbox allowed, or in the crate's unit tests, not here), so the job itself may fail;
        // what a full sandbox must never do is refuse it as weak.
        if let Err((_, detail)) = result {
            assert!(!detail.contains("weak"), "{detail}");
        }
    }
}

/// M5: a child that writes 1000 files into `out` is killed by the parent's quota watch with
/// `too_large`, long before its own exit.
#[test]
fn output_quota_kills_the_child() {
    if !worker_env_ready("output_quota_kills_the_child") {
        return;
    }
    let started = Instant::now();
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &harness_request("many-files")))
        .unwrap_err();
    assert_eq!(code, FailCode::TooLarge, "{detail}");
    assert!(detail.contains("output quota"), "{detail}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Request paths must be the input inside `work/<job>/in` and `out_dir` as `work/<job>/out`,
/// absolute and normal; anything else is refused before a child is spawned.
#[test]
fn request_paths_outside_one_job_refused() {
    let req = harness_request("paths");
    let mut escape = req.out_dir.clone().into_os_string();
    escape.push("/../../escape");
    let escaped = ImageRequest {
        out_dir: PathBuf::from(escape),
        ..harness_request("paths2")
    };
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &escaped))
        .unwrap_err();
    assert_eq!(code, FailCode::Internal);
    assert!(detail.contains("not a normal path"), "{detail}");
    let other = harness_request("other");
    let mixed = ImageRequest {
        out_dir: other.out_dir,
        ..req
    };
    let (_, detail) = runtime()
        .block_on(run_image(&media_config(), &mixed))
        .unwrap_err();
    assert!(
        detail.contains("are not work/<job>/in/<file> and work/<job>/out"),
        "{detail}"
    );
}

/// N2: the quota fails closed. A folder the job did not expect ends the child with `internal`
/// (the folder cannot be counted), and a file held open and growing past the bytes
/// quota with `too_large`, each within one poll interval plus a second of the act.
#[test]
fn quota_catches_folders_and_open_files() {
    if !worker_env_ready("quota_catches_folders_and_open_files") {
        return;
    }
    for mode in ["unexpected-dir", "open-grow"] {
        let started = Instant::now();
        let (code, detail) = runtime()
            .block_on(run_image(&media_config(), &harness_request(mode)))
            .unwrap_err();
        if cfg!(unix) && mode == "open-grow" {
            // On unix the worker's RLIMIT_FSIZE of 64 MiB ends the write with SIGXFSZ first.
            assert!(
                matches!(code, FailCode::TooLarge | FailCode::Killed),
                "{mode}: {code:?} {detail}"
            );
        } else if mode == "unexpected-dir" {
            assert_eq!(code, FailCode::Internal, "{mode}: {detail}");
            assert!(detail.contains("unexpected folder"), "{mode}: {detail}");
        } else {
            assert_eq!(code, FailCode::TooLarge, "{mode}: {detail}");
            assert!(detail.contains("output quota"), "{mode}: {detail}");
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{mode}: {:?}",
            started.elapsed()
        );
    }
}

/// Files the child creates, renames and deletes while it runs (FFmpeg
/// does so with its temporary files) vanish between the listing and the metadata call, or on
/// Windows answer access denied while their deletion is pending; the scan skips them and a good
/// job succeeds, in 100 runs of which 10 run at once.
#[test]
fn quota_scan_skips_files_renamed_while_running() {
    if !worker_env_ready("quota_scan_skips_files_renamed_while_running") {
        return;
    }
    let cfg = media_config();
    let mut failures = Vec::new();
    for _ in 0..10 {
        let requests: Vec<ImageRequest> = (0..10)
            .map(|_| {
                let req = harness_request("rename-churn");
                std::fs::copy(image_fixture("landscape.jpg"), &req.input).unwrap();
                req
            })
            .collect();
        let results = runtime().block_on(async {
            let runs: Vec<_> = requests
                .into_iter()
                .map(|req| {
                    let cfg = cfg.clone();
                    tokio::spawn(async move { run_image(&cfg, &req).await })
                })
                .collect();
            let mut results = Vec::new();
            for run in runs {
                results.push(run.await.unwrap());
            }
            results
        });
        for result in results {
            match result {
                Ok(r) => assert_eq!(r.outputs.len(), 3),
                Err((code, detail)) => failures.push(format!("{code:?}: {detail}")),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of 100 failed: {failures:?}",
        failures.len()
    );
}

/// N3: the memory limit the child is confined to comes from the configuration; a request that
/// names another is refused.
#[test]
fn request_memory_limit_must_match_the_configuration() {
    let mut req = harness_request("memory");
    req.max_memory_bytes = 1 << 40;
    let (code, detail) = runtime()
        .block_on(run_image(&media_config(), &req))
        .unwrap_err();
    assert_eq!(code, FailCode::Internal);
    assert!(
        detail.contains("differs from media.worker_memory_limit_bytes"),
        "{detail}"
    );
}
