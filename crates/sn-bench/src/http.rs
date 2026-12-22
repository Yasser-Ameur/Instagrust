//! The load generator's HTTP/1.1 client: hyper's connection API with a pool of keep-alive
//! connections (PERFORMANCE section 4). A request takes an idle connection or opens one; the
//! number in flight is bounded by the open loop engine, not here.

use std::sync::Mutex;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{CONNECTION, CONTENT_TYPE, COOKIE, HOST, ORIGIN};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

pub struct Reply {
    pub status: u16,
    pub body: Bytes,
}

/// How long a request may take, connecting and reading the whole answer included, when the
/// command line does not say (`--timeout`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Client {
    addr: String,
    origin: String,
    timeout: Duration,
    idle: Mutex<Vec<SendRequest<Full<Bytes>>>>,
}

/// What a request carries besides its method and path.
#[derive(Default)]
pub struct Call<'a> {
    /// The session token, sent as the `sid` cookie.
    pub token: Option<&'a str>,
    pub json: Option<String>,
    pub raw: Option<Bytes>,
    pub headers: Vec<(&'static str, String)>,
}

impl Client {
    pub fn new(addr: &str, origin: &str) -> Client {
        Client {
            addr: addr.to_owned(),
            origin: origin.to_owned(),
            timeout: DEFAULT_TIMEOUT,
            idle: Mutex::new(Vec::new()),
        }
    }

