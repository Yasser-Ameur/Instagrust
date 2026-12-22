#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, and each test file uses some of them"
)]

//! What the hardening tests share: users with real identities, objects written straight to the
//! tables so every relationship is set up in one statement, and a caller that names its peer
//! address. The application is the one `sn_api::build` assembles, called through its service.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, header};
use base64::Engine as _;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_api::App;
use tower::ServiceExt;

use crate::common::{Env, ORIGIN, PASSWORD, Resp};

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn unb64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

pub fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A birth month that makes the user 17 whatever today is: the January of 17 years ago, whose
/// last day is 16 years and 11 months or more in the past.
pub fn minor_month() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let year = 1970 + secs / 31_556_952;
    format!("{}-01", year - 17)
}

pub const ADULT_MONTH: &str = "1990-05";

/// A peer address on the documentation range, one per `n`, so a rule keyed by address sees
/// distinct senders.
pub fn peer(n: u32) -> SocketAddr {
    // Distinct numbers give distinct addresses: the last octet runs 1 to 254, never a host
    // that two numbers share, so a signup limit per address cannot trip on a collision.
    let n = n & 0x00ff_ffff;
    let c = u8::try_from(n % 254 + 1).unwrap_or(1);
    let rest = n / 254;
    let (a, b) = (
        u8::try_from(rest >> 8 & 0xff).unwrap_or(0),
        u8::try_from(rest & 0xff).unwrap_or(0),
    );
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, a, b, c)), 40_000)
}

pub const DEFAULT_PEER: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 40_000);

/// One request as the browser on the application's origin sends it, from `from`. Writes carry
/// the Origin header; `sid` is the session cookie.
pub async fn send(
    app: &App,
    from: SocketAddr,
    method: &str,
    path: &str,
    sid: Option<&str>,
    body: Option<Value>,
) -> Resp {
    send_with(app, from, method, path, sid, body, &[]).await
}

pub async fn send_with(
    app: &App,
    from: SocketAddr,
    method: &str,
    path: &str,
    sid: Option<&str>,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> Resp {
    let mut builder = Request::builder().method(method).uri(path);
    if !matches!(method, "GET" | "HEAD" | "OPTIONS") {
        builder = builder.header(header::ORIGIN, ORIGIN);
    }
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("sid={sid}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(from));
    let resp = app.clone().into_service().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    Resp {
        status,
        headers,
        bytes,
    }
}

/// A request from an address of its own, so no rule keyed by address ever sees two of them.
pub async fn call(
    app: &App,
    method: &str,
    path: &str,
    sid: Option<&str>,
    body: Option<Value>,
) -> Resp {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    send(app, peer(0x0800_0000 + n), method, path, sid, body).await
}

/// A user with the identity only their client knows.
pub struct Person {
    pub name: String,
    pub id: i64,
    pub seed: Vec<u8>,
    pub key: Vec<u8>,
    pub sid: String,
}

pub fn signup_json(name: &str, month: &str, key: &[u8], escrow: &Value) -> Value {
    json!({
        "username": name, "password": PASSWORD, "birth_month": month,
        "terms_version": 1, "invite_code": null,
        "identity": {"identity_key": b64(key), "escrow": escrow["escrow"], "escrow_salt": escrow["escrow_salt"]},
    })
}

/// Signs `name` up, born in `month`, with a fresh identity.
pub async fn person_born(app: &App, name: &str, month: &str) -> Person {
    let v: Value = serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
    let seed = unb64(v["seed"].as_str().unwrap());
    let key = unb64(v["public"].as_str().unwrap());
    let recovery = sn_mls::recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let escrow: Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(&seed, &recovery).unwrap()).unwrap();
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(signup_json(name, month, &key, &escrow)),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.text());
    let me = resp.json();
    let id = me["me"]["user"]["id"]
        .as_str()
        .or_else(|| me["me"]["id"].as_str())
        .unwrap_or_else(|| panic!("no user id in {}", me["me"]))
        .parse()
        .unwrap();
    Person {
        name: name.to_owned(),
        id,
        seed,
        key,
        sid: resp.sid().unwrap(),
    }
}

pub async fn person(app: &App, name: &str) -> Person {
    person_born(app, name, ADULT_MONTH).await
}

pub async fn login(app: &App, name: &str) -> String {
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(json!({"username": name, "password": PASSWORD})),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    resp.sid().unwrap()
}

