#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, and each test file uses some of them"
)]

//! The assembled application on a real TCP listener, and a WebSocket client of it: what the
//! chat frame tests use. The listener is `sn_server::http::serve`, the loop `snd serve` runs.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sn_server::http::{self, Limits};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{ClientRequestBuilder, Message};

use super::{Env, ORIGIN};

pub type Socket = WebSocketStream<TcpStream>;

pub struct Server {
    pub addr: SocketAddr,
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

/// Serves `env`'s application on a free loopback port.
pub async fn serve(env: &Env) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(http::serve(
        listener,
        env.app().clone().into_service(),
        Limits {
            header_read: http::HEADER_READ_TIMEOUT,
            drain: Duration::from_secs(2),
            max_connections: 256,
            write_stall: http::WRITE_STALL_TIMEOUT,
        },
        stopped,
    ));
    Server { addr, stop, task }
}

impl Server {
    /// Opens a socket as session `sid` and says hello naming `device`.
    pub async fn connect(&self, sid: &str, device: Option<&str>) -> Socket {
        let stream = TcpStream::connect(self.addr).await.unwrap();
        let req = ClientRequestBuilder::new("ws://app.test/api/v1/ws".parse().unwrap())
            .with_sub_protocol("sn.v1")
            .with_header("Origin", ORIGIN)
            .with_header("Cookie", format!("sid={sid}"));
        let (mut ws, _) = tokio_tungstenite::client_async(req, stream).await.unwrap();
        let hello = json!({"t": "hello", "device_id": device});
        ws.send(Message::text(hello.to_string())).await.unwrap();
        ws
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// The next JSON frame, or None when `wait` passes or the socket closes; pings are skipped.
async fn next_json(ws: &mut Socket, wait: Duration) -> Result<Option<Value>, u16> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => return Ok(None),
            Ok(None) => return Err(0),
            Ok(Some(Err(_))) => return Err(0),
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

/// Waits for `ready`.
pub async fn ready(ws: &mut Socket) {
    let frame = next_json(ws, Duration::from_secs(10)).await;
    assert_eq!(frame.unwrap().unwrap()["t"], "ready");
}

/// The next frame named `kind`, skipping the others; panics after 10 s.
pub async fn expect(ws: &mut Socket, kind: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match next_json(ws, left).await {
            Ok(Some(v)) if v["t"] == kind => return v,
            // Other frames come and go around the one a test waits for.
            Ok(Some(_)) => {}
            Ok(None) => panic!("no {kind} frame within 10 s"),
            Err(code) => panic!("waiting for {kind}, the socket closed ({code})"),
        }
    }
}

/// Asserts that no chat frame arrives within `wait`: presence and typing are not chat frames.
pub async fn silent(ws: &mut Socket, wait: Duration) {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match next_json(ws, left).await {
            Ok(None) => return,
            Ok(Some(v)) if v["t"] == "presence" || v["t"] == "typing" => {}
            Ok(Some(v)) => panic!("a frame arrived: {v}"),
            Err(code) => panic!("the socket closed ({code})"),
        }
    }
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
