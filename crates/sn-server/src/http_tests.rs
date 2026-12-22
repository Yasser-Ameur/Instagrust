#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The connection loop with routers of the tests' own, without a database.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ConnectInfo;
use axum::routing::get;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{DRAIN_LIMIT, Limits, Served, WRITE_STALL_TIMEOUT, serve_loop};

async fn start(
    app: axum::routing::RouterIntoService<axum::body::Body>,
    header_timeout: Duration,
) -> (
    SocketAddr,
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    start_with(
        app,
        Limits {
            header_read: header_timeout,
            drain: DRAIN_LIMIT,
            max_connections: 512,
            write_stall: WRITE_STALL_TIMEOUT,
        },
    )
    .await
}

async fn start_with(
    app: axum::routing::RouterIntoService<axum::body::Body>,
    limits: Limits,
) -> (
    SocketAddr,
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(serve_loop(listener, Served::new(app), limits, stopped));
    (addr, stop, task)
}

/// Sends `GET path` and returns the whole response as text.
async fn get_text(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
async fn header_read_timeout_closes_silent_connection() {
    let app = Router::new().route("/", get(|| async { "ok" }));
    let (addr, stop, task) = start(app.into_service(), Duration::from_millis(300)).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    // Half a request: the blank line that ends the headers never comes.
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n")
        .await
        .unwrap();
    let started = Instant::now();
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buf)).await;
    assert!(
        read.is_ok(),
        "the connection was still open 5 s after its headers stalled"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "closed after {:?}, before the timeout",
        started.elapsed()
    );
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn requests_carry_the_peer_address() {
    let app = Router::new().route(
        "/peer",
        get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
    );
    let (addr, stop, task) = start(app.into_service(), Duration::from_secs(10)).await;
    let response = get_text(addr, "/peer").await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("127.0.0.1"), "{response}");
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn stop_lets_requests_in_flight_finish() {
    let app = Router::new().route(
        "/slow",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            "done"
        }),
    );
    let (addr, stop, task) = start(app.into_service(), Duration::from_secs(10)).await;
    let request = tokio::spawn(get_text(addr, "/slow"));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = stop.send(true);
    let response = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("done"), "{response}");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("serve returns once the request in flight is answered")
        .unwrap();
    // The listener is closed: a new connection is refused or never answered.
    let late = tokio::time::timeout(Duration::from_secs(1), async {
        match TcpStream::connect(addr).await {
            Ok(mut s) => {
                let _ = s.write_all(b"GET /slow HTTP/1.1\r\nHost: t\r\n\r\n").await;
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf).await;
                buf
            }
            Err(_) => Vec::new(),
        }
    })
    .await
    .unwrap_or_default();
    assert!(
        late.is_empty(),
        "answered after the stop: {}",
        String::from_utf8_lossy(&late)
    );
}

#[tokio::test]
async fn the_drain_limit_cuts_off_requests_still_running() {
    let app = Router::new().route(
        "/stuck",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            "late"
        }),
    );
    let limits = Limits {
        header_read: Duration::from_secs(10),
        drain: Duration::from_millis(300),
        max_connections: 512,
        write_stall: WRITE_STALL_TIMEOUT,
    };
    let (addr, stop, task) = start_with(app.into_service(), limits).await;
    let request = tokio::spawn(get_text(addr, "/stuck"));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("serve returns at the drain limit")
        .unwrap();
    // The connection's task is aborted with it: the client sees the connection close, not an
    // answer 20 s later.
    let response = tokio::time::timeout(Duration::from_secs(3), request).await;
    let response = response
        .expect("the connection was still open 3 s after the drain limit")
        .unwrap();
    assert!(!response.contains("late"), "{response}");
}

