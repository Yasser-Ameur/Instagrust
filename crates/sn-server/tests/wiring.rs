#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The wiring through the assembled application served on TCP: the feed in both
//! modes, views raising the counters, the counter stream, the hub's sockets and the session
//! ends that close them, what the feed leaves out, the authorisation of every route mounted
//! here, and a stop with a stream and a socket open.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sn_core::{Config, RateRule, SignupMode};
use sn_db::testing::TestDb;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const ORIGIN: &str = "https://app.test";
const FOREIGN: &str = "https://evil.test";
/// How long a test waits for a job, a flush or a close.
const SETTLE_LIMIT: Duration = Duration::from_secs(60);
/// What a flushed counter may take beyond the flush interval on a loaded test machine.
const FLUSH_MARGIN: Duration = Duration::from_secs(2);
/// How long a close pushed by the server may take: far under the hub's 30 s check.
const PUSHED_CLOSE: Duration = Duration::from_secs(3);

static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// True when the media worker of this process is `snd` itself; otherwise runs the test again
/// in a child whose environment names it (see slice.rs) and returns false.
fn worker_is_snd(test_name: &str) -> bool {
    if std::env::var_os("SN_MEDIA_WORKER_BIN").is_some() {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test_name, "--exact", "--nocapture", "--test-threads=1"])
        .env("SN_MEDIA_WORKER_BIN", env!("CARGO_BIN_EXE_snd"))
        .status()
        .unwrap();
    assert!(
        status.success(),
        "{test_name} failed with snd as the media worker: {status}"
    );
    false
}

fn scratch(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("wiring-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The example configuration as these tests run it: rate rules raised, sign up open, video off,
/// the weak sandbox allowed, both listeners on a free port.
fn config(root: &Path) -> Config {
    let mut cfg = Config::for_tests();
    cfg.http.public_origin = ORIGIN.to_owned();
    cfg.storage.root = root.to_path_buf();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.auth.signup_mode = SignupMode::Open;
    cfg.feed.ranked_enabled = true;
    cfg.http.listen = "127.0.0.1:0".parse().unwrap();
    cfg.http.metrics_listen = "127.0.0.1:0".parse().unwrap();
    cfg.limits = cfg
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 1_000_000,
            burst: 100_000,
            ..r
        })
        .collect();
    cfg
}

/// The assembled application served on TCP by the server's own connection loop, with its state
/// at hand.
struct Env {
    db: TestDb,
    state: sn_api::AppState,
    addr: SocketAddr,
    stop: tokio::sync::watch::Sender<bool>,
    served: tokio::task::JoinHandle<()>,
    shutdown: tokio::sync::watch::Sender<bool>,
    background: Vec<tokio::task::JoinHandle<()>>,
    root: PathBuf,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

impl Env {
    async fn new(label: &str) -> Option<Env> {
        Env::with(label, |_| {}).await
    }

    /// The environment with `change` applied to its configuration.
    async fn with(label: &str, change: impl FnOnce(&mut Config)) -> Option<Env> {
        let slot = SLOT.acquire().await.unwrap();
        let db = sn_db::testing::test_db(&format!("sn-server/wiring/{label}")).await?;
        let root = scratch(label);
        let mut cfg = config(&root);
        change(&mut cfg);
        let built = sn_api::build(cfg, db.app.clone()).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let limits = sn_server::http::Limits {
            header_read: sn_server::http::HEADER_READ_TIMEOUT,
            drain: sn_server::http::DRAIN_LIMIT,
            max_connections: 512,
            write_stall: sn_server::http::WRITE_STALL_TIMEOUT,
        };
        let served = tokio::spawn(sn_server::http::serve(
            listener,
            built.app.into_service(),
            limits,
            stopped,
        ));
        Some(Env {
            db,
            state: built.state,
            addr,
            stop,
            served,
            shutdown: built.shutdown,
            background: built.background,
            root,
            _slot: slot,
        })
    }

    async fn finish(self) {
        self.state.social.end_streams();
        self.state.hub.close_all(Duration::from_secs(11)).await;
        let _ = self.stop.send(true);
        let _ = self.served.await;
        let _ = self.shutdown.send(true);
        for task in self.background {
            task.await.unwrap();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }

    async fn scalar(&self, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.db.owner)
            .await
            .unwrap()
    }

    async fn exec(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.db.owner)
            .await
            .unwrap();
    }
}

#[derive(Debug)]
struct Resp {
    status: u16,
    body: Value,
    sid: Option<String>,
}

/// One request over a fresh connection, as a browser on `origin` sends it.
async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    sid: Option<&str>,
    origin: Option<&str>,
    body: Option<Value>,
) -> Resp {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: app.test\r\nConnection: close\r\n");
    if let Some(origin) = origin {
        req.push_str(&format!("Origin: {origin}\r\n"));
    }
    if let Some(sid) = sid {
        req.push_str(&format!("Cookie: sid={sid}\r\n"));
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    if !body.is_empty() || !["GET", "HEAD"].contains(&method) {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut raw))
        .await
        .expect("an answer within 30 s")
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let lower = head.to_ascii_lowercase();
    let rest = if lower.contains("transfer-encoding: chunked") {
        unchunk(rest)
    } else {
        rest.to_owned()
    };
    let sid = head.lines().find_map(|l| {
        let l = l
            .strip_prefix("set-cookie: ")
            .or(l.strip_prefix("Set-Cookie: "))?;
        let v = l.strip_prefix("sid=")?;
        Some(v.split(';').next().unwrap_or("").to_owned())
    });
    Resp {
        status,
        body: serde_json::from_str(&rest).unwrap_or(Value::Null),
        sid,
    }
}

