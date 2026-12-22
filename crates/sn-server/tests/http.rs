#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The connection loop of `snd serve` with the assembled application, without a database.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn start(
    app: sn_api::AppService,
    header_timeout: Duration,
) -> (
    SocketAddr,
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let limits = sn_server::http::Limits {
        header_read: header_timeout,
        drain: sn_server::http::DRAIN_LIMIT,
        max_connections: 512,
        write_stall: sn_server::http::WRITE_STALL_TIMEOUT,
    };
    let task = tokio::spawn(sn_server::http::serve(listener, app, limits, stopped));
    (addr, stop, task)
}

/// The application of `snd serve` on a pool that reaches no database, with a body read
/// deadline of 300 ms.
async fn offline_app() -> (sn_api::Built, std::path::PathBuf) {
    let mut cfg = sn_core::Config::for_tests();
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("body-deadline-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    cfg.storage.root = root.clone();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.http.body_read_timeout_ms = 300;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    (sn_api::build(cfg, pool).await.unwrap(), root)
}

#[tokio::test]
async fn a_stalled_body_is_answered_at_the_deadline() {
    let (built, root) = offline_app().await;
    let (addr, stop, task) = start(built.app.into_service(), Duration::from_secs(10)).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    // A login whose body announces 100 bytes and sends 10.
    stream
        .write_all(
            b"POST /api/v1/auth/login/password HTTP/1.1\r\nHost: test\r\n\
              Origin: https://app.example.org\r\nContent-Type: application/json\r\n\
              Content-Length: 100\r\n\r\n{\"username\"",
        )
        .await
        .unwrap();
    let started = Instant::now();
    let mut buf = vec![0u8; 512];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await;
    let n = read.expect("no answer 5 s after the body stalled").unwrap();
    let response = String::from_utf8_lossy(&buf[..n]).into_owned();
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "answered after {:?}, before the deadline",
        started.elapsed()
    );
    let _ = stop.send(true);
    let _ = built.shutdown.send(true);
    for background in built.background {
        let _ = tokio::time::timeout(Duration::from_secs(10), background).await;
    }
    tokio::time::timeout(Duration::from_secs(40), task)
        .await
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