#[tokio::test]
async fn connections_over_the_cap_wait_at_accept() {
    let app = Router::new().route("/", get(|| async { "ok" }));
    let limits = Limits {
        header_read: Duration::from_secs(10),
        drain: Duration::from_secs(5),
        max_connections: 2,
        write_stall: WRITE_STALL_TIMEOUT,
    };
    let (addr, stop, task) = start_with(app.into_service(), limits).await;
    // Two idle connections take both places.
    let first = TcpStream::connect(addr).await.unwrap();
    let second = TcpStream::connect(addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let third = tokio::spawn(get_text(addr, "/"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !third.is_finished(),
        "a third connection was served while two held both places"
    );
    drop(first);
    let response = tokio::time::timeout(Duration::from_secs(5), third)
        .await
        .expect("the third connection is served once a place is free")
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    drop(second);
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
}

/// A client that stops reading a long body loses its connection once a write has waited the
/// stall limit, so its place serves the next client, while a stop is not held by it either.
#[tokio::test]
async fn a_client_that_stops_reading_loses_its_connection() {
    // A body without end, in chunks of 64 KiB: it fills whatever the two sockets buffer.
    let endless = || async {
        let chunk = axum::body::Bytes::from(vec![b'x'; 64 << 10]);
        let chunks =
            futures_util::stream::repeat_with(move || Ok::<_, std::io::Error>(chunk.clone()));
        axum::body::Body::from_stream(chunks)
    };
    let app = Router::new().route("/big", get(endless));
    let limits = Limits {
        header_read: Duration::from_secs(10),
        drain: Duration::from_secs(30),
        max_connections: 1,
        write_stall: Duration::from_millis(300),
    };
    let (addr, stop, task) = start_with(app.into_service(), limits).await;
    let mut stalled = TcpStream::connect(addr).await.unwrap();
    stalled
        .write_all(b"GET /big HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    // The stalled client reads nothing; the next one waits for its place.
    let started = Instant::now();
    let next = tokio::time::timeout(Duration::from_secs(5), get_text(addr, "/missing")).await;
    let next = next.expect("the stalled client still held the only place 5 s later");
    assert!(next.starts_with("HTTP/1.1 404"), "{next}");
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "served after {:?}, before the stall limit",
        started.elapsed()
    );
    drop(stalled);
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

/// A body larger than the buffers of both sockets together.
const SLOW_BODY: usize = 1_150_000;

/// Reads `GET path` through a socket with an 8 KiB receive buffer: `step` bytes per `every`,
/// once pausing `pause` after the first 200,000 bytes. The bytes read, headers included, until
/// the server closed the connection, and the time taken.
async fn read_slowly(
    addr: SocketAddr,
    path: &str,
    step: usize,
    every: Duration,
    pause: Duration,
) -> (usize, Duration) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8 << 10).unwrap();
    let mut stream = socket.connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let started = Instant::now();
    let mut buf = vec![0u8; step];
    let (mut got, mut paused) = (0, pause.is_zero());
    loop {
        if !paused && got > 200_000 {
            tokio::time::sleep(pause).await;
            paused = true;
        }
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
        if !every.is_zero() {
            tokio::time::sleep(every).await;
        }
    }
    (got, started.elapsed())
}

/// Limits with a 10 s write stall, a third of the production value: a slow reader must pass
/// on what it takes, not on a generous limit.
fn ten_second_stall() -> Limits {
    Limits {
        header_read: Duration::from_secs(10),
        drain: DRAIN_LIMIT,
        max_connections: 512,
        write_stall: Duration::from_secs(10),
    }
}

/// `/big`: `SLOW_BODY` bytes streamed in 64 KiB chunks, as a file is served; `/endless`: chunks
/// without end.
fn slow_app() -> axum::routing::RouterIntoService<axum::body::Body> {
    let chunk = axum::body::Bytes::from(vec![b'x'; 64 << 10]);
    let sized = chunk.clone();
    let big = move || {
        let chunk = sized.clone();
        async move {
            let mut left = SLOW_BODY;
            let chunks = futures_util::stream::iter(std::iter::from_fn(move || {
                let n = left.min(chunk.len());
                left -= n;
                (n > 0).then(|| Ok::<_, std::io::Error>(chunk.slice(..n)))
            }));
            axum::body::Body::from_stream(chunks)
        }
    };
    let endless = move || {
        let chunk = chunk.clone();
        async move {
            let chunks =
                futures_util::stream::repeat_with(move || Ok::<_, std::io::Error>(chunk.clone()));
            axum::body::Body::from_stream(chunks)
        }
    };
    Router::new()
        .route("/big", get(big))
        .route("/endless", get(endless))
        .into_service()
}

/// A reader taking 16 KiB a second, far slower than the buffers drain at once, gets the whole
/// body: it takes bytes all along, so no write waits the stall limit with none taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steady_slow_reader_gets_the_whole_body() {
    let (addr, stop, task) = start_with(slow_app(), ten_second_stall()).await;
    let (got, took) = read_slowly(
        addr,
        "/big",
        4096,
        Duration::from_millis(250),
        Duration::ZERO,
    )
    .await;
    assert!(got > SLOW_BODY, "{got} bytes in {took:?}");
    let _ = stop.send(true);
    task.await.unwrap();
}