fn unchunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
    out
}

async fn get(addr: SocketAddr, path: &str, sid: &str) -> Resp {
    http(addr, "GET", path, Some(sid), Some(ORIGIN), None).await
}

async fn send(addr: SocketAddr, method: &str, path: &str, sid: &str, body: Value) -> Resp {
    http(addr, method, path, Some(sid), Some(ORIGIN), Some(body)).await
}

const PASSWORD: &str = "correct horse battery staple";

/// Signs up `username` born in `birth_month`; the session token and the user id.
async fn signup_born(addr: SocketAddr, username: &str, birth_month: &str) -> (String, String) {
    let resp = signup_answer(addr, username, birth_month).await;
    let id = resp.body["me"]["user"]["id"].as_str().unwrap().to_owned();
    (resp.sid.unwrap(), id)
}

/// The whole 201 of a password sign up; the same request again within the resume window resumes
/// it.
async fn signup_answer(addr: SocketAddr, username: &str, birth_month: &str) -> Resp {
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let body = json!({
        "username": username,
        "password": PASSWORD,
        "birth_month": birth_month,
        "terms_version": 1,
        "invite_code": null,
        "identity": {
            "identity_key": b64(&[7u8; 32]),
            "escrow": b64(&[9u8; 48]),
            "escrow_salt": b64(&[5u8; 16]),
        },
    });
    let resp = http(
        addr,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(ORIGIN),
        Some(body),
    )
    .await;
    assert_eq!(resp.status, 201, "{resp:?}");
    resp
}

async fn signup(addr: SocketAddr, username: &str) -> (String, String) {
    signup_born(addr, username, "1990-05").await
}

async fn login(addr: SocketAddr, username: &str, password: &str) -> String {
    let resp = http(
        addr,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(ORIGIN),
        Some(json!({"username": username, "password": password})),
    )
    .await;
    assert_eq!(resp.status, 200, "{resp:?}");
    resp.sid.unwrap()
}

async fn follow(addr: SocketAddr, sid: &str, user: &str) {
    let r = send(
        addr,
        "PUT",
        &format!("/api/v1/users/{user}/follow"),
        sid,
        json!({}),
    )
    .await;
    assert_eq!(r.status, 200, "{r:?}");
}

/// Uploads the fixture photo for `purpose` and completes it; the media id.
async fn upload(addr: SocketAddr, sid: &str, purpose: &str, file: &str, ctype: &str) -> String {
    let bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(file),
    )
    .unwrap();
    let created = send(
        addr,
        "POST",
        "/api/v1/uploads",
        sid,
        json!({"purpose": purpose, "byte_size": bytes.len(), "content_type": ctype}),
    )
    .await;
    assert_eq!(created.status, 201, "{created:?}");
    let upload = created.body["upload_id"].as_str().unwrap().to_owned();
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "PUT /api/v1/uploads/{upload} HTTP/1.1\r\nHost: app.test\r\nConnection: close\r\n\
         Origin: {ORIGIN}\r\nCookie: sid={sid}\r\nUpload-Offset: 0\r\n\
         Content-Type: application/offset+octet-stream\r\nContent-Length: {}\r\n\r\n",
        bytes.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(&bytes).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    assert!(
        raw.starts_with(b"HTTP/1.1 204"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    let done = send(
        addr,
        "POST",
        &format!("/api/v1/uploads/{upload}/complete"),
        sid,
        json!({}),
    )
    .await;
    assert_eq!(done.status, 202, "{done:?}");
    done.body["media"]["id"].as_str().unwrap().to_owned()
}

async fn photo(addr: SocketAddr, sid: &str) -> String {
    upload(
        addr,
        sid,
        "post_image",
        "images/landscape.jpg",
        "image/jpeg",
    )
    .await
}

/// Creates a post of `kind` on `media`; the post id.
async fn post(addr: SocketAddr, sid: &str, kind: &str, media: &str) -> String {
    let r = send(
        addr,
        "POST",
        "/api/v1/posts",
        sid,
        json!({"kind": kind, "caption": "", "media_ids": [media]}),
    )
    .await;
    assert_eq!(r.status, 201, "{r:?}");
    r.body["id"].as_str().unwrap().to_owned()
}

async fn until<F, Fut>(what: &str, limit: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what} within {limit:?}");
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Waits until `post` is published.
async fn published(env: &Env, post: &str) {
    until("the post is published", SETTLE_LIMIT, || async {
        env.scalar(&format!(
            "SELECT count(*) FROM posts WHERE id = {post} AND state = 1"
        ))
        .await
            == 1
    })
    .await;
}

// The WebSocket client: masked frames, the close code of the server's close frame.

const MASK: [u8; 4] = [1, 2, 3, 4];

fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0x80 | op];
    let len = payload.len();
    if len < 126 {
        v.push(0x80 | u8::try_from(len).unwrap());
    } else {
        v.push(0x80 | 126);
        v.extend(u16::try_from(len).unwrap().to_be_bytes());
    }
    v.extend(MASK);
    v.extend(payload.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
    v
}

