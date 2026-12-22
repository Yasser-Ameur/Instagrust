//! The harness the hub's tests share: axum's real server running `sn_hub::router`, a stand in for
//! the session layer, a chat side that records what reaches it, and a session check the test
//! steers.

#![allow(dead_code, reason = "each test binary uses part of the harness")]

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::{ConnectInfo, Request};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use sn_accounts::{CurrentUser, SessionContext, UserState};
use sn_core::{BoxFut, Id, Metrics, Role};
use sn_hub::{ClientFrame, CloseCode, EndReason, Hub, InboundHandler, ServerFrame, SessionCheck};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, ClientRequestBuilder, Message};

pub const ORIGIN: &str = "https://app.test";
pub const ADDR: &str = "203.0.113.7";

pub type Client = WebSocketStream<DuplexStream>;

pub fn id(n: i64) -> Id {
    Id::from_i64(n)
}

/// The session a test user opens with unless told otherwise: the user id plus one.
pub fn session_of(user: Id) -> Id {
    Id::from_i64(user.as_i64() + 1)
}

/// Accepts the server half of each pipe a test opens.
struct MemListener(mpsc::UnboundedReceiver<DuplexStream>);

impl axum::serve::Listener for MemListener {
    type Io = DuplexStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (DuplexStream, SocketAddr) {
        match self.0.recv().await {
            Some(io) => (io, SocketAddr::from(([127, 0, 0, 1], 1))),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(SocketAddr::from(([127, 0, 0, 1], 0)))
    }
}

/// The chat side: accepts the devices listed per user and records what reaches it.
pub struct Fake {
    pub owned: Mutex<HashMap<Id, HashSet<Id>>>,
    frames: mpsc::UnboundedSender<(Id, Option<Id>, ClientFrame)>,
    disconnects: mpsc::UnboundedSender<(Id, Option<Id>)>,
    pub hang_connect: AtomicBool,
    /// on_connect waits this long before it answers.
    pub connect_delay: Mutex<Duration>,
    pub hang_frame: AtomicBool,
    pub panic_frame: AtomicBool,
    /// on_frame takes this long after it records the frame.
    pub frame_delay: Mutex<Duration>,
    pub panic_connect: AtomicBool,
    pub hang_disconnect: AtomicBool,
    pub panic_disconnect: AtomicBool,
    /// on_connect of this user calls `Hub::close_user` on itself, then accepts.
    pub close_self_on_connect: Mutex<Option<Id>>,
    pub hub: OnceLock<Hub>,
}

impl InboundHandler for Fake {
    fn on_connect<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
    ) -> BoxFut<'a, Result<(), CloseCode>> {
        Box::pin(async move {
            if self.hang_connect.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            assert!(
                !self.panic_connect.load(Ordering::SeqCst),
                "on_connect panics, as the test asked"
            );
            let delay = *self.connect_delay.lock().unwrap();
            tokio::time::sleep(delay).await;
            if *self.close_self_on_connect.lock().unwrap() == Some(user.user_id) {
                self.hub.get().unwrap().close_user(user.user_id);
            }
            let Some(device) = device_id else {
                return Ok(());
            };
            let owned = self.owned.lock().unwrap();
            match owned.get(&user.user_id) {
                Some(devices) if devices.contains(&device) => Ok(()),
                _ => Err(CloseCode::FORBIDDEN_DEVICE),
            }
        })
    }

    fn on_frame<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
        frame: ClientFrame,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let _ = self.frames.send((user.user_id, device_id, frame));
            assert!(
                !self.panic_frame.load(Ordering::SeqCst),
                "on_frame panics, as the test asked"
            );
            let delay = *self.frame_delay.lock().unwrap();
            tokio::time::sleep(delay).await;
            if self.hang_frame.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
        })
    }

    fn on_disconnect<'a>(&'a self, user_id: Id, device_id: Option<Id>) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let _ = self.disconnects.send((user_id, device_id));
            if self.hang_disconnect.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            assert!(
                !self.panic_disconnect.load(Ordering::SeqCst),
                "the handler's on_disconnect panics"
            );
        })
    }
}

/// The session check the test steers: ended sessions, and a mode.
#[derive(Default)]
pub struct Sessions {
    pub ended: Mutex<HashSet<Id>>,
    /// Sessions whose account is pending deletion: the check gives that reason.
    pub pending: Mutex<HashSet<Id>>,
    /// 0 answers, 1 fails, 2 never answers.
    pub mode: AtomicU8,
    pub calls: Mutex<Vec<Vec<Id>>>,
    /// Calls running now, and the most that ever ran at once.
    pub in_flight: AtomicUsize,
    pub most_in_flight: AtomicUsize,
}