/// A reader taking 16 KiB a second that stops for 9 s once gets the whole body under the
/// production stall limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_that_pauses_under_the_limit_gets_the_whole_body() {
    let (addr, stop, task) = start(slow_app(), Duration::from_secs(10)).await;
    let (got, took) = read_slowly(
        addr,
        "/big",
        4096,
        Duration::from_millis(250),
        Duration::from_secs(9),
    )
    .await;
    assert!(got > SLOW_BODY, "{got} bytes in {took:?}");
    let _ = stop.send(true);
    task.await.unwrap();
}

/// A reader that takes nothing loses the connection once the stall limit has passed, not
/// before and not long after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_that_takes_nothing_is_cut_at_the_limit() {
    let limit = Duration::from_secs(2);
    let limits = Limits {
        header_read: Duration::from_secs(10),
        drain: DRAIN_LIMIT,
        max_connections: 512,
        write_stall: limit,
    };
    let (addr, stop, task) = start_with(slow_app(), limits).await;
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8 << 10).unwrap();
    let mut stream = socket.connect(addr).await.unwrap();
    stream
        .write_all(b"GET /endless HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let started = Instant::now();
    tokio::time::sleep(limit + Duration::from_secs(3)).await;
    // Whatever the buffers held, then the end: the server let go of the connection.
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut rest)).await;
    assert!(
        read.is_ok(),
        "the connection was still open {:?} in, {} bytes read",
        started.elapsed(),
        rest.len()
    );
    let _ = stop.send(true);
    task.await.unwrap();
}

/// An upgraded connection (the hub's sockets) writing a large frame to a slow reader is not cut
/// while the reader takes bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upgraded_connection_to_a_slow_reader_is_not_cut() {
    use axum::response::IntoResponse;
    const FRAME: usize = 400_000;
    let upgrade = |mut req: axum::extract::Request| async move {
        let on = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            let upgraded = on.await.unwrap();
            let mut io = hyper_util::rt::TokioIo::new(upgraded);
            let _ = io.write_all(&vec![b'x'; FRAME]).await;
            let _ = io.shutdown().await;
        });
        (
            axum::http::StatusCode::SWITCHING_PROTOCOLS,
            [
                (axum::http::header::CONNECTION, "upgrade"),
                (axum::http::header::UPGRADE, "test"),
            ],
        )
            .into_response()
    };
    let app = Router::new().route("/up", get(upgrade)).into_service();
    let (addr, stop, task) = start_with(app, ten_second_stall()).await;
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8 << 10).unwrap();
    let mut stream = socket.connect(addr).await.unwrap();
    stream
        .write_all(
            b"GET /up HTTP/1.1\r\nHost: test\r\nConnection: upgrade\r\nUpgrade: test\r\n\r\n",
        )
        .await
        .unwrap();
    let started = Instant::now();
    let mut buf = vec![0u8; 4096];
    let mut got = 0;
    loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(got > FRAME, "{got} bytes in {:?}", started.elapsed());
    let _ = stop.send(true);
    task.await.unwrap();
}
