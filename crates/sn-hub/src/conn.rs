//! One socket's task: hello, the session and device checks, then frames both ways until something
//! ends it. Every wait here, handler calls included, also watches the socket's close signal, so a
//! socket whose client stopped reading, or whose handler hangs, still ends when the hub says so.

use std::collections::VecDeque;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::{FutureExt, SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use sn_accounts::CurrentUser;
use sn_core::Id;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, sleep_until, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, Message, protocol::CloseFrame};

use crate::hub::{Out, Queue, Slot};
use crate::{
    CLOSE_GRACE, ClientFrame, CloseCode, DRAIN_BYTES, DRAIN_LIMIT, Hub, IDLE_CLOSE, INBOX_FRAMES,
    InboundHandler, ON_CONNECT_TIMEOUT, ON_DISCONNECT_TIMEOUT, PING_EVERY, ServerFrame,
};

pub(crate) type Socket = WebSocketStream<TokioIo<Upgraded>>;

/// A handler call with its panic caught: Err when it panicked.
type Caught<'a, T> = Pin<Box<dyn Future<Output = std::thread::Result<T>> + Send + 'a>>;

fn caught<'a, T: 'a>(fut: impl Future<Output = T> + Send + 'a) -> Caught<'a, T> {
    Box::pin(AssertUnwindSafe(fut).catch_unwind())
}

/// How a socket ends.
enum End {
    /// The server closes with this code.
    Close(CloseCode),
    /// The server closes with this code after a read error; the client's input can no longer be
    /// parsed, so what follows the close frame is read off raw.
    Broken(CloseCode),
    /// The client sent its close; the echo tungstenite queued is flushed.
    PeerClosed,
    /// The transport failed; nothing more can be sent.
    Gone,
}

pub(crate) async fn run(
    hub: Hub,
    handler: Arc<dyn InboundHandler>,
    user: CurrentUser,
    mut slot: Slot,
    mut socket: Socket,
) {
    let (end, connected) = open(&hub, handler.as_ref(), &user, &mut slot, &mut socket).await;
    // From here the socket takes no frame and reads offline, whatever ended it.
    let code = match &end {
        End::Close(code) | End::Broken(code) => *code,
        End::PeerClosed | End::Gone => CloseCode::GOING_AWAY,
    };
    hub.stop(&slot, code);
    finish(&mut socket, end).await;
    drop(socket);
    // Out of the registry before the handler hears of it, so presence it sends reads offline;
    // the task stays counted for `close_all` until `on_disconnect` is over.
    let task = slot.leave();
    if let Some(device_id) = connected {
        let call = caught(handler.on_disconnect(user.user_id, device_id));
        if let Ok(Err(_)) = timeout(ON_DISCONNECT_TIMEOUT, call).await {
            hub.handler_panicked("on_disconnect", user.user_id);
        }
    }
    drop(task);
}

/// Everything up to the end of the socket; the second value is `Some(device)` when
/// `on_connect` succeeded.
async fn open(
    hub: &Hub,
    handler: &dyn InboundHandler,
    user: &CurrentUser,
    slot: &mut Slot,
    socket: &mut Socket,
) -> (End, Option<Option<Id>>) {
    let idle_at = Instant::now() + IDLE_CLOSE;
    let device_id = match hello(socket, &mut slot.close, idle_at).await {
        Ok(device_id) => device_id,
        Err(end) => return (end, None),
    };
    hub.hello(slot, device_id);
    let ended = tokio::select! {
        biased;
        code = closed(&mut slot.close) => return (End::Close(code), None),
        ended = hub.check_one(user.session_id) => ended,
    };
    if let Some(code) = ended {
        return (End::Close(code), None);
    }
    // The handler's answer is read first, so a close asked for while it answered is seen by
    // `activate`.
    let verdict = tokio::select! {
        biased;
        verdict = timeout(ON_CONNECT_TIMEOUT, caught(handler.on_connect(user, device_id))) => {
            match verdict {
                Ok(Ok(verdict)) => verdict,
                Ok(Err(_)) => {
                    hub.handler_panicked("on_connect", user.user_id);
                    Err(CloseCode::INTERNAL)
                }
                Err(_) => Err(CloseCode::TRY_AGAIN_LATER),
            }
        }
        code = closed(&mut slot.close) => Err(code),
    };
    if let Err(code) = verdict {
        return (End::Close(code), None);
    }
    let end = match hub.activate(slot) {
        Some(queue) => serve(hub, handler, user, device_id, slot, queue, socket).await,
        None => End::Close(CloseCode(*slot.close.borrow())),
    };
    (end, Some(device_id))
}

/// Waits for the first frame, which must be `hello`, within the idle limit.
async fn hello(
    socket: &mut Socket,
    close: &mut watch::Receiver<u16>,
    idle_at: Instant,
) -> Result<Option<Id>, End> {
    loop {
        let msg = tokio::select! {
            biased;
            code = closed(close) => return Err(End::Close(code)),
            () = sleep_until(idle_at) => return Err(End::Close(CloseCode::IDLE)),
            msg = socket.next() => msg,
        };
        match read(msg)? {
            Some(ClientFrame::Hello { device_id }) => return Ok(device_id),
            Some(_) => return Err(End::Close(CloseCode::UNSUPPORTED)),
            None => {}
        }
    }
}

async fn serve(
    hub: &Hub,
    handler: &dyn InboundHandler,
    user: &CurrentUser,
    device_id: Option<Id>,
    slot: &mut Slot,
    mut queue: Queue,
    socket: &mut Socket,
) -> End {
    let mut idle_at = Instant::now() + IDLE_CLOSE;
    let ready = ServerFrame::Ready {
        server_time: now_rfc3339(),
    };
    if let Some(out) = hub.encode(&ready)
        && let Err(end) = send(hub, socket, &mut slot.close, idle_at, out).await
    {
        return end;
    }
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The handler works on one frame at a time beside the loop; the others wait here. A call
    // still running when the socket ends is dropped, so handlers must be cancel safe.
    let mut working: Option<Caught<'_, ()>> = None;
    let mut inbox: VecDeque<ClientFrame> = VecDeque::new();
    loop {
        tokio::select! {
            biased;
            code = closed(&mut slot.close) => return End::Close(code),
            () = sleep_until(idle_at) => return End::Close(CloseCode::IDLE),
            done = poll_working(&mut working) => {
                if done.is_err() {
                    hub.handler_panicked("on_frame", user.user_id);
                    return End::Close(CloseCode::INTERNAL);
                }
                working = inbox.pop_front().map(|f| caught(handler.on_frame(user, device_id, f)));
            }
            _ = ping.tick() => {
                if let Some(out) = hub.encode(&ServerFrame::Ping)
                    && let Err(end) = send(hub, socket, &mut slot.close, idle_at, out).await
                {
                    return end;
                }
            }
            out = queue.rx.recv() => {
                // The sender lives in the registry until this socket's slot drops.
                let Some(out) = out else { return End::Close(CloseCode::GOING_AWAY) };
                let sent = send(hub, socket, &mut slot.close, idle_at, out.clone()).await;
                queue.done(&out);
                if let Err(end) = sent {
                    return end;
                }
            }
            msg = socket.next() => {
                let frame = match read(msg) {
                    Ok(frame) => frame,
                    Err(end) => return end,
                };
                idle_at = Instant::now() + IDLE_CLOSE;
                let Some(frame) = frame else { continue };
                let frame_device = match &frame {
                    // Only the first hello counts; pong only proves the client is there.
                    ClientFrame::Hello { .. } | ClientFrame::Pong => continue,
                    ClientFrame::Ack { device_id, .. } | ClientFrame::Typing { device_id, .. } => *device_id,
                };
                if Some(frame_device) != device_id {
                    tracing::debug!(user_id = %user.user_id, "a frame for another device was dropped");
                    continue;
                }
                if working.is_none() {
                    working = Some(caught(handler.on_frame(user, device_id, frame)));
                } else if inbox.len() < INBOX_FRAMES {
                    inbox.push_back(frame);
                } else {
                    return End::Close(CloseCode::POLICY);
                }
            }
        }
    }
}

/// One received message: Ok(Some) a client frame, Ok(None) a control frame, Err the end.
fn read(msg: Option<Result<Message, tungstenite::Error>>) -> Result<Option<ClientFrame>, End> {
    match msg {
        None => Err(End::Gone),
        Some(Err(e)) => Err(classify(e)),
        Some(Ok(Message::Text(text))) => serde_json::from_str(text.as_str())
            .map(Some)
            .map_err(|_| End::Close(CloseCode::UNSUPPORTED)),
        Some(Ok(Message::Binary(_))) => Err(End::Close(CloseCode::UNSUPPORTED)),
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => Ok(None),
        Some(Ok(Message::Close(_))) => Err(End::PeerClosed),
    }
}

/// A frame over the cap is 1009; a protocol error or text that is not UTF-8 is 1003; a failed
/// transport ends without a close frame.
fn classify(e: tungstenite::Error) -> End {
    match e {
        tungstenite::Error::Capacity(_) => End::Broken(CloseCode::TOO_BIG),
        tungstenite::Error::Protocol(_) | tungstenite::Error::Utf8(_) => {
            End::Broken(CloseCode::UNSUPPORTED)
        }
        _ => End::Gone,
    }
}

/// Writes one frame, giving up when the hub closes the socket or the client has been silent
/// past the idle limit, so a client that stopped reading cannot hold the task in a write.
async fn send(
    hub: &Hub,
    socket: &mut Socket,
    close: &mut watch::Receiver<u16>,
    idle_at: Instant,
    out: Out,
) -> Result<(), End> {
    tokio::select! {
        biased;
        code = closed(close) => Err(End::Close(code)),
        () = sleep_until(idle_at) => Err(End::Close(CloseCode::IDLE)),
        sent = socket.send(Message::Text(out.text)) => match sent {
            Ok(()) => {
                hub.sent(out.t);
                Ok(())
            }
            Err(_) => Err(End::Gone),
        },
    }
}

/// Ends the close handshake, then the socket is dropped and the connection with it. The echo
/// of the client's close is flushed and the connection ends at once. The server's own close
/// frame is sent, for at most `CLOSE_GRACE`, then what the client still sends is read until its
/// close answer, for at most `DRAIN_LIMIT` and `DRAIN_BYTES`: closing a TCP connection with
/// unread input resets it, and the reset can destroy the close frame before the client reads it.
/// After a read error the input is read off raw, within the same bounds.
async fn finish(socket: &mut Socket, end: End) {
    let (code, broken) = match end {
        End::Gone => return,
        // Reading the client's close queued its echo; a flush writes it. A close or send here
        // would be refused, since the socket is no longer open for messages.
        End::PeerClosed => {
            let _ = timeout(CLOSE_GRACE, socket.flush()).await;
            return;
        }
        End::Close(code) => (code, false),
        End::Broken(code) => (code, true),
    };
    let frame = CloseFrame {
        code: code.0.into(),
        reason: "".into(),
    };
    let _ = timeout(CLOSE_GRACE, socket.send(Message::Close(Some(frame)))).await;
    let deadline = Instant::now() + DRAIN_LIMIT;
    let mut read = 0;
    if !broken {
        while read < DRAIN_BYTES {
            match tokio::time::timeout_at(deadline, socket.next()).await {
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Err(_) => return,
                Ok(Some(Ok(message))) => read += message.len(),
                // Input that no longer parses is read off raw below.
                Ok(Some(Err(_))) => break,
            }
        }
    }
    let io = socket.get_mut();
    let mut buf = [0u8; 4096];
    while read < DRAIN_BYTES {
        match tokio::time::timeout_at(deadline, io.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => read += n,
            _ => break,
        }
    }
}

/// Resolves with the code once the hub asks this socket to close.
async fn closed(close: &mut watch::Receiver<u16>) -> CloseCode {
    match close.wait_for(|code| *code != 0).await {
        Ok(code) => CloseCode(*code),
        // The sender lives as long as the slot this task holds.
        Err(_) => CloseCode::GOING_AWAY,
    }
}

/// The handler call in progress, or a future that never resolves when there is none.
async fn poll_working(working: &mut Option<Caught<'_, ()>>) -> std::thread::Result<()> {
    match working {
        Some(fut) => fut.await,
        None => std::future::pending().await,
    }
}

fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
