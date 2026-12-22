//! The WebSocket hub (DESIGN 4.2.11, 4.5.1): one socket per tab at `GET /api/v1/ws`, the frames
//! it carries, and the registry that pushes frames to a user's or a device's connections. The hub
//! holds no chat logic: what a frame means is the [`InboundHandler`]'s business.

mod conn;
mod hub;
mod route;

pub use hub::{EndReason, Hub, HubConfig, SessionCheck};

pub use route::router;

use sn_accounts::CurrentUser;
use sn_core::{BoxFut, Id};

/// A stored chat message as a device receives it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Envelope {
    pub conversation_id: Id,
    pub seq: i64,
    pub sender_device_id: Id,
    /// `application`, `proposal` or `commit`.
    pub content_type: String,
    pub epoch: i64,
    /// Base64.
    pub mls_message: String,
    /// `{"adds":[Id],"removes":[Id]}`.
    pub declared: Option<serde_json::Value>,
    pub created_at: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct WelcomeView {
    pub id: Id,
    pub conversation_id: Id,
    pub commit_seq: i64,
    pub welcome: String,
}

/// Server to client frames; `t` names the frame.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerFrame {
    Ready {
        server_time: String,
    },
    Ping,
    Msg {
        envelope: Envelope,
    },
    /// Sent instead of `Msg` when the envelope is over `chat.ws_push_max_bytes`.
    Fetch {
        conversation_id: Id,
        seq: i64,
    },
    Welcome {
        welcome: WelcomeView,
    },
    PendingAdd {
        conversation_id: Id,
        device_id: Id,
        user_id: Id,
        readd: bool,
    },
    PendingRemoval {
        conversation_id: Id,
        device_ids: Vec<Id>,
    },
    MemberLeft {
        conversation_id: Id,
        user_id: Id,
    },
    Conversation {
        /// The Conversation shape of DESIGN 4.4.2.
        conversation: serde_json::Value,
    },
    Presence {
        user_id: Id,
        online: bool,
    },
    Typing {
        conversation_id: Id,
        user_id: Id,
    },
    Resync,
}

impl ServerFrame {
    /// The frame's `t`, the label of `sn_ws_frames_sent_total`.
    pub fn name(&self) -> &'static str {
        match self {
            ServerFrame::Ready { .. } => "ready",
            ServerFrame::Ping => "ping",
            ServerFrame::Msg { .. } => "msg",
            ServerFrame::Fetch { .. } => "fetch",
            ServerFrame::Welcome { .. } => "welcome",
            ServerFrame::PendingAdd { .. } => "pending_add",
            ServerFrame::PendingRemoval { .. } => "pending_removal",
            ServerFrame::MemberLeft { .. } => "member_left",
            ServerFrame::Conversation { .. } => "conversation",
            ServerFrame::Presence { .. } => "presence",
            ServerFrame::Typing { .. } => "typing",
            ServerFrame::Resync => "resync",
        }
    }
}

/// Client to server frames; `t` names the frame.
#[derive(Clone, Debug, serde::Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientFrame {
    /// The first frame; `None` for a session with no chat device.
    Hello {
        device_id: Option<Id>,
    },
    Pong,
    Ack {
        conversation_id: Id,
        device_id: Id,
        seq: i64,
    },
    Typing {
        conversation_id: Id,
        device_id: Id,
    },
}

/// A WebSocket close code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseCode(pub u16);

