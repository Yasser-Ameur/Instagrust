//! `GET /ws`: the checks made before the upgrade, the upgrade itself, then the hand over to the
//! socket's task.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::{ConnectInfo, FromRef, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use base64::Engine;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use sha1::{Digest, Sha1};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::hub::Refusal;
use crate::{CLIENT_FRAME_MAX_BYTES, Hub, InboundHandler, SUBPROTOCOL};

/// The socket's read buffer, allocated whole for every socket: an idle socket costs it, so it is
/// small; a client frame up to the 16 KiB cap is read in several fills.
const READ_BUFFER_BYTES: usize = 4096;

/// Sec-WebSocket-Accept for a Sec-WebSocket-Key (RFC 6455 section 4.2.2): the key and the
/// protocol's GUID hashed with SHA-1, in base64. The SHA-1 is the one webauthn already builds.
fn accept_key(key: &[u8]) -> String {
    const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut sha = Sha1::new();
    sha.update(key);
    sha.update(GUID);
    base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

/// Set once a proxy on loopback sent no usable X-Forwarded-For, so the warning is logged once.
static UNKNOWN_ADDRESS_WARNED: AtomicBool = AtomicBool::new(false);

/// GET /api/v1/ws. Requires an Origin header equal to http.public_origin (else 403 before upgrade). Runs hello, ping and idle close,
/// the 16 KiB cap on client frames, the 10 connections per user cap and the 256 frame queue.
///
/// Mounted inside the session layer, which puts the caller's `CurrentUser` in the request, and
/// served with `ConnectInfo<SocketAddr>` on a connection that allows upgrades. The session
/// layer's own answers come first; then the hub answers, before any upgrade and in this order:
/// 405 with `Allow: GET` for a method other than GET, HEAD included;
/// 403 for a missing, repeated or foreign Origin; 401 without a session; 400 for a request
/// that is not an HTTP/1.1 upgrade
/// to `websocket` (Connection and Upgrade tokens); 426, with `Sec-WebSocket-Version: 13`, unless
/// there is exactly one `Sec-WebSocket-Version` and it is 13; 400 unless there is exactly one
/// `Sec-WebSocket-Key` and it decodes to 16 bytes; 429 past a per session, per user or per
/// address cap;
/// 503 past the hub's maximum or once `Hub::close_all` has run.
pub fn router<S>(handler: Arc<dyn InboundHandler>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Hub: FromRef<S>,
{
    Router::new().route(
        "/ws",
        any(
            move |State(hub): State<Hub>,
                  ConnectInfo(peer): ConnectInfo<SocketAddr>,
                  user: Result<CurrentUser, ApiError>,
                  req: Request| {
                upgrade_socket(hub, handler.clone(), peer, user, req)
            },
        ),
    )
}

async fn upgrade_socket(
    hub: Hub,
    handler: Arc<dyn InboundHandler>,
    peer: SocketAddr,
    user: Result<CurrentUser, ApiError>,
    mut req: Request,
) -> Response {
    if req.method() != Method::GET {
        let mut refused = StatusCode::METHOD_NOT_ALLOWED.into_response();
        refused
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return refused;
    }
    let headers = req.headers();
    let origins: Vec<_> = headers.get_all(header::ORIGIN).iter().collect();
    let origin_ok =
        matches!(origins.as_slice(), [only] if only.as_bytes() == hub.public_origin().as_bytes());
    if !origin_ok {
        return ApiError::new(ErrorCode::Forbidden, "the request's origin is not allowed")
            .into_response();
    }
    let user = match user {
        Ok(user) => user,
        Err(e) => return e.into_response(),
    };
    let key = match upgrade_key(req.version(), headers) {
        Ok(key) => key,
        Err(refusal) => return refusal,
    };
    let protocol = offers_subprotocol(headers);
    let (ip, forwarded) = sn_core::limits::client_ip_trusted(headers, peer);
    let address = if peer.ip().to_canonical().is_loopback() && !forwarded {
        if !UNKNOWN_ADDRESS_WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "a WebSocket upgrade came from loopback without a usable X-Forwarded-For; \
                 the proxy is misconfigured and no per address cap applies to such upgrades"
            );
        }
        None
    } else {
        Some(ip)
    };
    let Some(on_upgrade) = req.extensions_mut().remove::<OnUpgrade>() else {
        return ApiError::new(ErrorCode::BadRequest, "the connection cannot be upgraded")
            .into_response();
    };
    let slot = match hub.reserve(user.user_id, user.session_id, address) {
        Ok(slot) => slot,
        Err(Refusal::Unavailable) => {
            return ApiError::new(ErrorCode::Unavailable, "no socket can be opened now")
                .into_response();
        }
        Err(Refusal::Full) => {
            return ApiError::new(ErrorCode::RateLimited, "too many open sockets").into_response();
        }
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER_BYTES)
        .max_frame_size(Some(CLIENT_FRAME_MAX_BYTES))
        .max_message_size(Some(CLIENT_FRAME_MAX_BYTES));
    // The slot moves into the task; if the upgrade fails the task ends and the slot drops.
    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else {
            return;
        };
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        crate::conn::run(hub, handler, user, slot, socket).await;
    });
    let mut response = StatusCode::SWITCHING_PROTOCOLS.into_response();
    let h = response.headers_mut();
    h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    if let Ok(accept) = HeaderValue::from_str(&accept_key(key.as_bytes())) {
        h.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    }
    if protocol {
        h.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(SUBPROTOCOL),
        );
    }
    response
}

