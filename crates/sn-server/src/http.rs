//! The connection loop of `snd serve`: HTTP/1.1 with upgrades, a header read timeout, a write
//! stall timeout, the peer address for the rate limiter, and a graceful stop.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tower::Service;

/// How long a client may take to send a request's headers (design choice). A connection that
/// never finishes them never reaches a handler, so no handler timeout covers it (DESIGN 4.15).
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a stop waits for requests in flight before it closes their connections.
pub const DRAIN_LIMIT: Duration = Duration::from_secs(30);
/// How long a write may wait with no byte taken by the client before the connection ends
/// (design choice). hyper keeps a socket whose client stopped reading open after the last chunk
/// of a body, a counter stream's among them; this ends it, and with it the connection's place.
/// 30 s: a phone on a poor link can take nothing for tens of seconds (a cell handover, TCP's
/// retransmission backoff of 1, 2, 4 and 8 s after losses) and still be reading, while a reader
/// that is gone frees its place within half a minute.
pub const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most a single write hands the kernel. Windows takes a whole write when its send buffer
/// has any room and then reports no room until most of it is gone, so a write of the 450 KB
/// hyper gathers waited as long as a slow client took to read all of it; with 16 KiB a write
/// waits about as long as the client takes to read 16 KiB, so the stall limit measures time
/// with no byte taken. A client reading under 16 KiB in the limit (0.5 KiB/s) is cut.
const WRITE_SLICE: usize = 16 << 10;

/// The limits of one listener.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long a client may take to send a request's headers.
    pub header_read: Duration,
    /// How long a stop waits for requests in flight.
    pub drain: Duration,
    /// How many connections are served at once; more wait in the kernel's backlog.
    pub max_connections: usize,
    /// How long a write may wait with no byte taken.
    pub write_stall: Duration,
}

/// Serves `app` on `listener` until `stop` turns true, then stops accepting, lets requests in
/// flight finish for at most `limits.drain`, aborts the connections still open, and returns.
/// At most `limits.max_connections` connections are served at once: the loop accepts the next
/// only when one has ended. Each request carries `ConnectInfo<SocketAddr>`, the TCP peer the
/// rate limiter keys on. A connection may be upgraded (the hub's WebSocket): it then leaves
/// both the cap and the drain, which is why the hub has its own cap and its sockets are closed
/// before the drain.
///
/// It takes only an `sn_api::AppService`, which only sn-api builds, so the server serves the
/// assembled application and nothing it could wrap around it.
pub async fn serve(
    listener: TcpListener,
    app: sn_api::AppService,
    limits: Limits,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    #[cfg(test)]
    let app = Served::new(app);
    serve_loop(listener, app, limits, stop).await;
}

/// What the connection loop serves: in the server only the sealed application, so no code of
/// this crate can serve anything else; in this module's tests any service, boxed, so they can
/// serve routers of their own.
#[cfg(not(test))]
type Served = sn_api::AppService;
#[cfg(test)]
type Served = tower::util::BoxCloneSyncService<
    axum::extract::Request,
    axum::response::Response,
    std::convert::Infallible,
>;

/// The loop of `serve`.
async fn serve_loop(
    listener: TcpListener,
    app: Served,
    limits: Limits,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read);
    let places = Arc::new(Semaphore::new(limits.max_connections));
    let mut connections = JoinSet::new();
    loop {
        // Ended connections leave the set as the loop goes, so it holds only open ones.
        while connections.try_join_next().is_some() {}
        // The watch guard `wait_for` returns is not Send, so no branch awaits inside select.
        let place = tokio::select! {
            place = places.clone().acquire_owned() => place,
            _ = stop.wait_for(|stopped| *stopped) => break,
        };
        // The semaphore is never closed.
        let Ok(place) = place else { break };
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stop.wait_for(|stopped| *stopped) => break,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(e) => {
                // Out of descriptors or a connection reset before it was accepted: wait a
                // moment instead of spinning on the error.
                tracing::warn!(error = %e, "accepting a connection failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let io = TokioIo::new(WriteDeadline::new(stream, limits.write_stall));
        // hyper-util's `GracefulShutdown` cannot watch an upgradeable HTTP/1 connection, so each
        // connection watches the stop itself.
        let conn = builder
            .serve_connection(io, service(app.clone(), peer))
            .with_upgrades();
        let mut stopped = stop.clone();
        connections.spawn(async move {
            let _place = place;
            let mut conn = std::pin::pin!(conn);
            // The guard `wait_for` returns is not Send: it is dropped inside its own future.
            let stop = async move {
                let _ = stopped.wait_for(|stopped| *stopped).await.is_ok();
            };
            let ended = tokio::select! {
                ended = conn.as_mut() => ended,
                () = stop => {
                    conn.as_mut().graceful_shutdown();
                    conn.await
                }
            };
            if let Err(e) = ended {
                tracing::debug!(error = %e, "connection ended with an error");
            }
        });
    }
    drop(listener);
    let drained = async { while connections.join_next().await.is_some() {} };
    if tokio::time::timeout(limits.drain, drained).await.is_err() {
        tracing::warn!(
            connections = connections.len(),
            "requests still in flight after the drain limit were cut off"
        );
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

/// A connection's stream whose writes fail with `TimedOut` once one has waited `limit` with no
/// byte taken; the wait restarts at every byte taken. Reads pass through.
pub(crate) struct WriteDeadline<T> {
    io: T,
    limit: Duration,
    stall: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<T> WriteDeadline<T> {
    pub(crate) fn new(io: T, limit: Duration) -> WriteDeadline<T> {
        WriteDeadline {
            io,
            limit,
            stall: None,
        }
    }

    /// The answer of a write that made progress, or of one still waiting: a timeout once the
    /// wait has lasted `limit`.
    fn timed<R>(
        &mut self,
        cx: &mut Context<'_>,
        polled: Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if polled.is_ready() {
            self.stall = None;
            return polled;
        }
        let limit = self.limit;
        let stall = self
            .stall
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match stall.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the client took no byte within the write stall timeout",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for WriteDeadline<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for WriteDeadline<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let buf = buf.get(..WRITE_SLICE).unwrap_or(buf);
        let polled = Pin::new(&mut this.io).poll_write(cx, buf);
        this.timed(cx, polled)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        // The slices in order, the last one cut, up to `WRITE_SLICE` bytes together.
        let mut left = WRITE_SLICE;
        let mut sliced = Vec::with_capacity(bufs.len());
        for b in bufs {
            if left == 0 {
                break;
            }
            let part = b.get(..left).unwrap_or(b);
            left -= part.len();
            sliced.push(io::IoSlice::new(part));
        }
        let this = self.get_mut();
        let polled = Pin::new(&mut this.io).poll_write_vectored(cx, &sliced);
        this.timed(cx, polled)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.io).poll_flush(cx);
        this.timed(cx, polled)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.io).poll_shutdown(cx);
        this.timed(cx, polled)
    }
}

/// The application as a hyper service for one connection from `peer`.
fn service(
    app: Served,
    peer: SocketAddr,
) -> impl hyper::service::Service<
    hyper::Request<Incoming>,
    Response = axum::response::Response,
    Error = std::convert::Infallible,
    Future = impl Send,
> + Clone {
    hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
        req.extensions_mut().insert(ConnectInfo(peer));
        let mut app = app.clone();
        async move { app.call(req.map(axum::body::Body::new)).await }
    })
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