impl CloseCode {
    /// The server is shutting down.
    pub const GOING_AWAY: CloseCode = CloseCode(1001);
    /// A binary frame, text that is not one known JSON frame, or a first frame other than `hello`.
    pub const UNSUPPORTED: CloseCode = CloseCode(1003);
    /// More than [`INBOX_FRAMES`] client frames wait for the handler.
    pub const POLICY: CloseCode = CloseCode(1008);
    /// A panic in `on_connect` or `on_frame`; the client reconnects with backoff. After one in
    /// `on_frame` `on_disconnect` runs; after one in `on_connect` it does not, since the socket
    /// never connected. A panic in `on_disconnect` is caught and logged.
    pub const INTERNAL: CloseCode = CloseCode(1011);
    /// `on_connect` did not answer within [`ON_CONNECT_TIMEOUT`], or no answered check has
    /// confirmed the session for `hub.unconfirmed_close_minutes`: the server is slow, not the
    /// device refused. The client reconnects with backoff.
    pub const TRY_AGAIN_LATER: CloseCode = CloseCode(1013);
    /// A client frame or message over [`CLIENT_FRAME_MAX_BYTES`].
    pub const TOO_BIG: CloseCode = CloseCode(1009);
    /// The client sent nothing for [`IDLE_CLOSE`].
    pub const IDLE: CloseCode = CloseCode(4000);
    /// The socket's queue ([`QUEUE_FRAMES`] frames or [`QUEUE_BYTES`] bytes) was full; the
    /// client resyncs over REST.
    pub const QUEUE_FULL: CloseCode = CloseCode(4001);
    /// The session the socket was opened with has ended: told by [`Hub::close_session`] or
    /// [`Hub::close_user`], or reported by the next answered [`SessionCheck`]. A check that fails
    /// closes nothing.
    pub const SESSION_ENDED: CloseCode = CloseCode(4002);
    /// `hello` named a device that is not the caller's own certified, active device, or the
    /// device was revoked ([`Hub::close_device`]).
    pub const FORBIDDEN_DEVICE: CloseCode = CloseCode(4003);
    /// A newer socket of the same user took this one's place when it became active, after its
    /// `on_connect`: one of the same session (see [`MAX_SOCKETS_PER_SESSION`]), or one of another
    /// session at the user's cap (see [`MAX_CONNECTIONS_PER_USER`]).
    pub const SUPERSEDED: CloseCode = CloseCode(4004);
    /// The account is pending deletion ([`Hub::close_user_with`]): the client goes to the
    /// restore page, not to sign in.
    pub const ACCOUNT_PENDING: CloseCode = CloseCode(4005);
}

use std::time::Duration;