/// The `Sec-WebSocket-Key` of an HTTP/1.1 WebSocket upgrade (RFC 6455 section 4.2.1), or the
/// answer that refuses the request.
fn upgrade_key(version: Version, headers: &HeaderMap) -> Result<HeaderValue, Response> {
    let has_token = |name: header::HeaderName, token: &str| {
        headers.get_all(name).iter().any(|v| {
            v.to_str().is_ok_and(|v| {
                v.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(token))
            })
        })
    };
    if version != Version::HTTP_11
        || !has_token(header::CONNECTION, "upgrade")
        || !has_token(header::UPGRADE, "websocket")
    {
        return Err(
            ApiError::new(ErrorCode::BadRequest, "not a WebSocket upgrade").into_response(),
        );
    }
    let versions: Vec<_> = headers
        .get_all(header::SEC_WEBSOCKET_VERSION)
        .iter()
        .collect();
    if !matches!(versions.as_slice(), [only] if only.as_bytes() == b"13") {
        let mut refusal = StatusCode::UPGRADE_REQUIRED.into_response();
        refusal.headers_mut().insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        );
        return Err(refusal);
    }
    let keys: Vec<_> = headers.get_all(header::SEC_WEBSOCKET_KEY).iter().collect();
    match keys.as_slice() {
        [only]
            if base64::engine::general_purpose::STANDARD
                .decode(only.as_bytes())
                .is_ok_and(|nonce| nonce.len() == 16) =>
        {
            Ok((*only).clone())
        }
        _ => Err(ApiError::new(
            ErrorCode::BadRequest,
            "Sec-WebSocket-Key must be one header of 16 bytes in base64",
        )
        .into_response()),
    }
}

fn offers_subprotocol(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|p| p.trim() == SUBPROTOCOL)
}

#[cfg(test)]
mod tests {
    use super::accept_key;

    #[test]
    fn accept_key_matches_the_rfc_6455_example() {
        // RFC 6455 section 1.3.
        assert_eq!(
            accept_key(b"dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn accept_key_matches_the_handshake_it_replaced() {
        // The tests still build tungstenite's handshake, for their client.
        use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
        for key in [
            "x3JJHMbDL1EzLkh9GBhXDw==",
            "AAAAAAAAAAAAAAAAAAAAAA==",
            "/////////////////////w==",
        ] {
            assert_eq!(
                accept_key(key.as_bytes()),
                derive_accept_key(key.as_bytes())
            );
        }
    }
}