/// Counts one call as running until it is dropped, answered or not.
struct Running(Arc<Sessions>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub const ANSWER: u8 = 0;
pub const FAIL: u8 = 1;
pub const HANG: u8 = 2;
/// Panics on the next call, then answers.
pub const PANIC_ONCE: u8 = 3;
/// Answers after 6 s, past the hub's 5 s limit, as a stalled database would.
pub const STALL: u8 = 4;
/// Fails for a list of more than one session and answers a lone one, as a database that times
/// out only on large queries would.
pub const FAIL_LISTS: u8 = 5;
/// Fails for a lone session and answers a list, so hello checks fail while the clock's answer.
pub const FAIL_LONE: u8 = 6;
/// Answers as ANSWER does, after 2 s.
pub const SLOW_ANSWER: u8 = 7;
/// As FAIL_LISTS, but a list fails only after 6 s, past the hub's limit, as a large query that
/// times out would.
pub const SLOW_FAIL_LISTS: u8 = 8;

impl Sessions {
    pub fn end(&self, session: Id) {
        self.ended.lock().unwrap().insert(session);
    }

    pub fn end_pending(&self, session: Id) {
        self.pending.lock().unwrap().insert(session);
    }

    pub fn set_mode(&self, mode: u8) {
        self.mode.store(mode, Ordering::SeqCst);
    }

    pub fn calls(&self) -> Vec<Vec<Id>> {
        self.calls.lock().unwrap().clone()
    }

    /// The ended sessions among `ids`, with the reason of each.
    fn ended_among(&self, ids: Vec<Id>) -> Vec<(Id, EndReason)> {
        let ended = self.ended.lock().unwrap();
        let pending = self.pending.lock().unwrap();
        ids.into_iter()
            .filter_map(|s| {
                if pending.contains(&s) {
                    Some((s, EndReason::AccountPending))
                } else if ended.contains(&s) {
                    Some((s, EndReason::Ended))
                } else {
                    None
                }
            })
            .collect()
    }
}

fn check(sessions: Arc<Sessions>) -> SessionCheck {
    Arc::new(move |ids: Vec<Id>| {
        let sessions = sessions.clone();
        Box::pin(async move {
            sessions.calls.lock().unwrap().push(ids.clone());
            let now = sessions.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            sessions.most_in_flight.fetch_max(now, Ordering::SeqCst);
            let _running = Running(sessions.clone());
            match sessions.mode.load(Ordering::SeqCst) {
                FAIL_LISTS if ids.len() > 1 => Err("the large query timed out".to_owned()),
                FAIL_LONE if ids.len() == 1 => Err("the lone query timed out".to_owned()),
                SLOW_FAIL_LISTS if ids.len() > 1 => {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    Err("the large query timed out".to_owned())
                }
                ANSWER | FAIL_LISTS | FAIL_LONE | SLOW_FAIL_LISTS => Ok(sessions.ended_among(ids)),
                SLOW_ANSWER => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(sessions.ended_among(ids))
                }
                FAIL => Err("the database is down".to_owned()),
                STALL => {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    Ok(Vec::new())
                }
                PANIC_ONCE => {
                    sessions.mode.store(ANSWER, Ordering::SeqCst);
                    panic!("the session check panics, as the test asked");
                }
                _ => std::future::pending().await,
            }
        })
    })
}

/// Stands in for the session layer and the server's connect info: `x-test-user` holds
/// "<user id> <session id>", `x-test-addr` the TCP peer's address.
async fn fake_session(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            let mut parts = s.split(' ');
            let user_id: Id = parts.next().unwrap().parse().unwrap();
            let session_id: Id = parts.next().unwrap().parse().unwrap();
            CurrentUser {
                user_id,
                dense_id: 1,
                session_id,
                session_created_at: time::OffsetDateTime::UNIX_EPOCH,
                role: Role::User,
                is_minor: false,
                state: UserState::Active,
            }
        });
    req.extensions_mut().insert(SessionContext { user });
    if let Some(ip) = req
        .headers()
        .get("x-test-addr")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.parse::<IpAddr>().unwrap())
    {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip, 40_000)));
    }
    next.run(req).await
}

pub struct Env {
    pub hub: Hub,
    pub metrics: Metrics,
    pub fake: Arc<Fake>,
    pub sessions: Arc<Sessions>,
    pipes: mpsc::UnboundedSender<DuplexStream>,
    pub frames: mpsc::UnboundedReceiver<(Id, Option<Id>, ClientFrame)>,
    pub disconnects: mpsc::UnboundedReceiver<(Id, Option<Id>)>,
    /// The client ends of raw requests, kept open for the test's life.
    kept: Mutex<Vec<DuplexStream>>,
}

