//! The server binary `snd` (DESIGN 4.2.17).

use std::process::ExitCode;

fn main() -> ExitCode {
    // args_os, because std::env::args panics on an argument that is not valid Unicode.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // The three sandbox modes come first, before any runtime, logger or other thread starts: a
    // process with more than one thread refuses to confine itself (DESIGN 4.9.5).
    if let Some(code) = sn_media::sandbox::launcher_main(&args) {
        return exit_code(code);
    }
    if args.first().is_some_and(|a| a == "media-worker") {
        let rest = args.get(1..).unwrap_or_default();
        let code = sn_media::worker::media_worker_main(
            rest,
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        );
        return exit_code(code);
    }
    sn_server::run(&args)
}

/// A process exit code as `ExitCode`, which holds one byte; anything outside 0 to 255 is 1.
fn exit_code(code: i32) -> ExitCode {
    u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
}
