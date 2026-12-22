//! The WebSocket client (DESIGN 6.6: tokio-tungstenite): `GET /api/v1/ws` with the session
//! cookie and the product's Origin, the `hello` frame, and a read loop that answers the
//! server's pings so a held connection is not closed for idleness (DESIGN 4.5.1).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

pub type Socket = WebSocketStream<TcpStream>;

const READY_WITHIN: Duration = Duration::from_secs(20);

/// What a text frame is, for the two scenarios: the frame name and, for a message, where it
/// belongs.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Ready,
    Ping,
    Msg { conversation: i64, seq: i64 },
    Other,
}

pub fn classify(text: &str) -> Frame {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Frame::Other;
    };
    match v.get("t").and_then(|t| t.as_str()) {
        Some("ready") => Frame::Ready,
        Some("ping") => Frame::Ping,
        Some("msg") => {
            let env = v.get("envelope");
            let id = |key: &str| env.and_then(|e| e.get(key));
            let conversation = id("conversation_id")
                .and_then(|c| c.as_str())
                .and_then(|c| c.parse().ok());
            let seq = id("seq").and_then(serde_json::Value::as_i64);
            match (conversation, seq) {
                (Some(conversation), Some(seq)) => Frame::Msg { conversation, seq },
                _ => Frame::Other,
            }
        }
        _ => Frame::Other,
    }
}

/// Opens a socket, says hello for `device` (a decimal id, or none) and waits for `ready`, all
/// within `timeout`: a server that accepts the connection and then says nothing is an error,
/// not a wait without end.
pub async fn connect(
    addr: &str,
    origin: &str,
    token: &str,
    device: Option<&str>,
    timeout: Duration,
) -> Result<Socket, String> {
    tokio::time::timeout(timeout, open(addr, origin, token, device))
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "{}: no WebSocket ready at {addr} within {} ms",
                crate::openloop::TIMED_OUT,
                timeout.as_millis()
            ))
        })
}

async fn open(
    addr: &str,
    origin: &str,
    token: &str,
    device: Option<&str>,
) -> Result<Socket, String> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("connecting to {addr}: {e}"))?;
    stream
        .set_nodelay(true)
        .map_err(|e| format!("TCP_NODELAY: {e}"))?;
    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .map_err(|e| format!("the WebSocket request: {e}"))?;
    let value = |text: String| HeaderValue::from_str(&text).map_err(|e| format!("a header: {e}"));
    let headers = request.headers_mut();
    headers.insert("origin", value(origin.to_owned())?);
    headers.insert("cookie", value(format!("sid={token}"))?);
    headers.insert("sec-websocket-protocol", value("sn.v1".to_owned())?);
    let (mut socket, _) = client_async_with_config(request, stream, None)
        .await
        .map_err(|e| format!("the WebSocket upgrade at {addr}: {e}"))?;
    let hello = serde_json::json!({"t": "hello", "device_id": device}).to_string();
    socket
        .send(Message::Text(hello.into()))
        .await
        .map_err(|e| format!("sending hello: {e}"))?;
    tokio::time::timeout(READY_WITHIN, async {
        while let Some(message) = socket.next().await {
            match message.map_err(|e| format!("waiting for ready: {e}"))? {
                Message::Text(text) if classify(text.as_str()) == Frame::Ready => return Ok(()),
                Message::Close(frame) => return Err(format!("closed before ready: {frame:?}")),
                _ => {}
            }
        }
        Err("closed before ready".to_owned())
    })
    .await
    .map_err(|_| "no ready frame within 20 s".to_owned())??;
    Ok(socket)
}

/// Reads until `stop` says so or the socket ends, answering pings and handing each frame to
/// `on_frame`. Returns how the socket ended, `None` when asked to stop.
pub async fn hold(
    mut socket: Socket,
    mut stop: tokio::sync::watch::Receiver<bool>,
    mut on_frame: impl FnMut(Frame),
) -> Option<String> {
    loop {
        tokio::select! {
            _ = stop.changed() => {
                let _ = socket.close(None).await;
                return None;
            }
            message = socket.next() => match message {
                None => return Some("the server closed the socket".to_owned()),
                Some(Err(e)) => return Some(format!("{e}")),
                Some(Ok(Message::Text(text))) => {
                    let frame = classify(text.as_str());
                    if frame == Frame::Ping
                        && socket.send(Message::Text("{\"t\":\"pong\"}".into())).await.is_err()
                    {
                        return Some("a pong could not be sent".to_owned());
                    }
                    on_frame(frame);
                }
                Some(Ok(Message::Close(frame))) => return Some(format!("closed by the server: {frame:?}")),
                Some(Ok(_)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_told_apart() {
        assert_eq!(
            classify("{\"t\":\"ready\",\"server_time\":\"x\"}"),
            Frame::Ready
        );
        assert_eq!(classify("{\"t\":\"ping\"}"), Frame::Ping);
        let msg = "{\"t\":\"msg\",\"envelope\":{\"conversation_id\":\"123\",\"seq\":7,\"sender_device_id\":\"1\"}}";
        assert_eq!(
            classify(msg),
            Frame::Msg {
                conversation: 123,
                seq: 7
            }
        );
        assert_eq!(
            classify("{\"t\":\"presence\",\"user_id\":\"1\",\"online\":true}"),
            Frame::Other
        );
        assert_eq!(classify("not json"), Frame::Other);
    }
}