/// A certified device of `p` with the session bound to it.
pub struct Device {
    pub id: i64,
    pub sid: String,
    /// The device's signature key pair, as its client holds it.
    pub pair: Vec<u8>,
}

/// Registers a device of `p` from a new session and certifies it at identity seq 1.
pub async fn device(app: &App, p: &Person, label: &str) -> Device {
    let sid = login(app, &p.name).await;
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let public = sn_mls::signature_public_key(&pair).unwrap();
    let r = call(
        app,
        "POST",
        "/api/v1/devices",
        Some(&sid),
        Some(json!({"name": label, "signature_key": b64(&public)})),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.text());
    let id: i64 = r.json()["id"].as_str().unwrap().parse().unwrap();
    let issued = now_ms();
    let expires = issued + 14 * DAY_MS;
    let cert = sn_mls::sign_device_certificate(
        &p.seed,
        &p.id.to_string(),
        &id.to_string(),
        &public,
        issued,
        expires,
    )
    .unwrap();
    let r = call(
        app,
        "PUT",
        &format!("/api/v1/devices/{id}/certificate"),
        Some(&sid),
        Some(json!({
            "identity_seq": 1, "issued_at_ms": issued, "expires_at_ms": expires,
            "certificate": b64(&cert),
        })),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text());
    Device { id, sid, pair }
}

/// Puts five one-time key packages and the last resort package of `d` on the server.
pub async fn stock(app: &App, p: &Person, d: &Device) {
    let mut client =
        sn_mls::MlsClient::create(&d.pair, &p.id.to_string(), &d.id.to_string()).unwrap();
    let packages: Vec<String> = serde_json::from_str(&client.new_key_packages(5).unwrap()).unwrap();
    let last: String =
        serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
    let r = call(
        app,
        "POST",
        &format!("/api/v1/devices/{}/key-packages", d.id),
        Some(&d.sid),
        Some(json!({"key_packages": packages, "last_resort": last})),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.text());
}

impl Env {
    pub async fn exec(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.db.owner)
            .await
            .unwrap();
    }

    pub async fn scalar(&self, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.db.owner)
            .await
            .unwrap()
    }

    pub fn next_id(&self) -> i64 {
        self.built.ids.next_id().unwrap().as_i64()
    }

    /// `a` follows `b`.
    pub async fn follow(&self, a: &Person, b: &Person) {
        self.exec(&format!(
            "INSERT INTO follows (follower_id, followee_id) VALUES ({}, {})",
            a.id, b.id
        ))
        .await;
    }

    /// `a` blocks `b`.
    pub async fn block(&self, a: &Person, b: &Person) {
        self.exec(&format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            a.id, b.id
        ))
        .await;
    }

    pub async fn make_private(&self, p: &Person) {
        self.exec(&format!(
            "UPDATE users SET is_private = true WHERE id = {}",
            p.id
        ))
        .await;
    }

    /// Moves the account's creation back so it is no longer a new user for the follow rule.
    pub async fn age_account(&self, p: &Person) {
        self.exec(&format!(
            "UPDATE users SET created_at = now() - interval '3 days' WHERE id = {}",
            p.id
        ))
        .await;
    }

    pub async fn set_role(&self, p: &Person, role: i16) {
        self.exec(&format!(
            "UPDATE users SET role = {role} WHERE id = {}",
            p.id
        ))
        .await;
    }

    /// A post of `author` written to the table: `kind` 1 photo, 4 story; `state` 0 processing,
    /// 1 published, 2 removed, 3 deleted. A story expires in a day, or an hour ago when
    /// `expired`.
    pub async fn post(&self, author: &Person, kind: i16, state: i16, expired: bool) -> i64 {
        let id = self.next_id();
        let feed = self.next_id();
        let expires = match (kind, expired) {
            (4, true) => "now() - interval '1 hour'",
            (4, false) => "now() + interval '1 day'",
            _ => "NULL",
        };
        let published = if state == 1 { "now()" } else { "NULL" };
        let feed_id = if state == 1 {
            feed.to_string()
        } else {
            "NULL".to_owned()
        };
        self.exec(&format!(
            "INSERT INTO posts (id, feed_id, author_id, kind, state, caption, published_at, expires_at) \
             VALUES ({id}, {feed_id}, {}, {kind}, {state}, 'a caption', {published}, {expires}); \
             INSERT INTO post_counters (post_id) VALUES ({id})",
            author.id
        ))
        .await;
        id
    }

    pub async fn comment(&self, post: i64, author: &Person) -> i64 {
        let id = self.next_id();
        self.exec(&format!(
            "INSERT INTO comments (id, post_id, author_id, body) VALUES ({id}, {post}, {}, 'hello')",
            author.id
        ))
        .await;
        id
    }
}