/// The largest client frame, and the largest client message, in bytes. The size is read from the
/// frame header and a larger frame is refused before its payload is buffered.
pub const CLIENT_FRAME_MAX_BYTES: usize = 16 * 1024;
/// The largest server frame `send_to_device` and `send_to_user` take; a larger one is refused
/// (false or 0) and counted in `sn_ws_frames_too_big_total`. Envelopes over
/// `chat.ws_push_max_bytes` (256 KiB) go as `fetch` frames, so only a mistake reaches this.
pub const SERVER_FRAME_MAX_BYTES: usize = 1024 * 1024;
/// Sockets past `on_connect` one user may hold; never passed, even for a moment. Eviction is
/// decided when a socket becomes active, after its `on_connect`, and closes the oldest socket of
/// the session it takes from with [`CloseCode::SUPERSEDED`]. With the user at this number,
/// a session takes a place from another session only while that one holds at least two more
/// than its own; otherwise it closes its own oldest; a session holding none takes from the
/// largest. The largest is the session holding the most, a tie going to the one whose
/// newest socket is the most recent. A stolen session churns its own sockets, not the owner's;
/// ending it (sign out everywhere) stops the churn.
pub const MAX_CONNECTIONS_PER_USER: usize = 10;
/// Sockets past `on_connect` one session may hold; the next to become active closes the
/// session's oldest with [`CloseCode::SUPERSEDED`]. Also the sockets one session may have
/// waiting for hello or `on_connect`, past which the upgrade answers 429; those evict nothing
/// and do not count toward [`MAX_CONNECTIONS_PER_USER`].
pub const MAX_SOCKETS_PER_SESSION: usize = 4;
/// Sockets of one user waiting for hello or `on_connect`, across all sessions and addresses;
/// past it the upgrade answers 429, so the cost of holding the hub is accounts, not sessions.
pub const MAX_WAITING_PER_USER: usize = 10;
/// Sockets one client address may have waiting for hello or `on_connect`; an IPv6 address counts
/// as its /64, as in the rate limiter. Past it the upgrade answers 429. All the sockets of one
/// address are bounded apart, at a tenth of the hub wide cap.
pub const MAX_CONNECTIONS_PER_ADDRESS: usize = 100;
/// The default of the hub wide cap on sockets; past it the upgrade answers 503. One client
/// address may hold a tenth of it (2,000 by default), past which the upgrade answers 429.
pub const DEFAULT_MAX_CONNECTIONS: usize = 20_000;
/// Frames waiting for one socket before it is closed with [`CloseCode::QUEUE_FULL`].
pub const QUEUE_FRAMES: usize = 256;
/// Bytes of frames waiting for one socket before it is closed with [`CloseCode::QUEUE_FULL`]:
/// 256 frames of envelopes near `chat.ws_push_max_bytes` would hold 64 MiB for one client that
/// stopped reading. Above [`SERVER_FRAME_MAX_BYTES`], so any frame fits an empty queue.
pub const QUEUE_BYTES: usize = 2 * 1024 * 1024;
/// Client frames that may wait for the handler while it works on one; one more closes the socket
/// with [`CloseCode::POLICY`].
pub const INBOX_FRAMES: usize = 16;
/// The server sends `ping` this long after `ready` and then at this period. The hub checks every
/// socket's session at the same period, on one clock for the whole hub.
pub const PING_EVERY: Duration = Duration::from_secs(30);
/// A client silent for this long is closed with [`CloseCode::IDLE`]; `hello` must come within it.
pub const IDLE_CLOSE: Duration = Duration::from_secs(90);
/// The longest a session check may take; a slower one counts as failed and closes nothing.
pub const SESSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// The default of `hub.unconfirmed_close_minutes`: a socket whose session no answered check has
/// confirmed for this long is closed with [`CloseCode::TRY_AGAIN_LATER`], so fail open during a
/// database outage is bounded; the reconnect goes through the session layer.
pub const DEFAULT_UNCONFIRMED_CLOSE: Duration = Duration::from_secs(10 * 60);
/// Those closes are spread over this long by a jitter per socket, about a sixtieth a second,
/// whether the check fails at once or runs to its limit: the clock's check runs beside the
/// round that closes, so it never holds the closes back.
pub const UNCONFIRMED_SPREAD: Duration = Duration::from_secs(60);
/// Hellos within this window share one session check, and one hello check runs at a time, the
/// hellos that come meanwhile making the next: a measurement showed 1 check for a dense storm of
/// 3,000 reconnects against a healthy database and 2 to 3 during an outage, and at most one
/// hello check in flight under a steady load of 27 to 56 a second.
pub const HELLO_CHECK_WINDOW: Duration = Duration::from_millis(100);
/// A hello still the only one waiting this long after it came is checked at once, so a lone
/// reconnect waits this, not the whole window, for `ready`.
pub const HELLO_ALONE: Duration = Duration::from_millis(10);
/// The longest `on_connect` may take before the socket is closed with
/// [`CloseCode::TRY_AGAIN_LATER`].
pub const ON_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest `on_disconnect` may take; the socket's task ends then whatever it does.
pub const ON_DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a close frame may take to leave before the socket is dropped without it.
pub const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// After its close frame, a socket reads and discards what the client still sends, for at most
/// this long and [`DRAIN_BYTES`], so dropping it does not reset the connection under the frame.
pub const DRAIN_LIMIT: Duration = Duration::from_secs(1);
/// Discarded as read, in one 4 KiB buffer. A client with more than this outstanding after the
/// close frame, a 1 GiB body for one, sees a reset instead of the close frame.
pub const DRAIN_BYTES: usize = 1024 * 1024;
/// The subprotocol the upgrade answers with when the client offers it.
pub const SUBPROTOCOL: &str = "sn.v1";