/// The parts of the app every server of a test shares.
pub fn parts(max_connections: usize) -> (Env, axum::Router) {
    parts_with(sn_hub::HubConfig::new(max_connections, 10).unwrap())
}

/// The parts of a server whose hub takes `config`.
pub fn parts_with(config: sn_hub::HubConfig) -> (Env, axum::Router) {
    let metrics = Metrics::new();
    let sessions = Arc::new(Sessions::default());
    let hub = Hub::new(metrics.clone(), ORIGIN, check(sessions.clone()), config);
    let (frames_tx, frames) = mpsc::unbounded_channel();
    let (disc_tx, disconnects) = mpsc::unbounded_channel();
    let fake = Arc::new(Fake {
        owned: Mutex::new(HashMap::new()),
        frames: frames_tx,
        disconnects: disc_tx,
        hang_connect: AtomicBool::new(false),
        connect_delay: Mutex::new(Duration::ZERO),
        hang_frame: AtomicBool::new(false),
        panic_frame: AtomicBool::new(false),
        frame_delay: Mutex::new(Duration::ZERO),
        panic_connect: AtomicBool::new(false),
        hang_disconnect: AtomicBool::new(false),
        panic_disconnect: AtomicBool::new(false),
        close_self_on_connect: Mutex::new(None),
        hub: OnceLock::new(),
    });
    let _ = fake.hub.set(hub.clone());
    let app = sn_hub::router::<Hub>(fake.clone())
        .with_state(hub.clone())
        .layer(from_fn(fake_session));
    let (pipes, _) = mpsc::unbounded_channel();
    (
        Env {
            hub,
            metrics,
            fake,
            sessions,
            pipes,
            frames,
            disconnects,
            kept: Mutex::new(Vec::new()),
        },
        app,
    )
}

pub fn start() -> Env {
    start_with_max(sn_hub::DEFAULT_MAX_CONNECTIONS)
}

/// A server over in-memory pipes; must run inside a Tokio runtime.
pub fn start_with_max(max_connections: usize) -> Env {
    start_with(sn_hub::HubConfig::new(max_connections, 10).unwrap())
}

/// A server over in-memory pipes whose hub takes `config`; must run inside a Tokio runtime.
pub fn start_with(config: sn_hub::HubConfig) -> Env {
    let (mut env, app) = parts_with(config);
    let (pipes, rx) = mpsc::unbounded_channel();
    env.pipes = pipes;
    tokio::spawn(axum::serve(MemListener(rx), app.into_make_service()).into_future());
    env
}

/// What one test socket presents at the upgrade.
pub struct Open<'a> {
    pub user: Option<Id>,
    pub session: Option<Id>,
    pub addr: &'a str,
    pub forwarded: Option<&'a str>,
    pub origins: &'a [&'a str],
    pub pipe_bytes: usize,
}

impl Open<'_> {
    pub fn user(user: Id) -> Open<'static> {
        Open {
            user: Some(user),
            session: None,
            addr: ADDR,
            forwarded: None,
            origins: &[ORIGIN],
            pipe_bytes: 64 * 1024,
        }
    }
}

impl Env {
    pub fn own(&self, user: Id, device: Id) {
        self.fake
            .owned
            .lock()
            .unwrap()
            .entry(user)
            .or_default()
            .insert(device);
    }

    /// Opens a socket; Err holds the status of a refused upgrade.
    pub async fn open_with(&self, o: Open<'_>) -> Result<Client, u16> {
        let (client_io, server_io) = tokio::io::duplex(o.pipe_bytes);
        self.pipes.send(server_io).unwrap();
        let mut req = ClientRequestBuilder::new("ws://hub.test/ws".parse().unwrap())
            .with_sub_protocol("sn.v1")
            .with_header("x-test-addr", o.addr);
        if let Some(user) = o.user {
            let session = o.session.unwrap_or_else(|| session_of(user));
            req = req.with_header("x-test-user", format!("{user} {session}"));
        }
        if let Some(f) = o.forwarded {
            req = req.with_header("X-Forwarded-For", f);
        }
        for origin in o.origins {
            req = req.with_header("Origin", *origin);
        }
        match tokio_tungstenite::client_async(req, client_io).await {
            Ok((ws, resp)) => {
                assert_eq!(
                    resp.headers()
                        .get("sec-websocket-protocol")
                        .map(|v| v.to_str().unwrap()),
                    Some("sn.v1")
                );
                Ok(ws)
            }
            Err(tungstenite::Error::Http(resp)) => Err(resp.status().as_u16()),
            Err(e) => panic!("handshake failed: {e}"),
        }
    }