// The application on a socket, and a WebSocket client of it.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, ClientRequestBuilder, Message};

pub type Socket = WebSocketStream<TcpStream>;

/// The application served on a free loopback port by hyper, as `snd serve` serves it: HTTP/1 with
/// upgrades, each request carrying its peer address.
pub struct Server {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

pub async fn serve(app: &App) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = app.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                return;
            };
            let app = app.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let svc = app.clone().into_service();
                        async move {
                            let mut req = req.map(Body::new);
                            req.extensions_mut().insert(ConnectInfo(peer));
                            svc.oneshot(req).await
                        }
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await;
            });
        }
    });
    Server { addr, task }
}

impl Server {
    /// Opens a socket with the headers given; `Err(status)` when the upgrade is refused.
    pub async fn open(&self, sid: Option<&str>, origin: Option<&str>) -> Result<Socket, u16> {
        let stream = TcpStream::connect(self.addr).await.unwrap();
        let mut req = ClientRequestBuilder::new("ws://app.test/api/v1/ws".parse().unwrap())
            .with_sub_protocol("sn.v1");
        if let Some(origin) = origin {
            req = req.with_header("Origin", origin);
        }
        if let Some(sid) = sid {
            req = req.with_header("Cookie", format!("sid={sid}"));
        }
        match tokio_tungstenite::client_async(req, stream).await {
            Ok((ws, _)) => Ok(ws),
            Err(tungstenite::Error::Http(resp)) => Err(resp.status().as_u16()),
            Err(e) => panic!("the upgrade failed without an HTTP answer: {e}"),
        }
    }

    /// Opens a socket as session `sid` from the application's origin and says hello naming
    /// `device`.
    pub async fn connect(&self, sid: &str, device: Option<i64>) -> Socket {
        let mut ws = self.open(Some(sid), Some(ORIGIN)).await.unwrap();
        hello(&mut ws, device).await;
        ws
    }

    pub fn stop(self) {
        self.task.abort();
    }
}

pub async fn hello(ws: &mut Socket, device: Option<i64>) {
    let device = device.map(|d| d.to_string());
    ws.send(Message::text(
        json!({"t": "hello", "device_id": device}).to_string(),
    ))
    .await
    .unwrap();
}

pub async fn frame(ws: &mut Socket, value: Value) {
    ws.send(Message::text(value.to_string())).await.unwrap();
}

/// The next JSON frame, or None when `wait` passes; `Err(code)` when the socket closes (0 when
/// it ends without a close frame). Pings are skipped.
pub async fn next_json(ws: &mut Socket, wait: Duration) -> Result<Option<Value>, u16> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => return Ok(None),
            Ok(None) | Ok(Some(Err(_))) => return Err(0),
            Ok(Some(Ok(Message::Text(text)))) => {
                let v: Value = serde_json::from_str(text.as_str()).unwrap();
                if v["t"] != "ping" {
                    return Ok(Some(v));
                }
            }
            Ok(Some(Ok(Message::Close(frame)))) => {
                return Err(frame.map_or(0, |f| u16::from(f.code)));
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// Waits for the `ready` frame that answers a hello.
pub async fn ready(ws: &mut Socket) {
    let frame = next_json(ws, Duration::from_secs(10)).await;
    assert_eq!(frame.unwrap().unwrap()["t"], "ready");
}

/// The close code of the socket, waiting up to 10 s; frames before it are skipped.
pub async fn closed(ws: &mut Socket) -> u16 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match next_json(ws, left).await {
            Err(code) => return code,
            Ok(Some(_)) => {}
            Ok(None) => panic!("the socket stayed open"),
        }
    }
}

/// Whether a frame of `kind` arrives within `wait`.
pub async fn sees(ws: &mut Socket, kind: &str, wait: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match next_json(ws, left).await {
            Ok(Some(v)) if v["t"] == kind => return true,
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return false,
        }
    }
}