async fn read_frame(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.ok()?;
    let mut len = u64::from(h[1] & 0x7f);
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b).await.ok()?;
        len = u64::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        s.read_exact(&mut b).await.ok()?;
        len = u64::from_be_bytes(b);
    }
    let mut p = vec![0u8; usize::try_from(len).ok()?];
    s.read_exact(&mut p).await.ok()?;
    Some((h[0] & 0x0f, p))
}

/// The upgrade answer's status line and the stream, after `hello` with `device`.
async fn ws_open(
    addr: SocketAddr,
    sid: Option<&str>,
    origin: &str,
    device: Option<&str>,
) -> (String, TcpStream) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "GET /api/v1/ws HTTP/1.1\r\nHost: app.test\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: sn.v1\r\nOrigin: {origin}\r\n"
    );
    if let Some(sid) = sid {
        req.push_str(&format!("Cookie: sid={sid}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).await.unwrap() == 0 {
            break;
        }
        head.push(b[0]);
    }
    let status = String::from_utf8_lossy(&head)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    if status.starts_with("HTTP/1.1 101") {
        let hello = json!({"t": "hello", "device_id": device}).to_string();
        s.write_all(&frame(1, hello.as_bytes())).await.unwrap();
    }
    (status, s)
}

/// A socket of `sid` let in: upgraded, and `ready` read.
async fn ws_ready(addr: SocketAddr, sid: &str) -> TcpStream {
    let (status, mut s) = ws_open(addr, Some(sid), ORIGIN, None).await;
    assert!(status.starts_with("HTTP/1.1 101"), "{status}");
    let (op, payload) = tokio::time::timeout(Duration::from_secs(15), read_frame(&mut s))
        .await
        .expect("ready within 15 s")
        .expect("a frame");
    assert_eq!(op, 1);
    assert!(
        String::from_utf8_lossy(&payload).contains("ready"),
        "{}",
        String::from_utf8_lossy(&payload)
    );
    s
}

