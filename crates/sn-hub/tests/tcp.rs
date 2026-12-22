#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Closes over real TCP on loopback, where a socket dropped with unread input sends a reset that
//! can destroy the close frame before the client reads it. These run on the wall clock with bounds
//! far above what they need, so a loaded machine slows them without failing them.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MASK: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
/// Far above the milliseconds these take; only a hang reaches it.
const BOUND: Duration = Duration::from_secs(20);

async fn serve() -> (Env, u16) {
    let (env, app) = parts(sn_hub::DEFAULT_MAX_CONNECTIONS);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future(),
    );
    (env, port)
}

/// A masked client frame.
fn frame(fin: bool, op: u8, payload: &[u8], announced: Option<u64>) -> Vec<u8> {
    let mut v = vec![(if fin { 0x80 } else { 0 }) | op];
    let len = announced.unwrap_or(payload.len() as u64);
    if len < 126 {
        v.push(0x80 | len as u8);
    } else if len <= 65_535 {
        v.push(0x80 | 126);
        v.extend((len as u16).to_be_bytes());
    } else {
        v.push(0x80 | 127);
        v.extend(len.to_be_bytes());
    }
    v.extend(MASK);
    v.extend(payload.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
    v
}

/// An upgraded socket of `user` that has said hello and read `ready`, within [`BOUND`].
async fn open(port: u16, user: i64) -> TcpStream {
    tokio::time::timeout(BOUND, open_unbounded(port, user))
        .await
        .expect("no ready within the bound")
}

async fn open_unbounded(port: u16, user: i64) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: sn.v1\r\nOrigin: {ORIGIN}\r\nx-test-user: {} {}\r\n\r\n",
        id(user),
        session_of(id(user))
    );
    s.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(s.read(&mut b).await.unwrap(), 1);
        head.push(b[0]);
    }
    assert!(
        head.starts_with(b"HTTP/1.1 101"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    let hello = serde_json::json!({"t": "hello", "device_id": null}).to_string();
    s.write_all(&frame(true, 1, hello.as_bytes(), None))
        .await
        .unwrap();
    let (op, payload) = read_frame(&mut s).await.unwrap();
    assert_eq!(op, 1);
    assert!(String::from_utf8_lossy(&payload).contains("ready"));
    s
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

/// The code of the first close frame, None at end of stream or a reset without one.
async fn close_code(s: &mut TcpStream) -> Option<u16> {
    tokio::time::timeout(BOUND, async {
        loop {
            match read_frame(s).await? {
                (8, p) if p.len() >= 2 => return Some(u16::from_be_bytes([p[0], p[1]])),
                (8, _) => return Some(1005),
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_1009_close_reaches_a_client_still_sending() {
    let (_env, port) = serve().await;
    for user in 0..5 {
        let mut s = open(port, 7_000 + user * 10).await;
        // A header announcing 1 MiB, then 32 KiB of its payload the server never reads as a frame.
        s.write_all(&frame(true, 1, &[b' '; 32 * 1024], Some(1 << 20)))
            .await
            .unwrap();
        assert_eq!(close_code(&mut s).await, Some(1009), "round {user}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_1009_close_reaches_a_client_that_sent_100_000_bytes() {
    let (_env, port) = serve().await;
    for user in 0..5 {
        let mut s = open(port, 7_050 + user * 10).await;
        // One whole frame of 100,000 bytes, header and payload in one write.
        s.write_all(&frame(true, 1, &[b' '; 100_000], None))
            .await
            .unwrap();
        assert_eq!(close_code(&mut s).await, Some(1009), "round {user}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_1003_close_reaches_a_client_still_sending() {
    let (_env, port) = serve().await;
    let mut s = open(port, 7_100).await;
    let mut burst = frame(true, 1, b"not json", None);
    for _ in 0..200 {
        burst.extend(frame(true, 1, &[b' '; 100], None));
    }
    s.write_all(&burst).await.unwrap();
    assert_eq!(close_code(&mut s).await, Some(1003));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_close_is_echoed() {
    let (env, port) = serve().await;
    let mut s = open(port, 7_200).await;
    s.write_all(&frame(true, 8, &1000u16.to_be_bytes(), None))
        .await
        .unwrap();
    assert_eq!(close_code(&mut s).await, Some(1000));
    // The server ends the connection after its echo.
    let mut rest = Vec::new();
    tokio::time::timeout(BOUND, s.read_to_end(&mut rest))
        .await
        .unwrap()
        .unwrap();
    assert!(rest.is_empty());
    let started = std::time::Instant::now();
    while env.hub.connection_count() != 0 {
        assert!(started.elapsed() < BOUND);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
