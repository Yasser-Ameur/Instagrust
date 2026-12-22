#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! A Ctrl-C to `snd serve` must stop the server, not its media workers: the job runner lets the
//! jobs in flight finish, so none is tried twice (DESIGN 4.2.17).

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A console of its own for the harness, whose Ctrl-C then reaches only the processes in it.
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

    /// Starts `snd serve` in this console, uploads eight photos for two users, sends the console
    /// a Ctrl-C while their image jobs run, and writes the exit code of `snd` to the result file.
    /// Python's ctypes sends the event; a Rust test cannot, since the workspace forbids unsafe
    /// code.
    const HARNESS: &str = r#"
import base64, ctypes, http.client, json, signal, subprocess, sys, time
snd, config, port, photo, log, result = sys.argv[1:7]
signal.signal(signal.SIGINT, signal.SIG_IGN)
kernel32 = ctypes.windll.kernel32
out = open(log, "wb")
# Ignoring Ctrl-C is inherited, and the test runner may ignore it: snd starts with it enabled,
# as from a terminal, and the harness ignores it again for itself.
kernel32.SetConsoleCtrlHandler(None, False)
server = subprocess.Popen([snd, "serve", "--config", config], stdout=out, stderr=subprocess.STDOUT)
kernel32.SetConsoleCtrlHandler(None, True)
origin = "http://localhost:5173"
def call(method, path, body=None, sid=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", int(port), timeout=30)
    h = {"Origin": origin}
    if sid: h["Cookie"] = "sid=" + sid
    if isinstance(body, dict):
        body = json.dumps(body).encode(); h["Content-Type"] = "application/json"
    h.update(headers or {})
    conn.request(method, path, body=body, headers=h)
    r = conn.getresponse(); data = r.read()
    cookie = r.getheader("Set-Cookie") or ""
    sid = cookie.split("sid=", 1)[1].split(";", 1)[0] if "sid=" in cookie else None
    try:
        data = json.loads(data)
    except ValueError:
        pass
    return r.status, data, sid
def load():
    deadline = time.time() + 120
    while True:
        try:
            if call("GET", "/api/v1/healthz")[0] == 200: break
        except OSError:
            pass
        if time.time() > deadline: raise SystemExit("snd did not start")
        time.sleep(0.2)
    b64 = lambda n, v: base64.b64encode(bytes([v]) * n).decode()
    image = open(photo, "rb").read()
    for name in ["sig_ana", "sig_bea"]:
        status, _, sid = call("POST", "/api/v1/auth/signup/password", {
            "username": name, "password": "correct horse battery staple",
            "birth_month": "1990-05", "terms_version": 1, "invite_code": None,
            "identity": {"identity_key": b64(32, 7), "escrow": b64(48, 9),
                         "escrow_salt": b64(16, 5)}})
        assert status == 201, status
        for _ in range(4):
            status, created, _ = call("POST", "/api/v1/uploads", {"purpose": "post_image",
                "byte_size": len(image), "content_type": "image/jpeg"}, sid)
            assert status == 201, (status, created)
            upload = created["upload_id"]
            status, _, _ = call("PUT", "/api/v1/uploads/" + upload, image, sid,
                {"Upload-Offset": "0", "Content-Type": "application/offset+octet-stream"})
            assert status == 204, status
            status, _, _ = call("POST", "/api/v1/uploads/" + upload + "/complete", {}, sid)
            assert status == 202, status
try:
    load()
    kernel32.GenerateConsoleCtrlEvent(0, 0)
    code = server.wait(timeout=150)
    open(result, "w").write(str(code))
finally:
    # The server never outlives the harness, whatever failed above.
    if server.poll() is None:
        server.kill()
"#;

    fn dev_toml() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/dev.toml")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual, Windows only: opens a console and needs Python (`py`); run with --ignored"]
    async fn ctrl_c_lets_media_jobs_in_flight_finish() {
        let Some(db) = sn_db::testing::test_db("sn-server/stop_signal/ctrl_c").await else {
            return;
        };
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("sn-server")
            .join(format!("stop-signal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = root.join("snd.toml");
        let text = std::fs::read_to_string(dev_toml())
            .unwrap()
            .replace("127.0.0.1:8080", &format!("127.0.0.1:{port}"))
            .replace("127.0.0.1:9091", "127.0.0.1:0")
            .replace(
                "root = \"./var\"",
                &format!("root = '{}'", root.join("var").display()),
            )
            .replace("video_enabled = true", "video_enabled = false");
        std::fs::write(&config, text).unwrap();
        let script = root.join("harness.py");
        std::fs::write(&script, HARNESS).unwrap();
        let (log, result) = (root.join("snd.log"), root.join("result"));
        let photo =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/images/landscape.jpg");
        let opts = db.app.connect_options();
        let url = format!(
            "postgres://snd_app_test:snd_test@{}:{}/{}",
            opts.get_host(),
            opts.get_port(),
            db.name
        );
        let harness = tokio::task::spawn_blocking({
            let (script, config, log, result) =
                (script.clone(), config.clone(), log.clone(), result.clone());
            move || {
                Command::new("py")
                    .arg(&script)
                    .arg(env!("CARGO_BIN_EXE_snd"))
                    .arg(&config)
                    .arg(port.to_string())
                    .arg(&photo)
                    .arg(&log)
                    .arg(&result)
                    .env("SND_DATABASE_URL", url)
                    .creation_flags(CREATE_NEW_CONSOLE)
                    .status()
                    .unwrap()
            }
        })
        .await
        .unwrap();
        let log_text =
            String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
        assert!(
            harness.success(),
            "the harness failed: {harness}\n{log_text}"
        );
        let code = std::fs::read_to_string(&result).unwrap();
        assert_eq!(
            code.trim(),
            "0",
            "snd serve did not stop cleanly\n{log_text}"
        );

        let count = |sql: &'static str| {
            let pool = db.owner.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sql)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        let ran =
            count("SELECT count(*) FROM jobs WHERE kind = 'media.process_image' AND attempts > 0")
                .await;
        assert!(ran > 0, "no image job had started at the stop\n{log_text}");
        // Every job started before the stop finished it: none is left to run a second time.
        let states: Vec<(i16, i32, Option<String>)> = sqlx::query_as(
            "SELECT state, attempts, last_error FROM jobs              WHERE kind = 'media.process_image' AND attempts > 0",
        )
        .fetch_all(&db.owner)
        .await
        .unwrap();
        let cut: Vec<&(i16, i32, Option<String>)> =
            states.iter().filter(|(state, _, _)| *state != 2).collect();
        assert!(
            cut.is_empty(),
            "image jobs the stop cut off, as (state, attempts, last error): {cut:?}"
        );
        let failed = count("SELECT count(*) FROM media_assets WHERE state = 3").await;
        assert_eq!(
            failed, 0,
            "media failed by the stop
{log_text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