/// The code of the server's close frame within `limit`; None at end of stream without one.
async fn close_code(s: &mut TcpStream, limit: Duration) -> Option<u16> {
    tokio::time::timeout(limit, async {
        loop {
            match read_frame(s).await? {
                (8, p) if p.len() >= 2 => return Some(u16::from_be_bytes([p[0], p[1]])),
                (8, _) => return Some(1005),
                _ => {}
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no close within {limit:?}"))
}

/// Whether the socket is still open after `wait`: nothing but pings arrived.
async fn still_open(s: &mut TcpStream, wait: Duration) -> bool {
    let read = tokio::time::timeout(wait, async {
        loop {
            match read_frame(s).await {
                Some((9 | 10 | 1, _)) => {}
                other => return other,
            }
        }
    })
    .await;
    read.is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ws_without_device_until_chat() {
    let Some(env) = Env::new("ws-device").await else {
        return;
    };
    let (sid, _) = signup(env.addr, "ana").await;
    // No device: let in.
    let mut plain = ws_ready(env.addr, &sid).await;
    // A device: no device can be certified before chat, so 4003.
    let (status, mut named) = ws_open(env.addr, Some(&sid), ORIGIN, Some("123")).await;
    assert!(status.starts_with("HTTP/1.1 101"), "{status}");
    assert_eq!(close_code(&mut named, PUSHED_CLOSE).await, Some(4003));
    // Signed out, or from a foreign page: refused before any upgrade.
    let (status, _) = ws_open(env.addr, None, ORIGIN, None).await;
    assert!(status.starts_with("HTTP/1.1 401"), "{status}");
    let (status, _) = ws_open(env.addr, Some(&sid), FOREIGN, None).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert!(still_open(&mut plain, Duration::from_millis(500)).await);
    env.finish().await;
}

/// The server closes at once the sockets of the sessions it ends: 4002 on logout, on a revoked
/// session and on a password change (for the other sessions only), and 4005 for an account
/// pending deletion, which no route requests yet, at the hub's next check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ended_sessions_close_their_sockets() {
    let Some(env) = Env::new("ws-ends").await else {
        return;
    };
    let addr = env.addr;
    let (first, ana) = signup(addr, "ana").await;

    // Logout.
    let other = login(addr, "ana", PASSWORD).await;
    let mut ws = ws_ready(addr, &other).await;
    let r = send(addr, "POST", "/api/v1/auth/logout", &other, json!({})).await;
    assert_eq!(r.status, 204, "{r:?}");
    assert_eq!(close_code(&mut ws, PUSHED_CLOSE).await, Some(4002));

    // A revoked session.
    let other = login(addr, "ana", PASSWORD).await;
    let mut ws = ws_ready(addr, &other).await;
    let sessions = get(addr, "/api/v1/me/sessions", &first).await;
    let revoked = sessions
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["current"] == false)
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .unwrap();
    let r = http(
        addr,
        "DELETE",
        &format!("/api/v1/me/sessions/{revoked}"),
        Some(&first),
        Some(ORIGIN),
        None,
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    assert_eq!(close_code(&mut ws, PUSHED_CLOSE).await, Some(4002));

    // A password change keeps the caller's session and its socket.
    let other = login(addr, "ana", PASSWORD).await;
    let mut theirs = ws_ready(addr, &other).await;
    let mut own = ws_ready(addr, &first).await;
    let r = send(
        addr,
        "POST",
        "/api/v1/me/password",
        &first,
        json!({"current_password": PASSWORD, "new_password": "a new and longer passphrase"}),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    assert_eq!(close_code(&mut theirs, PUSHED_CLOSE).await, Some(4002));
    assert!(still_open(&mut own, Duration::from_secs(1)).await);

    // A deletion request: 4005 at the next check.
    let mut conn = env.state.pool.acquire().await.unwrap();
    let due = time::OffsetDateTime::now_utc() + time::Duration::days(30);
    env.state
        .accounts
        .mark_pending_deletion(&mut conn, ana.parse().unwrap(), due)
        .await
        .unwrap();
    drop(conn);
    assert_eq!(
        close_code(&mut own, Duration::from_secs(45)).await,
        Some(4005)
    );
    env.finish().await;
}

/// A password change closes the socket of a session that started after the layer could have
/// looked: the session is made to appear while the change waits for the user's row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn password_change_closes_a_session_opened_meanwhile() {
    let Some(env) = Env::new("ws-meanwhile").await else {
        return;
    };
    let addr = env.addr;
    let (first, ana) = signup(addr, "ana").await;
    let (_, bea) = signup(addr, "bea").await;
    let late = login(addr, "ana", PASSWORD).await;
    let mut ws = ws_ready(addr, &late).await;
    let sessions = get(addr, "/api/v1/me/sessions", &late).await;
    let late_id = sessions
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["current"] == true)
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .unwrap();
    // Not ana's while the change starts: it stands for a session not yet signed in.
    env.scalar(&format!(
        "WITH u AS (UPDATE sessions SET user_id = {bea} WHERE id = {late_id} RETURNING 1) \
         SELECT count(*) FROM u"
    ))
    .await;
    // NO KEY UPDATE: the change's FOR UPDATE waits for it, the session's foreign key does not.
    let mut held = env.db.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM users WHERE id = {ana} FOR NO KEY UPDATE"
    )))
    .execute(&mut *held)
    .await
    .unwrap();
    let change = tokio::spawn(async move {
        send(
            addr,
            "POST",
            "/api/v1/me/password",
            &first,
            json!({"current_password": PASSWORD, "new_password": "a new and longer passphrase"}),
        )
        .await
    });
    until(
        "the change waits for the user's row",
        SETTLE_LIMIT,
        || async {
            env.scalar("SELECT count(*) FROM pg_locks WHERE NOT granted")
                .await
                > 0
        },
    )
    .await;
    // The session is ana's again before the change takes the row, and the change ends it.
    env.scalar(&format!(
        "WITH u AS (UPDATE sessions SET user_id = {ana} WHERE id = {late_id} RETURNING 1) \
         SELECT count(*) FROM u"
    ))
    .await;
    held.rollback().await.unwrap();
    let r = change.await.unwrap();
    assert_eq!(r.status, 204, "{r:?}");
    assert_eq!(close_code(&mut ws, PUSHED_CLOSE).await, Some(4002));
    env.finish().await;
}

/// A passkey removal ends every other session of the user, whose sockets close with 4002, and
/// keeps the caller's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn passkey_removal_closes_the_other_sockets() {
    let Some(env) = Env::new("ws-passkey").await else {
        return;
    };
    let addr = env.addr;
    let (first, ana) = signup(addr, "ana").await;
    let other = login(addr, "ana", PASSWORD).await;
    let mut theirs = ws_ready(addr, &other).await;
    let mut own = ws_ready(addr, &first).await;
    // No authenticator here: the row stands for a passkey added before; credential id 01 02.
    env.exec(&format!(
        "INSERT INTO passkeys (credential_id, user_id, passkey) VALUES ('\\x0102', {ana}, '{{}}')"
    ))
    .await;
    let r = http(
        addr,
        "DELETE",
        "/api/v1/me/passkeys/AQI",
        Some(&first),
        Some(ORIGIN),
        Some(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    assert_eq!(close_code(&mut theirs, PUSHED_CLOSE).await, Some(4002));
    assert!(still_open(&mut own, Duration::from_secs(1)).await);
    env.finish().await;
}

/// What `build` wires from the configuration reaches the server: the hub's socket cap from
/// `[hub]`, ranked served as `feed.ranked_enabled` says, and the event log's partition job
/// enqueued and run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_wires_the_hub_keys_meta_and_jobs() {
    let Some(env) = Env::with("wired", |cfg| cfg.hub.max_connections = 1).await else {
        return;
    };
    let addr = env.addr;
    // One socket in the whole hub: the second is refused.
    let (ana, _) = signup(addr, "ana").await;
    let _first = ws_ready(addr, &ana).await;
    let (status, _) = ws_open(addr, Some(&ana), ORIGIN, None).await;
    assert!(!status.starts_with("HTTP/1.1 101"), "{status}");
    let meta = http(addr, "GET", "/api/v1/meta", None, Some(ORIGIN), None).await;
    assert_eq!(meta.body["ranked_enabled"], true, "{meta:?}");
    until(
        "events.partitions enqueued and done",
        SETTLE_LIMIT,
        || async {
            env.scalar("SELECT count(*) FROM jobs WHERE kind = 'events.partitions' AND state = 2")
                .await
                > 0
        },
    )
    .await;
    env.finish().await;
}

