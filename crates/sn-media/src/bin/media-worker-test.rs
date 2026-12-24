//! The media binary of the sn-media tests, found through `CARGO_BIN_EXE_media-worker-test`
//! (DESIGN 4.2.6). It plays the parts `snd` plays:
//!
//! - `media-worker <confinement arguments>`: confines itself, then serves one request on stdin and
//!   stdout like `snd media-worker`.
//! - `confine ... -- <program> <args>` and `confine-probe ...`: the confining launcher.
//! - no argument at all: serves one request unconfined, for the demo.
//!
//! For the tests it also has `act <what> <arguments>` (read, write, write-big, open-many, connect,
//! exec, replace, thread, alloc, spin, raise), one attempt at a forbidden act whose outcome it
//! prints (`ok`, or `err <errno>`), and `self <confinement arguments> -- act <what> <path>`, the
//! same attempt after confining itself as the image worker does. When a request's input file is
//! named `test-mode-<mode>`, or its first bytes are `test-mode-<mode>` (an input that came through
//! an upload, which the server names itself), the worker misbehaves on purpose after confining itself: `hang` never
//! answers, `spin` burns CPU, `stdout-flood` writes 64 MiB to stdout, `stderr-flood` writes 16 MiB
//! to stderr before answering normally, and `escape`, `absolute`, `wrong-size` and `unrequested`
//! answer with a hostile `ok` reply, and `many-files` writes 1000 files into `out`, `unexpected-dir` makes a folder there, `open-grow` keeps
//! a 300 MiB file open there, and `rename-churn` creates, renames and deletes 6 files there for 1.5 s
//! before it processes the input, which then holds a real image. `fds` lists the
//! descriptors the process was started with, from `/proc/self/fd`.

use std::ffi::OsString;
use std::io::{Read, Write};

use sn_media::sandbox;
use sn_media::worker::{
    FailCode, ImageOutput, ImageRequest, ImageResult, WorkerResponse, child_main, write_reply,
};

/// Started under a name `ffmpeg-<mode>`, a stand in for FFmpeg: it runs the FFmpeg named in the
/// `.txt` file of the same name beside it with the same arguments, then spoils what it made.
/// `dropping-segment` removes the first rung's first segment and `dropping-playlist` its playlist,
/// as outputs lost after FFmpeg wrote them; `bad-playlist` appends a line after the first rung
/// playlist's `#EXT-X-ENDLIST`; `dropping-staging` removes the folder named in the `.dir` file
/// beside it after the run that writes the playlists (the store's staging folder, which is the
/// server's, not FFmpeg's). None under any
/// other name.
fn dropping_segment(args: &[OsString]) -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_str()?;
    let mode = stem.strip_prefix("ffmpeg-")?;
    if ![
        "dropping-segment",
        "dropping-playlist",
        "bad-playlist",
        "dropping-staging",
    ]
    .contains(&mode)
    {
        return None;
    }
    let real = std::fs::read_to_string(exe.with_extension("txt")).ok()?;
    let status = std::process::Command::new(real.trim())
        .args(args)
        .status()
        .ok()?;
    let playlists = args
        .iter()
        .filter_map(|a| a.to_str())
        .find_map(|a| a.strip_suffix("%v/index.m3u8"));
    if mode == "dropping-staging" {
        if playlists.is_some() {
            let staging = std::fs::read_to_string(exe.with_extension("dir")).ok()?;
            let _ = std::fs::remove_dir_all(staging.trim());
        }
        return Some(status.code().unwrap_or(1));
    }
    if let Some(dir) = playlists {
        for rung in ["720", "480", "360", "src"] {
            let playlist = format!("{dir}{rung}/index.m3u8");
            let spoiled = match mode {
                "bad-playlist" => std::fs::read_to_string(&playlist)
                    .and_then(|text| std::fs::write(&playlist, text + "#EXT-X-DISCONTINUITY\n"))
                    .is_ok(),
                "dropping-playlist" => std::fs::remove_file(&playlist).is_ok(),
                _ => std::fs::remove_file(format!("{dir}{rung}/seg_00000.m4s")).is_ok(),
            };
            if spoiled {
                break;
            }
        }
    }
    Some(status.code().unwrap_or(1))
}