    /// A client whose every request gives up after `timeout`.
    pub fn with_timeout(mut self, timeout: Duration) -> Client {
        self.timeout = timeout;
        self
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    async fn connect(&self) -> Result<SendRequest<Full<Bytes>>, String> {
        let stream = TcpStream::connect(&self.addr)
            .await
            .map_err(|e| format!("connecting to {}: {e}", self.addr))?;
        stream
            .set_nodelay(true)
            .map_err(|e| format!("setting TCP_NODELAY: {e}"))?;
        let (sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| format!("the HTTP handshake with {}: {e}", self.addr))?;
        tokio::spawn(async move {
            // The connection ends when the server closes it or the sender is dropped.
            let _ = connection.await;
        });
        Ok(sender)
    }

    /// An idle connection that is still open, or a new one.
    async fn checkout(&self) -> Result<SendRequest<Full<Bytes>>, String> {
        loop {
            let pooled = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
            match pooled {
                Some(mut sender) => {
                    if sender.ready().await.is_ok() {
                        return Ok(sender);
                    }
                }
                None => return self.connect().await,
            }
        }
    }

    /// One request, connecting and reading the whole answer included, within the timeout.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        call: Call<'_>,
    ) -> Result<Reply, String> {
        let label = format!("{method} {path}");
        tokio::time::timeout(self.timeout, self.exchange(method, path, call))
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "{label}: {} after {} ms",
                    crate::openloop::TIMED_OUT,
                    self.timeout.as_millis()
                ))
            })
    }

    async fn exchange(&self, method: Method, path: &str, call: Call<'_>) -> Result<Reply, String> {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(HOST, &self.addr);
        if let Some(token) = call.token {
            builder = builder.header(COOKIE, format!("sid={token}"));
        }
        if method != Method::GET && method != Method::HEAD {
            builder = builder.header(ORIGIN, &self.origin);
        }
        for (name, value) in &call.headers {
            builder = builder.header(*name, value);
        }
        let body = match (call.json, call.raw) {
            (Some(json), _) => {
                builder = builder.header(CONTENT_TYPE, "application/json");
                Bytes::from(json)
            }
            (None, Some(raw)) => raw,
            (None, None) => Bytes::new(),
        };
        let request = builder
            .body(Full::new(body))
            .map_err(|e| format!("building {path}: {e}"))?;
        let mut sender = self.checkout().await?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| format!("{method} {path}: {e}"))?;
        let keep = !response
            .headers()
            .get(CONNECTION)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"close"));
        let status = response.status().as_u16();
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|e| format!("reading {method} {path}: {e}"))?
            .to_bytes();
        if keep {
            self.idle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(sender);
        }
        Ok(Reply { status, body })
    }

    pub async fn get(&self, path: &str, token: Option<&str>) -> Result<Reply, String> {
        self.request(
            Method::GET,
            path,
            Call {
                token,
                ..Call::default()
            },
        )
        .await
    }

    pub async fn send_json(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        json: String,
    ) -> Result<Reply, String> {
        self.request(
            method,
            path,
            Call {
                token,
                json: Some(json),
                ..Call::default()
            },
        )
        .await
    }

    /// How many connections sit idle, for the tests.
    pub fn idle(&self) -> usize {
        self.idle.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// A server that answers every request on a connection with 204 and keeps the connection,
    /// remembering each request head.
    async fn server() -> (String, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let heads: Arc<Mutex<Vec<String>>> = Arc::default();
        let accepted = Arc::new(AtomicUsize::new(0));
        let (h, a) = (heads.clone(), accepted.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                a.fetch_add(1, Ordering::SeqCst);
                let h = h.clone();
                tokio::spawn(async move {
                    let mut seen = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        seen.extend_from_slice(&chunk[..n]);
                        while let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&seen[..end]).into_owned();
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length: ")
                                        .and_then(|v| v.parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if seen.len() < end + 4 + length {
                                break;
                            }
                            seen.drain(..end + 4 + length);
                            h.lock().unwrap().push(head);
                            if socket
                                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                });
            }
        });
        (addr, heads, accepted)
    }

    #[tokio::test]
    async fn a_connection_is_reused_and_the_headers_are_the_servers_to_see() {
        let (addr, heads, accepted) = server().await;
        let client = Client::new(&addr, "https://app.example.org");
        let reply = client
            .get("/api/v1/feed/home?limit=20", Some("tok"))
            .await
            .unwrap();
        assert_eq!(reply.status, 204);
        let put = client
            .send_json(
                Method::PUT,
                "/api/v1/posts/1/like",
                Some("tok"),
                "{\"request_id\":null}".to_owned(),
            )
            .await
            .unwrap();
        assert_eq!(put.status, 204);
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the second request opened a new connection"
        );
        assert_eq!(client.idle(), 1);
        let heads = heads.lock().unwrap();
        assert!(heads[0].starts_with("GET /api/v1/feed/home?limit=20 HTTP/1.1"));
        assert!(heads[0].to_lowercase().contains("cookie: sid=tok"));
        assert!(
            !heads[0].to_lowercase().contains("origin:"),
            "a GET carries no Origin"
        );
        assert!(
            heads[1]
                .to_lowercase()
                .contains("origin: https://app.example.org")
        );
        assert!(
            heads[1]
                .to_lowercase()
                .contains("content-type: application/json")
        );
    }

    /// A server that accepts every connection, reads what it is sent and never answers.
    async fn silent_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_server_that_never_answers_is_a_timeout_not_a_hang() {
        let addr = silent_server().await;
        let client = Client::new(&addr, "https://app.example.org")
            .with_timeout(std::time::Duration::from_millis(300));
        let began = std::time::Instant::now();
        let err = client.get("/api/v1/feed/home", None).await.err().unwrap();
        assert!(err.contains("timed out after 300 ms"), "{err}");
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_dead_server_ends_the_run_at_duration_plus_the_timeout() {
        use crate::openloop::{Plan, run};
        let addr = silent_server().await;
        let timeout = std::time::Duration::from_millis(400);
        let client = Arc::new(Client::new(&addr, "https://app.example.org").with_timeout(timeout));
        let plan = Plan {
            rate: 20,
            warmup: std::time::Duration::ZERO,
            duration: std::time::Duration::from_millis(500),
            connections: 256,
            timeout,
        };
        let began = std::time::Instant::now();
        let out = run(&plan, move |_| {
            let client = client.clone();
            async move { client.get("/", None).await.map(|_| None) }
        })
        .await;
        assert_eq!((out.ok, out.errors, out.timed_out), (0, 10, 10));
        assert!(
            began.elapsed() < std::time::Duration::from_millis(500 + 400 + 1_500),
            "the run took {:?}",
            began.elapsed()
        );
    }

    #[tokio::test]
    async fn an_unreachable_server_is_an_error_naming_it() {
        let client = Client::new("127.0.0.1:1", "https://app.example.org");
        let err = client.get("/", None).await.err().unwrap();
        assert!(err.contains("127.0.0.1:1"), "{err}");
    }
}