/// `[rank]` reaches the feed. Off, a ranked request is the stage 1 ranked feed; on with a model
/// folder that does not exist, the server still starts and answers the same request with the
/// chronological feed and counts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_wires_the_rank_table_and_a_missing_model_falls_back() {
    let Some(off) = Env::with("rank-off", |_| {}).await else {
        return;
    };
    let (ana, _) = signup(off.addr, "ana").await;
    let page = get(off.addr, "/api/v1/feed/home?mode=ranked", &ana).await;
    assert_eq!(page.body["mode"], "ranked", "{page:?}");
    off.finish().await;
    let Some(on) = Env::with("rank-on", |cfg| {
        cfg.rank.enabled = true;
        cfg.rank.model_dir = "this-folder-does-not-exist".to_owned();
        cfg.rank.value_model = Some(sn_core::ValueModelConfig {
            completion: 5.0,
            rewatch: 3.0,
            share: 4.5,
            comment: 13.5,
            save: 0.0,
            fast_skip: -2.0,
            not_interested: -50.0,
        });
    })
    .await
    else {
        return;
    };
    let (ana, _) = signup(on.addr, "ana").await;
    let page = get(on.addr, "/api/v1/feed/home?mode=ranked", &ana).await;
    assert_eq!(page.status, 200, "{page:?}");
    assert_eq!(page.body["mode"], "chronological", "{page:?}");
    let reels = get(on.addr, "/api/v1/feed/reels?mode=ranked", &ana).await;
    assert_eq!(reels.body["mode"], "popular", "{reels:?}");
    let plain = get(on.addr, "/api/v1/feed/home?mode=chronological", &ana).await;
    assert_eq!(plain.body["mode"], "chronological");
    on.finish().await;
}

/// The bus listeners and the event flusher run: a post published after the viewer's home was
/// cached reaches it through the feed listener, and a like reaches `engagement_events` within
/// the event flush interval and a margin.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn listeners_and_the_event_flusher_carry_events() {
    if !worker_is_snd("listeners_and_the_event_flusher_carry_events") {
        return;
    }
    let Some(env) = Env::new("listeners").await else {
        return;
    };
    let addr = env.addr;
    let (ana, ana_id) = signup(addr, "ana").await;
    let (bea, _) = signup(addr, "bea").await;
    follow(addr, &bea, &ana_id).await;
    let first = post(addr, &ana, "photo", &photo(addr, &ana).await).await;
    published(&env, &first).await;
    until("the first post in home", SETTLE_LIMIT, || async {
        ids(&get(addr, "/api/v1/feed/home", &bea).await.body).contains(&first)
    })
    .await;
    // Home is cached now; the next post reaches it only through the listener's fan out.
    let next = post(addr, &ana, "photo", &photo(addr, &ana).await).await;
    published(&env, &next).await;
    until(
        "the next post in the cached home",
        Duration::from_secs(5),
        || async { ids(&get(addr, "/api/v1/feed/home", &bea).await.body).contains(&next) },
    )
    .await;
    // A like counts as an engagement under the request id of the page that showed the post.
    let page = get(addr, "/api/v1/feed/home", &bea).await;
    let request_id = page.body["request_id"].as_str().unwrap().to_owned();
    let r = send(
        addr,
        "PUT",
        &format!("/api/v1/posts/{next}/like"),
        &bea,
        json!({ "request_id": request_id }),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    let bound = Duration::from_millis(env.state.cfg.feed.event_flush_ms) + FLUSH_MARGIN;
    until("the like in engagement_events", bound, || async {
        env.scalar(&format!(
            "SELECT count(*) FROM engagement_events WHERE post_id = {next}"
        ))
        .await
            > 0
    })
    .await;
    env.finish().await;
}

/// A recovery ends every other session of the account, and their sockets close with 4002.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_closes_the_other_sockets() {
    let Some(env) = Env::new("ws-recover").await else {
        return;
    };
    let addr = env.addr;
    let first = signup_answer(addr, "ana", "1990-05").await;
    let code = first.body["recovery_codes"][0].as_str().unwrap().to_owned();
    let other = login(addr, "ana", PASSWORD).await;
    let mut ws = ws_ready(addr, &other).await;
    let r = http(
        addr,
        "POST",
        "/api/v1/auth/recover",
        None,
        Some(ORIGIN),
        Some(json!({
            "username": "ana",
            "recovery_code": code,
            "new_password": "a new and longer passphrase",
        })),
    )
    .await;
    assert_eq!(r.status, 200, "{r:?}");
    assert_eq!(close_code(&mut ws, PUSHED_CLOSE).await, Some(4002));
    env.finish().await;
}