/// What the chat side does with a connection. The hub calls these from the socket's task.
/// `on_connect` is bounded by [`ON_CONNECT_TIMEOUT`] and `on_disconnect` by
/// [`ON_DISCONNECT_TIMEOUT`]; `on_frame` has no time bound of its own, while it runs the socket
/// keeps its pings and idle limit and at most [`INBOX_FRAMES`] wait. Each call is dropped when
/// the socket is told to close. A panic is caught at any point of a call, so a handler must
/// leave its own state consistent on unwind, as on a drop.
pub trait InboundHandler: Send + Sync + 'static {
    /// Must check that device_id, when Some, belongs to user and is certified and not revoked; Err closes with the code (4003).
    fn on_connect<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
    ) -> BoxFut<'a, Result<(), CloseCode>>;
    /// Called only after on_connect succeeded; the frame's device_id must equal the connection's device id or the frame is dropped.
    fn on_frame<'a>(
        &'a self,
        user: &'a CurrentUser,
        device_id: Option<Id>,
        frame: ClientFrame,
    ) -> BoxFut<'a, ()>;
    fn on_disconnect<'a>(&'a self, user_id: Id, device_id: Option<Id>) -> BoxFut<'a, ()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_frame() -> Vec<ServerFrame> {
        let id = Id::from_i64(7);
        vec![
            ServerFrame::Ready {
                server_time: "2026-01-01T00:00:00Z".into(),
            },
            ServerFrame::Ping,
            ServerFrame::Msg {
                envelope: Envelope {
                    conversation_id: id,
                    seq: 1,
                    sender_device_id: id,
                    content_type: "application".into(),
                    epoch: 2,
                    mls_message: "AAAA".into(),
                    declared: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                },
            },
            ServerFrame::Fetch {
                conversation_id: id,
                seq: 1,
            },
            ServerFrame::Welcome {
                welcome: WelcomeView {
                    id,
                    conversation_id: id,
                    commit_seq: 3,
                    welcome: "AAAA".into(),
                },
            },
            ServerFrame::PendingAdd {
                conversation_id: id,
                device_id: id,
                user_id: id,
                readd: false,
            },
            ServerFrame::PendingRemoval {
                conversation_id: id,
                device_ids: vec![id],
            },
            ServerFrame::MemberLeft {
                conversation_id: id,
                user_id: id,
            },
            ServerFrame::Conversation {
                conversation: serde_json::json!({}),
            },
            ServerFrame::Presence {
                user_id: id,
                online: true,
            },
            ServerFrame::Typing {
                conversation_id: id,
                user_id: id,
            },
            ServerFrame::Resync,
        ]
    }

    /// The metric label is the `t` on the wire, and ids travel as strings (DESIGN 4.5.1).
    #[test]
    fn frame_names_match_the_wire() {
        for frame in every_frame() {
            let v = serde_json::to_value(&frame).unwrap();
            assert_eq!(v["t"], frame.name());
            let back: ServerFrame = serde_json::from_value(v).unwrap();
            assert_eq!(back, frame);
        }
        let v = serde_json::to_value(ServerFrame::PendingAdd {
            conversation_id: Id::from_i64(1),
            device_id: Id::from_i64(2),
            user_id: Id::from_i64(3),
            readd: true,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"t":"pending_add","conversation_id":"1","device_id":"2","user_id":"3","readd":true})
        );
    }

    #[test]
    fn client_frames_parse() {
        let hello: ClientFrame = serde_json::from_str(r#"{"t":"hello","device_id":null}"#).unwrap();
        assert_eq!(hello, ClientFrame::Hello { device_id: None });
        let ack: ClientFrame =
            serde_json::from_str(r#"{"t":"ack","conversation_id":"5","device_id":"6","seq":9}"#)
                .unwrap();
        assert_eq!(
            ack,
            ClientFrame::Ack {
                conversation_id: Id::from_i64(5),
                device_id: Id::from_i64(6),
                seq: 9
            }
        );
        assert!(serde_json::from_str::<ClientFrame>(r#"{"t":"ack","device_id":6}"#).is_err());
    }
}