/// Reads up to this much of stdin; `child_main` applies its own, smaller limit.
const MAX_STDIN: u64 = 1024 * 1024;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = dropping_segment(&args) {
        std::process::exit(code);
    }
    if let Some(code) = sandbox::launcher_main(&args) {
        std::process::exit(code);
    }
    let rest = args.get(1..).unwrap_or_default();
    match args.first().and_then(|a| a.to_str()) {
        Some("act") => std::process::exit(act(rest)),
        Some("fds") => std::process::exit(list_fds()),
        Some("self") => {
            let split = rest.iter().position(|a| a == "--").unwrap_or(rest.len());
            let (spec, acted) = rest.split_at(split);
            if let Err(e) = sandbox::confine_from_args(spec) {
                println!("confine failed: {e}");
                std::process::exit(sandbox::EXIT_CONFINE_FAILED);
            }
            let acted = acted.get(1..).unwrap_or_default();
            std::process::exit(act(acted.get(1..).unwrap_or_default()));
        }
        Some(_) => {
            if let Err(detail) = sandbox::confine_from_args(rest) {
                let response = WorkerResponse::Err {
                    code: FailCode::Internal,
                    detail,
                };
                let _ = write_reply(&mut std::io::stdout().lock(), &response);
                std::process::exit(2);
            }
        }
        None => {}
    }
    let mut request = Vec::new();
    if std::io::stdin()
        .take(MAX_STDIN)
        .read_to_end(&mut request)
        .is_err()
    {
        request.clear();
    }
    if let Ok(req) = serde_json::from_slice::<ImageRequest>(&request) {
        let named = req
            .input
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("test-mode-"))
            .map(str::to_owned);
        if let Some(mode) = named.or_else(|| mode_in_content(&req.input)) {
            misbehave(&mode, &req);
        }
    }
    std::process::exit(child_main(request.as_slice(), std::io::stdout().lock()));
}

/// One attempt at an act, reported as `ok` (exit 0) or `err <errno>` (exit 1).
fn act(args: &[OsString]) -> i32 {
    let what = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    let target = args.get(1).cloned().unwrap_or_default();
    let number = || {
        target
            .to_str()
            .and_then(|t| t.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let result: std::io::Result<()> = match what {
        "read" => std::fs::read(&target).map(drop),
        "write" => std::fs::write(&target, b"x"),
        "mkdir" => std::fs::create_dir(&target),
        "write-big" => {
            let path = args.get(2).cloned().unwrap_or_default();
            std::fs::write(path, vec![b'x'; number()])
        }
        "connect" => std::net::TcpStream::connect(target.to_str().unwrap_or_default()).map(drop),
        "exec" => std::process::Command::new(&target).status().map(drop),
        "alloc" => {
            // try_reserve reports an allocation the address space limit refuses instead of aborting.
            let mut block: Vec<u8> = Vec::new();
            match block.try_reserve_exact(number()) {
                Err(_) => Err(std::io::Error::from_raw_os_error(12)),
                Ok(()) => {
                    block.resize(number(), 1);
                    std::hint::black_box(&block);
                    Ok(())
                }
            }
        }
        "spin" => {
            let mut x: u64 = 0;
            loop {
                x = std::hint::black_box(x.wrapping_add(1));
            }
        }
        "open-many" => {
            let path = args.get(2).cloned().unwrap_or_default();
            let mut open = Vec::new();
            let mut outcome = Ok(());
            for _ in 0..number() {
                match std::fs::File::open(&path) {
                    Ok(f) => open.push(f),
                    Err(e) => {
                        outcome = Err(e);
                        break;
                    }
                }
            }
            outcome
        }
        "thread" => std::thread::Builder::new().spawn(|| ()).and_then(|t| {
            t.join()
                .map_err(|_| std::io::Error::other("thread panicked"))
        }),
        "replace" => replace(&target),
        "raise" => raise(),
        other => Err(std::io::Error::other(format!("unknown act {other:?}"))),
    };
    match result {
        Ok(()) => {
            println!("ok");
            0
        }
        Err(e) => {
            println!("err {}", e.raw_os_error().unwrap_or(-1));
            1
        }
    }
}

/// Prints the open descriptors as `number=target` (Linux), before any confinement: what the
/// parent let the child inherit, plus the descriptor reading the folder (target under `/proc`).
fn list_fds() -> i32 {
    match std::fs::read_dir("/proc/self/fd") {
        Ok(entries) => {
            let mut fds: Vec<String> = entries
                .filter_map(|e| e.ok())
                .map(|e| {
                    let target = std::fs::read_link(e.path())
                        .map(|t| t.display().to_string())
                        .unwrap_or_default();
                    format!("{}={target}", e.file_name().to_string_lossy())
                })
                .collect();
            fds.sort();
            println!("{}", fds.join(" "));
            0
        }
        Err(e) => {
            println!("err {}", e.raw_os_error().unwrap_or(-1));
            1
        }
    }
}

/// Replaces this process with `program` without starting a new one.
fn replace(program: &OsString) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(std::process::Command::new(program).exec())
    }
    #[cfg(not(unix))]
    {
        let _ = program;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// Tries to raise the open file limit back to its hard maximum.
fn raise() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(1024),
                maximum: Some(1024),
            },
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// The mode of an input whose first bytes are `test-mode-<mode>`, so a test that goes through an
/// upload, where the server names the input file itself, can still pick a misbehaviour.
fn mode_in_content(input: &std::path::Path) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(input)
        .ok()?
        .take(64)
        .read_to_end(&mut head)
        .ok()?;
    let text = std::str::from_utf8(&head).ok()?;
    text.strip_prefix("test-mode-")
        .map(|mode| mode.trim().to_owned())
}