/// A resumed sign up ends every session of the account, the first attempt's included, and their
/// sockets close with 4002.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signup_resume_closes_the_sockets() {
    let Some(env) = Env::new("ws-resume").await else {
        return;
    };
    let addr = env.addr;
    let (first, _) = signup(addr, "ana").await;
    let mut ws = ws_ready(addr, &first).await;
    let again = signup_answer(addr, "ana", "1990-05").await;
    assert_ne!(again.sid.as_deref(), Some(first.as_str()));
    assert_eq!(close_code(&mut ws, PUSHED_CLOSE).await, Some(4002));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn feed_modes_end_to_end() {
    if !worker_is_snd("feed_modes_end_to_end") {
        return;
    }
    let Some(env) = Env::new("feed-modes").await else {
        return;
    };
    let addr = env.addr;
    let (ana, ana_id) = signup(addr, "ana").await;
    let (bea, _) = signup(addr, "bea").await;
    let (kid, _) = signup_born(addr, "kid", "2009-06").await;
    follow(addr, &bea, &ana_id).await;
    follow(addr, &kid, &ana_id).await;
    let media = photo(addr, &ana).await;
    let p = post(addr, &ana, "photo", &media).await;
    published(&env, &p).await;
    // The story goes to the tray, never to home.
    let story_media = photo(addr, &ana).await;
    let story = post(addr, &ana, "story", &story_media).await;
    published(&env, &story).await;

    for mode in ["chronological", "ranked"] {
        let path = format!("/api/v1/feed/home?mode={mode}");
        until(
            &format!("the post in {mode} home"),
            SETTLE_LIMIT,
            || async { ids(&get(addr, &path, &bea).await.body).contains(&p) },
        )
        .await;
        let page = get(addr, &path, &bea).await;
        assert_eq!(page.status, 200, "{page:?}");
        assert_eq!(page.body["mode"], mode, "{page:?}");
        assert_eq!(page.body["request_id"].as_str().unwrap().len(), 32);
        assert!(!ids(&page.body).contains(&story), "{page:?}");
    }
    // Without a mode, the user's default.
    let page = get(addr, "/api/v1/feed/home", &bea).await;
    assert_eq!(page.status, 200, "{page:?}");
    // A minor gets chronological and is refused ranked.
    let r = get(addr, "/api/v1/feed/home?mode=ranked", &kid).await;
    assert_eq!(r.status, 422, "{r:?}");
    let r = get(addr, "/api/v1/feed/home?mode=chronological", &kid).await;
    assert!(ids(&r.body).contains(&p), "{r:?}");
    let r = get(addr, "/api/v1/feed/home?mode=sideways", &bea).await;
    assert_eq!(r.status, 422, "{r:?}");
    // The tray, from sn-social's read.
    let tray = get(addr, "/api/v1/stories/tray", &bea).await;
    assert_eq!(tray.status, 200, "{tray:?}");
    let entries = tray.body.as_array().unwrap();
    assert_eq!(entries.len(), 1, "{tray:?}");
    assert_eq!(entries[0]["user"]["username"], "ana");
    assert_eq!(entries[0]["story_count"], 1);
    for mode in ["ranked", "popular"] {
        let r = get(addr, &format!("/api/v1/feed/reels?mode={mode}"), &bea).await;
        assert_eq!(r.status, 200, "{r:?}");
    }
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn views_update_counters() {
    if !worker_is_snd("views_update_counters") {
        return;
    }
    let Some(env) = Env::new("views").await else {
        return;
    };
    let addr = env.addr;
    let (ana, ana_id) = signup(addr, "ana").await;
    let (bea, _) = signup(addr, "bea").await;
    follow(addr, &bea, &ana_id).await;
    let media = photo(addr, &ana).await;
    let p = post(addr, &ana, "photo", &media).await;
    published(&env, &p).await;
    let path = "/api/v1/feed/home?mode=chronological";
    until("the post in home", SETTLE_LIMIT, || async {
        ids(&get(addr, path, &bea).await.body).contains(&p)
    })
    .await;
    let page = get(addr, path, &bea).await;
    let request_id = page.body["request_id"].as_str().unwrap().to_owned();
    let item = |completed: bool| {
        json!({"request_id": request_id, "post_id": p, "position": 0, "dwell_ms": 2500,
               "watch_ms": null, "video_duration_ms": null, "completed": completed})
    };
    let r = send(
        addr,
        "POST",
        "/api/v1/events/views",
        &bea,
        // A post counts once per request id: the repeat is accepted and ignored.
        json!({"items": [item(true), item(false)]}),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    until("the views reach post_counters", SETTLE_LIMIT, || async {
        env.scalar(&format!(
            "SELECT coalesce((SELECT view_count * 10 + completion_count FROM post_counters \
             WHERE post_id = {p}), 0)"
        ))
        .await
            == 11
    })
    .await;
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stream_counters_end_to_end() {
    if !worker_is_snd("stream_counters_end_to_end") {
        return;
    }
    let Some(env) = Env::new("stream").await else {
        return;
    };
    let addr = env.addr;
    let (ana, _) = signup(addr, "ana").await;
    let (bea, _) = signup(addr, "bea").await;
    let (cea, _) = signup(addr, "cea").await;
    let media = photo(addr, &ana).await;
    let p = post(addr, &ana, "photo", &media).await;
    published(&env, &p).await;
    // The stream is a second client's: cea watches, bea likes.
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/v1/stream/counters?post_ids={p} HTTP/1.1\r\nHost: app.test\r\n\
         Origin: {ORIGIN}\r\nCookie: sid={cea}\r\nAccept: text/event-stream\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let r = send(
        addr,
        "PUT",
        &format!("/api/v1/posts/{p}/like"),
        &bea,
        json!({"request_id": null}),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    // The stream adds the deltas not yet written, so it shows the like without the flusher; the
    // table has it only once the counter flusher has run, within its interval and a margin.
    let bound = Duration::from_millis(env.state.cfg.feed.counter_flush_ms) + FLUSH_MARGIN;
    until("the like reaches post_counters", bound, || async {
        env.scalar(&format!(
            "SELECT coalesce((SELECT like_count FROM post_counters WHERE post_id = {p}), 0)"
        ))
        .await
            == 1
    })
    .await;
    let mut seen = String::new();
    // One event line of the post with one like, whatever the order of its fields.
    let liked = |seen: &str| {
        seen.lines().any(|l| {
            l.starts_with("data: ")
                && l.contains(&format!("\"post_id\":\"{p}\""))
                && l.contains("\"likes\":1")
        })
    };
    let read = tokio::time::timeout(Duration::from_secs(15), async {
        let mut buf = [0u8; 4096];
        while !liked(&seen) {
            let n = s.read(&mut buf).await.unwrap();
            assert!(n > 0, "the stream ended: {seen}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    })
    .await;
    assert!(read.is_ok(), "no counts event within 15 s: {seen}");
    assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
    assert!(seen.contains("event: counts"), "{seen}");
    env.finish().await;
}

/// No restricted post or author reaches a feed, whatever was cached before the restriction.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn feed_serves_nothing_restricted() {
    if !worker_is_snd("feed_serves_nothing_restricted") {
        return;
    }
    let Some(env) = Env::new("restricted").await else {
        return;
    };
    let addr = env.addr;
    let (ana, ana_id) = signup(addr, "ana").await;
    let (cea, cea_id) = signup(addr, "cea").await;
    let (bea, _) = signup(addr, "bea").await;
    follow(addr, &bea, &ana_id).await;
    follow(addr, &bea, &cea_id).await;
    let a = post(addr, &ana, "photo", &photo(addr, &ana).await).await;
    let c = post(addr, &cea, "photo", &photo(addr, &cea).await).await;
    published(&env, &a).await;
    published(&env, &c).await;
    for mode in ["chronological", "ranked"] {
        let path = format!("/api/v1/feed/home?mode={mode}");
        until(
            &format!("both posts in {mode} home"),
            SETTLE_LIMIT,
            || async {
                let got = ids(&get(addr, &path, &bea).await.body);
                got.contains(&a) && got.contains(&c)
            },
        )
        .await;
    }
    // The author restricted, and the other post restricted on its own.
    env.exec(&format!(
        "UPDATE users SET restricted = true WHERE id = {ana_id}"
    ))
    .await;
    env.exec(&format!(
        "UPDATE posts SET restricted = true WHERE id = {c}"
    ))
    .await;
    for mode in ["chronological", "ranked"] {
        let page = get(addr, &format!("/api/v1/feed/home?mode={mode}"), &bea).await;
        assert_eq!(page.status, 200, "{page:?}");
        let got = ids(&page.body);
        assert!(!got.contains(&a) && !got.contains(&c), "{mode}: {got:?}");
    }
    for mode in ["ranked", "popular"] {
        let page = get(addr, &format!("/api/v1/feed/reels?mode={mode}"), &bea).await;
        let got = ids(&page.body);
        assert!(!got.contains(&a) && !got.contains(&c), "{mode}: {got:?}");
    }
    env.finish().await;
}

/// Home in both modes leaves out a post the viewer marked not interested and every post of an
/// author in a block with the viewer, through the assembled server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_hides_not_interested_and_blocked() {
    if !worker_is_snd("home_hides_not_interested_and_blocked") {
        return;
    }
    let Some(env) = Env::new("hidden").await else {
        return;
    };
    let addr = env.addr;
    let (ana, ana_id) = signup(addr, "ana").await;
    let (cea, cea_id) = signup(addr, "cea").await;
    let (bea, bea_id) = signup(addr, "bea").await;
    follow(addr, &bea, &ana_id).await;
    follow(addr, &bea, &cea_id).await;
    let kept = post(addr, &ana, "photo", &photo(addr, &ana).await).await;
    let unwanted = post(addr, &ana, "photo", &photo(addr, &ana).await).await;
    let blocked = post(addr, &cea, "photo", &photo(addr, &cea).await).await;
    for p in [&kept, &unwanted, &blocked] {
        published(&env, p).await;
    }
    // No block route is served yet: the row is written before bea's hidden set is first read.
    env.exec(&format!(
        "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({cea_id}, {bea_id})"
    ))
    .await;
    let r = send(
        addr,
        "POST",
        &format!("/api/v1/posts/{unwanted}/not-interested"),
        &bea,
        json!({"request_id": null}),
    )
    .await;
    assert_eq!(r.status, 204, "{r:?}");
    for mode in ["chronological", "ranked"] {
        let path = format!("/api/v1/feed/home?mode={mode}");
        until(
            &format!("the kept post in {mode} home"),
            SETTLE_LIMIT,
            || async { ids(&get(addr, &path, &bea).await.body).contains(&kept) },
        )
        .await;
        let got = ids(&get(addr, &path, &bea).await.body);
        assert!(
            !got.contains(&unwanted),
            "{mode}: not interested shown: {got:?}"
        );
        assert!(
            !got.contains(&blocked),
            "{mode}: blocked author shown: {got:?}"
        );
    }
    env.finish().await;
}

/// Every route mounted with the wiring: signed out 401, a write from a foreign page 403, another
/// user's request id 422, ranked for a minor 422.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_routes_refuse_who_may_not() {
    let Some(env) = Env::new("authz").await else {
        return;
    };
    let addr = env.addr;
    let (ana, _) = signup(addr, "ana").await;
    let (bea, _) = signup(addr, "bea").await;
    let (kid, _) = signup_born(addr, "kid", "2009-06").await;
    let reads = [
        "/api/v1/feed/home",
        "/api/v1/feed/home?mode=ranked",
        "/api/v1/feed/reels",
        "/api/v1/stories/tray",
        "/api/v1/stream/counters?post_ids=1",
    ];
    for path in reads {
        let r = http(addr, "GET", path, None, Some(ORIGIN), None).await;
        assert_eq!(r.status, 401, "{path}: {r:?}");
    }
    let (status, _) = ws_open(addr, None, ORIGIN, None).await;
    assert!(status.starts_with("HTTP/1.1 401"), "{status}");
    let views = |rid: &str| {
        json!({"items": [{"request_id": rid, "post_id": "1", "position": 0, "dwell_ms": 1000,
                          "watch_ms": null, "video_duration_ms": null, "completed": false}]})
    };
    let r = http(
        addr,
        "POST",
        "/api/v1/events/views",
        None,
        Some(ORIGIN),
        Some(views(&"0".repeat(32))),
    )
    .await;
    assert_eq!(r.status, 401, "{r:?}");
    // A foreign page: refused before the session is read, signed in or not.
    let r = http(
        addr,
        "POST",
        "/api/v1/events/views",
        Some(&ana),
        Some(FOREIGN),
        Some(views(&"0".repeat(32))),
    )
    .await;
    assert_eq!(r.status, 403, "{r:?}");
    let r = http(
        addr,
        "GET",
        "/api/v1/stream/counters?post_ids=1",
        Some(&ana),
        Some(FOREIGN),
        None,
    )
    .await;
    assert_eq!(r.status, 403, "{r:?}");
    let (status, _) = ws_open(addr, Some(&ana), FOREIGN, None).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    // Ana's request id is not Bea's.
    let page = get(addr, "/api/v1/feed/home?mode=chronological", &ana).await;
    let rid = page.body["request_id"].as_str().unwrap().to_owned();
    let r = send(addr, "POST", "/api/v1/events/views", &bea, views(&rid)).await;
    assert_eq!(r.status, 422, "{r:?}");
    // A minor never gets ranked, on home or by default.
    let r = get(addr, "/api/v1/feed/home?mode=ranked", &kid).await;
    assert_eq!(r.status, 422, "{r:?}");
    let r = get(addr, "/api/v1/feed/home", &kid).await;
    assert_eq!(
        (r.status, r.body["mode"].as_str()),
        (200, Some("chronological")),
        "{r:?}"
    );
    env.finish().await;
}

/// A stop with a counter stream and a socket open ends far under the drain limit: the stream is
/// ended and the socket closed with 1001 before the drain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_with_a_stream_and_a_socket_open() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/wiring/stop").await else {
        return;
    };
    let root = scratch("stop");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let (bound, on_bound) = tokio::sync::oneshot::channel();
    let options = sn_server::ServeOptions {
        clock_wait_limit: None,
        bound: Some(bound),
    };
    let server = tokio::spawn(sn_server::serve_on(
        config(&root),
        db.app.clone(),
        stopped,
        options,
    ));
    let (addr, _) = tokio::time::timeout(Duration::from_secs(30), on_bound)
        .await
        .unwrap()
        .unwrap();
    let (sid, _) = signup(addr, "ana").await;
    let mut ws = ws_ready(addr, &sid).await;
    // A stream on a post id nobody can see stays open, sending keepalives.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/v1/stream/counters?post_ids=1 HTTP/1.1\r\nHost: app.test\r\n\
         Origin: {ORIGIN}\r\nCookie: sid={sid}\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf).await.unwrap();
    assert!(buf[..n].starts_with(b"HTTP/1.1 200"));
    // The stream's client keeps reading to its end, the socket's client answers the close.
    let reader = tokio::spawn(async move {
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest).await;
    });
    let started = Instant::now();
    let _ = stop.send(true);
    let code = close_code(&mut ws, Duration::from_secs(10)).await;
    let _ = ws.write_all(&frame(8, &1001u16.to_be_bytes())).await;
    tokio::time::timeout(Duration::from_secs(60), server)
        .await
        .expect("serve stops within 60 s")
        .unwrap()
        .unwrap();
    let took = started.elapsed();
    println!("stop with a stream and a socket open took {took:?}");
    assert_eq!(code, Some(1001));
    tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("the stream's connection ended")
        .unwrap();
    assert!(
        took < Duration::from_secs(10),
        "the stop took {took:?}, near the 30 s drain"
    );
    let _ = std::fs::remove_dir_all(&root);
}
