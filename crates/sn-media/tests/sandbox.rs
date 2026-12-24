#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The sandbox (DESIGN 4.9.5; THREAT-MODEL T14, T15, T16, T65). The confinement exists only on
//! Linux; on other targets the level is `Weak` and children run with the developer's rights.
//!
//! On Linux every denial is proven by attempting the forbidden act inside a confined child (the
//! harness binary's `act` mode) and asserting the errno: `EACCES` (13) from Landlock, `EPERM` (1)
//! from the seccomp filter.

mod common;

#[cfg(not(target_os = "linux"))]
use sn_media::sandbox::level;

#[cfg(not(target_os = "linux"))]
#[test]
fn sandbox_reports_weak() {
    assert_eq!(level(true), sn_media::sandbox::SandboxLevel::Weak);
    assert!(
        sn_media::sandbox::probe(true)
            .detail
            .contains("no sandbox on this target")
    );
    println!("SANDBOX WEAK: development only");
}

/// `SN_MEDIA_WORKER_BIN` names the worker and launcher only when the weak sandbox
/// is allowed; otherwise the launcher is the current executable, whatever the environment says.
/// This file links the library as production does (not its test build), so both branches show.
#[test]
fn worker_bin_variable_honoured_only_when_weak_is_allowed() {
    let name = "worker_bin_variable_honoured_only_when_weak_is_allowed";
    let Some(named) = std::env::var_os("SN_MEDIA_WORKER_BIN") else {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture", "--test-threads=1"])
            .env(
                "SN_MEDIA_WORKER_BIN",
                std::env::temp_dir().join("sn-media-not-the-worker"),
            )
            .status()
            .unwrap();
        assert!(status.success(), "{name} failed with the variable set");
        return;
    };
    use sn_media::sandbox::launcher_program;
    assert_eq!(
        launcher_program(false).unwrap(),
        std::env::current_exe().unwrap()
    );
    assert_eq!(
        launcher_program(true).unwrap(),
        std::path::PathBuf::from(named)
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::common::{
        image_fixture, image_request, job_with_input, media_config, scratch, video_fixture,
        worker_env_ready, worker_env_ready_with,
    };
    use sn_media::sandbox::{SandboxLevel, SandboxSpec, command, launcher_args, prepare, probe};
    use sn_media::worker::{FailCode, run_image};

    const EACCES: &str = "err 13";
    const EPERM: &str = "err 1";
    const SIGXFSZ: i32 = 25;

    fn harness() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_media-worker-test"))
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn job() -> PathBuf {
        let job = scratch("sandbox");
        std::fs::create_dir_all(job.join("in")).unwrap();
        std::fs::create_dir_all(job.join("out")).unwrap();
        std::fs::write(job.join("in").join("input"), b"input").unwrap();
        job
    }

    fn spec(job: &Path, exec: &Path, no_new_processes: bool) -> SandboxSpec {
        SandboxSpec {
            read_dirs: vec![job.join("in")],
            write_dir: job.join("out"),
            exec: exec.to_path_buf(),
            memory_bytes: 256 * 1024 * 1024,
            cpu_seconds: 5,
            file_bytes: 1024 * 1024,
            open_files: 32,
            no_new_processes,
            allow_weak: true,
            log_denied: false,
        }
    }

    /// One act by the harness, run through the launcher: confined, then exec'd.
    fn launched(spec: &SandboxSpec, act: &[&str]) -> String {
        let mut cmd = std::process::Command::new(harness());
        cmd.arg("confine")
            .args(launcher_args(spec, Some(&harness())))
            .arg("act")
            .args(act);
        let output = cmd.env_clear().stderr(Stdio::inherit()).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// One act by the harness after confining itself as the image worker does (no exec rights).
    fn self_confined(spec: &SandboxSpec, act: &[&str]) -> String {
        let mut args: Vec<OsString> = vec!["self".into()];
        args.extend(launcher_args(spec, None));
        args.extend(["--".into(), "act".into()]);
        args.extend(act.iter().map(OsString::from));
        let output = std::process::Command::new(harness())
            .args(args)
            .env_clear()
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    /// The probe runs in a confined process and reports what this kernel applied.
    fn assert_confinement_applied() {
        let p = probe(true);
        println!("sandbox probe: {:?} {}", p.level, p.detail);
        assert!(p.detail.contains("filesystem enforced"), "{}", p.detail);
        assert!(p.detail.contains("allow list enforced"), "{}", p.detail);
        assert!(
            p.detail.contains("resource limits: 6 applied"),
            "{}",
            p.detail
        );
        assert_eq!(p.level, SandboxLevel::Full, "{}", p.detail);
    }

    /// The exit status of one self confined act: its stdout and, when a signal ended it, which.
    fn self_confined_status(spec: &SandboxSpec, act: &[&str]) -> (String, Option<i32>) {
        use std::os::unix::process::ExitStatusExt;
        let mut args: Vec<OsString> = vec!["self".into()];
        args.extend(launcher_args(spec, None));
        args.extend(["--".into(), "act".into()]);
        args.extend(act.iter().map(OsString::from));
        let output = std::process::Command::new(harness())
            .args(args)
            .env_clear()
            .output()
            .unwrap();
        (
            String::from_utf8(output.stdout).unwrap().trim().to_string(),
            output.status.signal(),
        )
    }

    /// A `Prepared` built once runs two children; each runs confined, with a cleared environment,
    /// in the job directory.
    #[test]
    fn sandbox_prepare_before_spawn() {
        if !worker_env_ready("linux::sandbox_prepare_before_spawn") {
            return;
        }
        assert_confinement_applied();
        let job = job();
        let sh = PathBuf::from("/bin/sh");
        let prepared = prepare(&spec(&job, &sh, false)).unwrap();
        let rt = runtime();
        let run = |script: &str| {
            rt.block_on(async {
                let mut cmd = command(&prepared, &sh);
                cmd.arg("-c")
                    .arg(script)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped());
                let out = cmd.output().await.unwrap();
                (out.status.code(), String::from_utf8(out.stdout).unwrap())
            })
        };
        assert_eq!(run("exit 3").0, Some(3));
        assert_eq!(run("exit 4").0, Some(4));
        assert_eq!(run(r#"test -z "$HOME""#).0, Some(0), "environment cleared");
        let (_, pwd) = run("pwd");
        assert_eq!(pwd.trim_end(), s(&job.canonicalize().unwrap()));
    }

    /// Inside the launcher's confinement: the input is readable, `out` writable, and nothing else:
    /// no secret outside the job, no write to `in` or the job root, no `/etc`, no socket, and no
    /// exec of another binary (THREAT-MODEL section 9).
    #[test]
    fn sandbox_denies() {
        if !worker_env_ready("linux::sandbox_denies") {
            return;
        }
        assert_confinement_applied();
        let job = job();
        let secret = scratch("secret").join("blob_key.secret");
        std::fs::write(&secret, b"key").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let sp = spec(&job, &harness(), false);
        let input = job.join("in").join("input");
        let out_file = job.join("out").join("file");
        let in_file = job.join("in").join("written");
        let root_file = job.join("escaped");
        let out_dir = job.join("out").join("made");
        let in_dir = job.join("in").join("made");
        let root_dir = job.join("made");
        for (act, expected) in [
            (vec!["read", s(&input)], "ok"),
            (vec!["write", s(&out_file)], "ok"),
            (vec!["read", s(&secret)], EACCES),
            (vec!["write", s(&in_file)], EACCES),
            (vec!["write", s(&root_file)], EACCES),
            (vec!["mkdir", s(&out_dir)], "ok"),
            (vec!["mkdir", s(&in_dir)], EACCES),
            (vec!["mkdir", s(&root_dir)], EACCES),
            (vec!["read", "/etc/passwd"], EACCES),
            (vec!["connect", &addr], EPERM),
            // Starting a process is refused by the filter (clone without CLONE_THREAD); replacing
            // itself with another binary is refused by Landlock; a thread is allowed.
            (vec!["exec", "/bin/sh"], EPERM),
            (vec!["replace", "/bin/sh"], EACCES),
            (vec!["thread"], "ok"),
            (vec!["raise"], EPERM),
        ] {
            assert_eq!(launched(&sp, &act), expected, "{act:?}");
        }
        assert!(
            listener.accept().is_err(),
            "a confined child reached the listener"
        );
        assert!(!root_file.exists() && !in_file.exists());
        assert!(!in_dir.exists() && !root_dir.exists());
        std::fs::remove_dir(&out_dir).unwrap();

        // The image worker's own confinement: no exec rights at all, and no new process either.
        let worker = spec(&job, &harness(), true);
        assert_eq!(self_confined(&worker, &["read", s(&input)]), "ok");
        assert_eq!(self_confined(&worker, &["mkdir", s(&out_dir)]), "ok");
        assert_eq!(self_confined(&worker, &["mkdir", s(&in_dir)]), EACCES);
        assert_eq!(self_confined(&worker, &["mkdir", s(&root_dir)]), EACCES);
        assert!(!in_dir.exists() && !root_dir.exists());
        std::fs::remove_dir(&out_dir).unwrap();
        assert_eq!(self_confined(&worker, &["read", s(&secret)]), EACCES);
        assert_eq!(self_confined(&worker, &["exec", "/bin/sh"]), EPERM);
        assert_eq!(self_confined(&worker, &["connect", &addr]), EPERM);
        assert_eq!(self_confined(&worker, &["thread"]), EPERM);
        assert_eq!(self_confined(&worker, &["replace", "/bin/sh"]), EPERM);
        assert_eq!(self_confined(&worker, &["raise"]), EPERM);
    }

    /// The image worker under its own confinement: it still processes an image, the pixel cap
    /// refuses a decompression bomb from its header, and a busy loop is killed at the wall timeout.
    /// The resource limits themselves are `worker_rlimits`.
    #[test]
    fn worker_limits() {
        if !worker_env_ready("linux::worker_limits") {
            return;
        }
        assert_confinement_applied();
        let rt = runtime();
        let cfg = media_config();
        let (input, out) = job_with_input("limits-ok", &image_fixture("landscape.jpg"));
        assert_eq!(
            rt.block_on(run_image(&cfg, &image_request(&input, &out)))
                .unwrap()
                .outputs
                .len(),
            3
        );
        let (input, out) = job_with_input("limits-bomb", &image_fixture("bomb_64mp.png"));
        let (code, _) = rt
            .block_on(run_image(&cfg, &image_request(&input, &out)))
            .unwrap_err();
        assert_eq!(code, FailCode::TooManyPixels);

        let job = job();
        let req = image_request(&job.join("in").join("test-mode-spin"), &job.join("out"));
        let started = Instant::now();
        let (code, detail) = rt.block_on(run_image(&cfg, &req)).unwrap_err();
        assert_eq!(code, FailCode::Timeout, "{detail}");
        assert!(started.elapsed() < Duration::from_secs(40));
    }

    /// The limits DESIGN 4.9.3 sets with setrlimit: memory past the address space limit, a file
    /// past the size limit, and CPU past its limit each end the act.
    #[test]
    fn worker_rlimits() {
        if !worker_env_ready("linux::worker_rlimits") {
            return;
        }
        assert_confinement_applied();
        let job = job();
        let mut worker = spec(&job, &harness(), true);
        worker.cpu_seconds = 1;
        let input = job.join("in").join("input");
        let big = job.join("out").join("big");
        // Address space 256 MiB: a 1 GiB allocation is refused (ENOMEM).
        assert_eq!(self_confined(&worker, &["alloc", "1073741824"]), "err 12");
        assert_eq!(self_confined(&worker, &["alloc", "1048576"]), "ok");
        // File size 1 MiB: a 2 MiB write ends with SIGXFSZ, or EFBIG where the signal is ignored.
        let (out, signal) = self_confined_status(&worker, &["write-big", "2097152", s(&big)]);
        assert!(
            signal == Some(SIGXFSZ) || out == "err 27",
            "{out:?} {signal:?}"
        );
        assert!(std::fs::metadata(&big).map(|m| m.len()).unwrap_or(0) <= 1024 * 1024);
        // Open files 32: opening the input 64 times fails with EMFILE.
        assert_eq!(
            self_confined(&worker, &["open-many", "64", s(&input)]),
            "err 24"
        );
        // CPU 1 s: a busy loop is ended by SIGXCPU (or SIGKILL at the hard limit) within seconds.
        let started = Instant::now();
        let (_, signal) = self_confined_status(&worker, &["spin"]);
        assert!(matches!(signal, Some(24) | Some(9)), "{signal:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        // Core dumps are off and the limits cannot be raised again.
        assert_eq!(self_confined(&worker, &["raise"]), EPERM);
    }

    /// FFmpeg runs inside the launcher's confinement: a real transcode succeeds, and the same
    /// confinement keeps it from reading a file outside its job.
    #[test]
    fn ffmpeg_runs_sandboxed() {
        if !worker_env_ready("linux::ffmpeg_runs_sandboxed") {
            return;
        }
        let Some((ffmpeg, ffprobe)) =
            sn_media::video::ffmpeg_or_skip("sandbox::linux::ffmpeg_runs_sandboxed")
        else {
            return;
        };
        assert_confinement_applied();
        let mut cfg = media_config();
        cfg.ffmpeg = ffmpeg.clone();
        cfg.ffprobe = ffprobe;
        let rt = runtime();
        let (input, out) = job_with_input("ffmpeg-sandboxed", &video_fixture("vertical_audio.mp4"));
        let p = rt.block_on(sn_media::video::probe(&cfg, &input)).unwrap();
        let rungs = sn_media::video::ladder(&p);
        rt.block_on(sn_media::video::transcode(&cfg, &input, &out, &p, &rungs))
            .unwrap();
        assert!(out.join("poster.jpg").is_file());

        let job = input.parent().unwrap().parent().unwrap().to_path_buf();
        // The memory of the real transcode (video.rs): a distribution FFmpeg loads hundreds of
        // libraries, which map more than the harness limit of `spec` allows.
        let mut limited = spec(&job, &ffmpeg, false);
        limited.memory_bytes = 2 << 30;
        let prepared = prepare(&limited).unwrap();
        let output = rt.block_on(async {
            let mut cmd = command(&prepared, &ffmpeg);
            cmd.args([
                "-nostdin",
                "-protocol_whitelist",
                "file",
                "-f",
                "data",
                "-i",
                "/etc/passwd",
            ]);
            cmd.args(["-f", "null", "-"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            cmd.output().await.unwrap()
        });
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Permission denied"), "{stderr}");
    }

    /// The child inherits only stdin, stdout and stderr from what this code opens: Rust's
    /// standard library opens every descriptor with `O_CLOEXEC`, and the parent passes the three
    /// standard streams. Descriptors the test runner itself inherited (cargo's jobserver pipe, for
    /// one) are outside this code's control and are tolerated; a file the parent opens just before
    /// the spawn must not reach the child. The harness lists `/proc/self/fd` at its start, before
    /// any confinement, with each target.
    #[test]
    fn child_inherits_only_standard_streams() {
        if !worker_env_ready("linux::child_inherits_only_standard_streams") {
            return;
        }
        let targets = |list: &str| -> Vec<(String, String)> {
            list.split_whitespace()
                .filter_map(|e| e.split_once('='))
                .map(|(n, t)| (n.to_string(), t.to_string()))
                .collect()
        };
        let parent: Vec<String> = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
            .map(|t| t.display().to_string())
            .collect();
        let job = job();
        let canary = job.join("out").join("canary");
        let held = std::fs::File::create(&canary).unwrap();
        let prepared = prepare(&spec(&job, &harness(), true)).unwrap();
        let out = runtime().block_on(async {
            let mut cmd = sn_media::sandbox::self_confined_command(&prepared, &harness(), "fds");
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            cmd.output().await.unwrap().stdout
        });
        drop(held);
        let listed = String::from_utf8(out).unwrap();
        let child = targets(&listed);
        for fd in ["0", "1", "2"] {
            assert!(child.iter().any(|(n, _)| n == fd), "{fd} missing: {listed}");
        }
        for (fd, target) in &child {
            if ["0", "1", "2"].contains(&fd.as_str()) || target.starts_with("/proc/") {
                continue;
            }
            assert!(
                parent.contains(target),
                "fd {fd} ({target}) did not come from the test runner: {listed}"
            );
        }
        let canary = canary.canonicalize().unwrap().display().to_string();
        assert!(
            !child.iter().any(|(_, t)| *t == canary),
            "the parent's open file reached the child: {listed}"
        );
    }

    /// N1: a confined child cannot aim signals at another process through `fcntl`: `F_SETOWN`
    /// toward its parent and `F_SETFL` with `O_ASYNC` fail with EPERM. Python (on the CI image)
    /// makes the calls, confined by the launcher; Rust has no safe `F_SETOWN`.
    #[test]
    fn fcntl_setown_refused() {
        if !worker_env_ready("linux::fcntl_setown_refused") {
            return;
        }
        let python = PathBuf::from("/usr/bin/python3");
        if !python.exists() {
            println!("UNCOVERED SUBCASE (no /usr/bin/python3 on this machine)");
            return;
        }
        let job = job();
        let sp = spec(&job, &python, false);
        let script = format!(
            "import fcntl, os
for cmd, arg in [(fcntl.F_SETOWN, {}), (fcntl.F_SETFL, os.O_ASYNC)]:
    try:
        fcntl.fcntl(0, cmd, arg); print('ok')
    except OSError as e:
        print('err', e.errno)
",
            std::process::id()
        );
        let mut cmd = std::process::Command::new(harness());
        cmd.arg("confine")
            .args(launcher_args(&sp, Some(&python)))
            .args(["-I", "-c", &script]);
        let output = cmd.env_clear().stdin(Stdio::piped()).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            text.trim(),
            "err 1
err 1",
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The diagnostic run the allow lists were tuned with against the first Linux CI run: the image worker,
    /// ffprobe and FFmpeg run with `SN_SECCOMP_LOG_DENIED=1` (allowed only with the weak sandbox),
    /// so calls outside the allow lists are logged by the kernel and succeed; the test then prints
    /// the kernel's seccomp audit lines (type 1326) it can read.
    #[test]
    fn seccomp_log_mode_prints_denied_calls() {
        if !worker_env_ready_with(
            "linux::seccomp_log_mode_prints_denied_calls",
            &[("SN_SECCOMP_LOG_DENIED", "1")],
        ) {
            return;
        }
        let rt = runtime();
        let cfg = media_config();
        let (input, out) = job_with_input("log-image", &image_fixture("landscape.jpg"));
        rt.block_on(run_image(&cfg, &image_request(&input, &out)))
            .unwrap();
        if let Some((ffmpeg, ffprobe)) =
            sn_media::video::ffmpeg_or_skip("sandbox::linux::seccomp_log_mode_prints_denied_calls")
        {
            let mut vcfg = media_config();
            vcfg.ffmpeg = ffmpeg;
            vcfg.ffprobe = ffprobe;
            let (input, out) = job_with_input("log-video", &video_fixture("vertical_audio.mp4"));
            let p = rt.block_on(sn_media::video::probe(&vcfg, &input)).unwrap();
            rt.block_on(sn_media::video::transcode(
                &vcfg,
                &input,
                &out,
                &p,
                &sn_media::video::ladder(&p),
            ))
            .unwrap();
        }
        let log = std::process::Command::new("sudo")
            .args(["-n", "dmesg"])
            .output();
        match log {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout);
                let lines: Vec<&str> = text
                    .lines()
                    .filter(|l| l.contains("type=1326") || l.contains("seccomp"))
                    .collect();
                println!("SECCOMP LOG: {} lines", lines.len());
                for line in lines {
                    println!("SECCOMP LOG: {line}");
                }
            }
            Ok(o) => println!(
                "SKIPPED reading the kernel log: sudo dmesg exited with {}",
                o.status
            ),
            Err(e) => println!("SKIPPED reading the kernel log: {e}"),
        }
    }
}