    pub async fn open(&self, user: Id) -> Client {
        self.open_with(Open::user(user)).await.unwrap()
    }

    pub async fn open_session(&self, user: Id, session: Id) -> Client {
        self.open_with(Open {
            session: Some(session),
            ..Open::user(user)
        })
        .await
        .unwrap()
    }

    /// Opens a socket of `session` and says hello with no device; returns it after `ready`.
    pub async fn connect_session(&self, user: Id, session: Id) -> Client {
        let mut ws = self.open_session(user, session).await;
        hello(&mut ws, None).await;
        ws
    }

    /// Opens a socket and says hello with `device`; returns it after `ready`.
    pub async fn connect(&self, user: Id, device: Option<Id>) -> Client {
        let mut ws = self.open(user).await;
        hello(&mut ws, device).await;
        ws
    }

    /// Waits, a paused millisecond at a time, until the hub holds `n` sockets.
    pub async fn settle(&self, n: usize) {
        for _ in 0..200_000 {
            if self.hub.connection_count() == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!(
            "the hub holds {} sockets, not {n}",
            self.hub.connection_count()
        );
    }

    pub fn metric(&self, line: &str) -> bool {
        self.metrics.render().lines().any(|l| l == line)
    }
}

impl Env {
    /// Sends `request` as raw bytes and returns the status and the head of the answer.
    pub async fn raw(&self, request: &str) -> (u16, String) {
        let (mut client_io, server_io) = tokio::io::duplex(64 * 1024);
        self.pipes.send(server_io).unwrap();
        client_io.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            assert_eq!(
                client_io.read(&mut b).await.unwrap(),
                1,
                "the server hung up"
            );
            head.push(b[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let status = head[9..12].parse().unwrap();
        self.kept.lock().unwrap().push(client_io);
        (status, head.to_ascii_lowercase())
    }
}

/// An upgrade request as raw text, from the parts a test changes. `user` is the test user header
/// value, None for no session.
pub fn upgrade_request(method: &str, version: &str, user: Option<i64>, headers: &[&str]) -> String {
    let mut r = format!("{method} /ws {version}\r\nHost: hub.test\r\nx-test-addr: {ADDR}\r\n");
    if let Some(user) = user {
        r.push_str(&format!(
            "x-test-user: {} {}\r\n",
            id(user),
            session_of(id(user))
        ));
    }
    for h in headers {
        r.push_str(h);
        r.push_str("\r\n");
    }
    r.push_str("\r\n");
    r
}

/// The headers of a valid upgrade, each replaceable by a test.
pub const UPGRADE: [&str; 5] = [
    "Upgrade: websocket",
    "Connection: Upgrade",
    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
    "Sec-WebSocket-Version: 13",
    "Origin: https://app.test",
];

pub async fn send_json(ws: &mut Client, v: serde_json::Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}

pub async fn hello(ws: &mut Client, device: Option<Id>) {
    send_json(ws, serde_json::json!({"t": "hello", "device_id": device})).await;
    match next_frame(ws).await {
        ServerFrame::Ready { server_time } => {
            time::OffsetDateTime::parse(
                &server_time,
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap();
        }
        other => panic!("expected ready, got {other:?}"),
    }
}

/// What the server sent next: a frame, or the close code.
#[derive(Debug, PartialEq)]
pub enum Got {
    Frame(ServerFrame),
    Closed(Option<u16>),
}

/// Waits at most this long, on the test's clock, for anything from the server, so a hub that
/// strands a socket fails the test rather than hanging it.
pub const NEXT_BOUND: Duration = Duration::from_secs(30 * 60);

pub async fn next(ws: &mut Client) -> Got {
    loop {
        let got = tokio::time::timeout(NEXT_BOUND, ws.next())
            .await
            .expect("nothing from the server within 30 minutes");
        match got {
            Some(Ok(Message::Text(t))) => {
                return Got::Frame(serde_json::from_str(t.as_str()).unwrap());
            }
            Some(Ok(Message::Close(frame))) => {
                return Got::Closed(frame.map(|f| u16::from(f.code)));
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(other)) => panic!("unexpected message {other:?}"),
            Some(Err(_)) | None => return Got::Closed(None),
        }
    }
}

pub async fn next_frame(ws: &mut Client) -> ServerFrame {
    match next(ws).await {
        Got::Frame(f) => f,
        Got::Closed(code) => panic!("closed with {code:?} where a frame was expected"),
    }
}

/// Reads until the close frame, skipping frames, and returns its code.
pub async fn close_code(ws: &mut Client) -> Option<u16> {
    loop {
        if let Got::Closed(code) = next(ws).await {
            return code;
        }
    }
}