/// Waits out `time` the way a confined worker can: the filter has no `clock_nanosleep`, which
/// `thread::sleep` needs and Rust's standard library asserts on, but a timed park waits on a futex.
fn idle(time: std::time::Duration) {
    let end = std::time::Instant::now() + time;
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        std::thread::park_timeout(left);
    }
}

fn misbehave(mode: &str, req: &ImageRequest) {
    match mode {
        "hang" => loop {
            idle(std::time::Duration::from_secs(1));
        },
        "spin" => {
            let mut x: u64 = 0;
            loop {
                x = std::hint::black_box(x.wrapping_add(1));
            }
        }
        "stdout-flood" => flood(&mut std::io::stdout().lock(), 64),
        "stderr-flood" => flood(&mut std::io::stderr().lock(), 16),
        "escape" => hostile_reply("../escape.jpg".to_string(), 0),
        "absolute" => hostile_reply(req.out_dir.join("img_1080.jpg").display().to_string(), 0),
        "wrong-size" => {
            let _ = std::fs::write(req.out_dir.join("img_1080.jpg"), b"0123456789");
            hostile_reply("img_1080.jpg".to_string(), 9999);
        }
        "unrequested" => hostile_reply("img_999.jpg".to_string(), 0),
        "unexpected-dir" => {
            let _ = std::fs::create_dir(req.out_dir.join("extra"));
            idle(std::time::Duration::from_secs(30));
        }
        "open-grow" => {
            // One file held open and growing past the 256 MiB quota, never closed.
            if let Ok(mut f) = std::fs::File::create(req.out_dir.join("img_1080.jpg")) {
                let chunk = vec![b'x'; 1024 * 1024];
                for _ in 0..300 {
                    if f.write_all(&chunk).is_err() {
                        break;
                    }
                }
                let _ = f.flush();
                idle(std::time::Duration::from_secs(30));
            }
        }
        "rename-churn" => {
            // For 1.5 s, files created, renamed and deleted over and over, as FFmpeg does with its
            // temporary files (on Windows a file being deleted answers access denied for a
            // moment); the real image in the input is processed afterwards.
            let names: Vec<_> = (0..6)
                .map(|i| {
                    (
                        req.out_dir.join(format!("c{i}.tmp")),
                        req.out_dir.join(format!("c{i}")),
                    )
                })
                .collect();
            let started = std::time::Instant::now();
            while started.elapsed() < std::time::Duration::from_millis(1500) {
                for (a, b) in &names {
                    let _ = std::fs::write(a, b"x");
                    let _ = std::fs::rename(a, b);
                }
                for (_, b) in &names {
                    let _ = std::fs::remove_file(b);
                }
            }
            for (a, b) in &names {
                let _ = std::fs::remove_file(a);
                let _ = std::fs::remove_file(b);
            }
        }
        "many-files" => {
            for i in 0..1000 {
                let _ = std::fs::write(req.out_dir.join(format!("f{i}")), b"x");
            }
            idle(std::time::Duration::from_secs(5));
        }
        _ => {}
    }
}

fn flood(out: &mut impl Write, mebibytes: usize) {
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..mebibytes {
        if out.write_all(&chunk).is_err() {
            std::process::exit(4);
        }
    }
}

/// An `ok` reply whose first output names `file`, followed by two ordinary outputs, and exits.
fn hostile_reply(file: String, byte_size: u64) {
    let output = |name: &str, file: String, width| ImageOutput {
        name: name.to_string(),
        file,
        width,
        height: 1,
        byte_size,
    };
    let result = ImageResult {
        width: 1200,
        height: 800,
        thumbhash: vec![1, 2, 3],
        outputs: vec![
            output("img_1080", file, 1080),
            output("img_640", "img_640.jpg".to_string(), 640),
            output("img_320", "img_320.jpg".to_string(), 320),
        ],
    };
    let _ = write_reply(
        &mut std::io::stdout().lock(),
        &WorkerResponse::Ok { result },
    );
    std::process::exit(0);
}
