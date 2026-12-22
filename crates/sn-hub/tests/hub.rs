#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The hub end to end: real HTTP upgrades through axum's server and a tungstenite client, over
//! in-memory pipes instead of sockets, on a paused clock. Nothing waits on the wall clock: the
//! runtime moves time forward only when every task is waiting, so a ping at 30 s arrives at
//! exactly 30 s however loaded the machine is.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use futures_util::SinkExt;
use sn_hub::{ClientFrame, CloseCode, ServerFrame};
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};

fn ack(conv: sn_core::Id, device: sn_core::Id, seq: i64) -> serde_json::Value {
    serde_json::json!({"t":"ack","conversation_id":conv,"device_id":device,"seq":seq})
}

#[tokio::test(start_paused = true)]
async fn origin_required() {
    let env = start();
    let user = id(100);
    let with = |origins: &'static [&'static str]| Open {
        origins,
        ..Open::user(user)
    };
    for origins in [
        &[][..],
        &["https://evil.test"][..],
        &[ORIGIN, ORIGIN][..],
        &["https://app.test/"][..],
    ] {
        assert_eq!(env.open_with(with(origins)).await.err(), Some(403));
    }
    // The Origin check comes before the session: a signed out request with a foreign origin is 403.
    let signed_out = |origins| Open {
        user: None,
        origins,
        ..Open::user(user)
    };
    assert_eq!(
        env.open_with(signed_out(&["https://evil.test"]))
            .await
            .err(),
        Some(403)
    );
    assert_eq!(env.open_with(signed_out(&[ORIGIN])).await.err(), Some(401));
    assert_eq!(env.hub.connection_count(), 0);
    let _ws = env.open(user).await;
    assert_eq!(env.hub.connection_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_handshake_is_strict() {
    let env = start();
    let mut user = 2_000;
    let mut next_user = || {
        user += 10;
        Some(user)
    };
    let with = |replace: &[(usize, &'static str)], extra: &[&'static str]| {
        let mut h: Vec<&str> = UPGRADE.to_vec();
        for (i, v) in replace {
            h[*i] = v;
        }
        h.extend_from_slice(extra);
        h.retain(|line| !line.is_empty());
        h
    };
    // Accepted: 101 with the accept key of RFC 6455's example; sn.v1 only when offered.
    let (status, head) = env
        .raw(&upgrade_request(
            "GET",
            "HTTP/1.1",
            next_user(),
            &with(&[], &["Sec-WebSocket-Protocol: foo, sn.v1"]),
        ))
        .await;
    assert_eq!(status, 101, "{head}");
    assert!(
        head.contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
        "{head}"
    );
    assert!(head.contains("sec-websocket-protocol: sn.v1"), "{head}");
    for offered in [&["Sec-WebSocket-Protocol: foo"][..], &[][..]] {
        let (status, head) = env
            .raw(&upgrade_request(
                "GET",
                "HTTP/1.1",
                next_user(),
                &with(&[], offered),
            ))
            .await;
        assert_eq!(status, 101, "{head}");
        assert!(!head.contains("sec-websocket-protocol"), "{head}");
    }
    // Refusals, each with the one header or line that is wrong.
    let cases: Vec<(&str, &str, Vec<&str>, u16)> = vec![
        ("POST", "HTTP/1.1", with(&[], &[]), 405),
        ("HEAD", "HTTP/1.1", with(&[], &[]), 405),
        ("GET", "HTTP/1.0", with(&[], &[]), 400),
        // HTTP/1.0 is refused for itself, before the version header is read.
        (
            "GET",
            "HTTP/1.0",
            with(&[(3, "Sec-WebSocket-Version: 8")], &[]),
            400,
        ),
        (
            "GET",
            "HTTP/1.1",
            with(&[(1, "Connection: keep-alive")], &[]),
            400,
        ),
        ("GET", "HTTP/1.1", with(&[(0, "Upgrade: h2c")], &[]), 400),
        (
            "GET",
            "HTTP/1.1",
            with(&[(3, "Sec-WebSocket-Version: 8")], &[]),
            426,
        ),
        ("GET", "HTTP/1.1", with(&[(3, "")], &[]), 426),
        (
            "GET",
            "HTTP/1.1",
            with(&[(3, "Sec-WebSocket-Version: 13, 8")], &[]),
            426,
        ),
        (
            "GET",
            "HTTP/1.1",
            with(&[], &["Sec-WebSocket-Version: 8"]),
            426,
        ),
        ("GET", "HTTP/1.1", with(&[(2, "")], &[]), 400),
        (
            "GET",
            "HTTP/1.1",
            with(&[(2, "Sec-WebSocket-Key: abc")], &[]),
            400,
        ),
        (
            "GET",
            "HTTP/1.1",
            with(&[(2, "Sec-WebSocket-Key: !!!!!!!!!!!!!!!!!!!!!!==")], &[]),
            400,
        ),
        // 17 bytes.
        (
            "GET",
            "HTTP/1.1",
            with(&[(2, "Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAAA=")], &[]),
            400,
        ),
        (
            "GET",
            "HTTP/1.1",
            with(&[], &["Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA=="]),
            400,
        ),
        (
            "GET",
            "HTTP/1.1",
            with(&[(4, "Origin: https://evil.test")], &[]),
            403,
        ),
    ];
    for (method, version, headers, want) in cases {
        let (status, head) = env
            .raw(&upgrade_request(method, version, next_user(), &headers))
            .await;
        assert_eq!(status, want, "{method} {version} {headers:?}: {head}");
        if want == 426 {
            assert!(head.contains("sec-websocket-version: 13"), "{head}");
        }
    }
    // The method is checked first, before the origin and the session, and 405 names GET alone.
    for (method, user, origin) in [
        ("POST", None, "Origin: https://evil.test"),
        ("HEAD", None, ""),
        ("PUT", next_user(), "Origin: https://evil.test"),
    ] {
        let (status, head) = env
            .raw(&upgrade_request(
                method,
                "HTTP/1.1",
                user,
                &with(&[(4, origin)], &[]),
            ))
            .await;
        assert_eq!(status, 405, "{method}: {head}");
        let allow: Vec<&str> = head.lines().filter(|l| l.starts_with("allow:")).collect();
        assert_eq!(allow, ["allow: get"], "{method}: {head}");
    }
    let (status, _) = env
        .raw(&upgrade_request("GET", "HTTP/1.1", None, &with(&[], &[])))
        .await;
    assert_eq!(status, 401);
    // 429: a fifth socket of one session waiting for hello.
    let busy = next_user();
    for _ in 0..4 {
        let (status, _) = env
            .raw(&upgrade_request("GET", "HTTP/1.1", busy, &with(&[], &[])))
            .await;
        assert_eq!(status, 101);
    }
    let (status, _) = env
        .raw(&upgrade_request("GET", "HTTP/1.1", busy, &with(&[], &[])))
        .await;
    assert_eq!(status, 429);
    // 503 after close_all.
    let _ = env.hub.close_all(Duration::from_secs(10)).await;
    let (status, _) = env
        .raw(&upgrade_request(
            "GET",
            "HTTP/1.1",
            next_user(),
            &with(&[], &[]),
        ))
        .await;
    assert_eq!(status, 503);
}

#[tokio::test(start_paused = true)]
async fn hello_then_ready() {
    let env = start();
    let (user, device) = (id(200), id(201));
    env.own(user, device);

    let mut plain = env.open(user).await;
    assert_eq!(env.hub.connection_count(), 1);
    // A socket that has not said hello gets no pushes and does not make its user online.
    assert!(!env.hub.online(user));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 0);
    hello(&mut plain, None).await;
    assert!(env.hub.online(user));
    assert!(!env.hub.device_online(device));

    let _with_device = env.connect(user, Some(device)).await;
    assert!(env.hub.device_online(device));
    assert_eq!(env.hub.connection_count(), 2);
    assert!(env.metric("sn_ws_connections 2"));
    assert!(env.metric("sn_ws_frames_sent_total{t=\"ready\"} 2"));
}

#[tokio::test(start_paused = true)]
async fn on_connect_refusal_closes_4003() {
    let mut env = start();
    let (owner, intruder, device) = (id(300), id(310), id(301));
    env.own(owner, device);

    let mut ws = env.open(intruder).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": device}),
    )
    .await;
    assert_eq!(next(&mut ws).await, Got::Closed(Some(4003)));
    env.settle(0).await;
    assert!(!env.hub.device_online(device));
    assert!(!env.hub.online(intruder));
    // A socket refused at hello never connected, so it is not reported as a disconnect.
    assert!(env.disconnects.try_recv().is_err());

    // The owner's own hello with the same device is accepted.
    let _ok = env.connect(owner, Some(device)).await;
    assert!(env.hub.device_online(device));
}

#[tokio::test(start_paused = true)]
async fn on_connect_timeout_closes_1013() {
    let env = start();
    env.fake.hang_connect.store(true, Ordering::SeqCst);
    let mut ws = env.open(id(320)).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    let sent = Instant::now();
    // A slow server is not a refused device: 1013, never 4003.
    assert_eq!(next(&mut ws).await, Got::Closed(Some(1013)));
    // A lone hello's 10 ms check, then the handler's 10 s.
    assert_eq!(sent.elapsed(), Duration::from_millis(10_010));
    env.settle(0).await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_handler_closes_1011() {
    let mut env = start();
    let (user, device) = (id(330), id(331));
    env.own(user, device);
    let mut ws = env.connect(user, Some(device)).await;
    env.fake.panic_frame.store(true, Ordering::SeqCst);
    send_json(&mut ws, ack(id(1), device, 1)).await;
    assert_eq!(close_code(&mut ws).await, Some(1011));
    // on_disconnect still runs, and the hub holds nothing of it.
    assert_eq!(env.disconnects.recv().await.unwrap(), (user, Some(device)));
    env.settle(0).await;

    env.fake.panic_connect.store(true, Ordering::SeqCst);
    let mut ws = env.open(id(340)).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut ws).await, Got::Closed(Some(1011)));
    env.settle(0).await;
}

#[tokio::test(start_paused = true)]
async fn an_idle_close_stops_deliveries_at_once() {
    let env = start();
    let (user, device) = (id(350), id(351));
    env.own(user, device);
    // The client neither reads nor speaks; its pipe holds 64 bytes, so the close frame stalls.
    let mut ws = env
        .open_with(Open {
            pipe_bytes: 64,
            ..Open::user(user)
        })
        .await
        .unwrap();
    hello(&mut ws, Some(device)).await;
    tokio::time::sleep(Duration::from_secs(90) + Duration::from_millis(1)).await;
    // Idle: still in the registry while its close frame waits, but offline and taking nothing.
    assert_eq!(env.hub.connection_count(), 1);
    assert!(!env.hub.device_online(device));
    assert!(!env.hub.online(user));
    assert!(!env.hub.send_to_device(device, ServerFrame::Resync));
    drop(ws);
}

#[tokio::test(start_paused = true)]
async fn ping_and_idle_close() {
    let env = start();
    let mut ws = env.connect(id(400), None).await;
    let ready_at = Instant::now();

    assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
    assert_eq!(ready_at.elapsed(), Duration::from_secs(30));
    tokio::time::sleep(Duration::from_secs(10)).await;
    send_json(&mut ws, serde_json::json!({"t": "pong"})).await;

    // The pong at 40 s moves the idle deadline to 130 s; pings keep their 30 s period.
    let mut pings = Vec::new();
    let code = loop {
        match next(&mut ws).await {
            Got::Frame(ServerFrame::Ping) => pings.push(ready_at.elapsed().as_secs()),
            Got::Frame(other) => panic!("unexpected {other:?}"),
            Got::Closed(code) => break code,
        }
    };
    assert_eq!(pings, vec![60, 90, 120]);
    assert_eq!(code, Some(CloseCode::IDLE.0));
    assert_eq!(ready_at.elapsed(), Duration::from_secs(130));
    drop(ws);
    env.settle(0).await;

    // A socket that never says hello is closed at the same idle limit.
    let mut silent = env.open(id(401)).await;
    let opened = Instant::now();
    assert_eq!(close_code(&mut silent).await, Some(4000));
    assert_eq!(opened.elapsed(), Duration::from_secs(90));
}

#[tokio::test(start_paused = true)]
async fn client_frame_too_large_closes_1009() {
    let env = start();
    let mut ws = env.connect(id(500), None).await;

    // Exactly 16 KiB is accepted: a pong padded with spaces.
    let mut at_cap = String::from("{\"t\":\"pong\"}");
    at_cap.push_str(&" ".repeat(sn_hub::CLIENT_FRAME_MAX_BYTES - at_cap.len()));
    assert_eq!(at_cap.len(), 16 * 1024);
    ws.send(Message::text(at_cap)).await.unwrap();
    let sent_at = Instant::now();
    assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
    assert!(env.hub.online(id(500)));

    // One byte more closes with 1009.
    let mut over = String::from("{\"t\":\"pong\"}");
    over.push_str(&" ".repeat(sn_hub::CLIENT_FRAME_MAX_BYTES + 1 - over.len()));
    ws.send(Message::text(over)).await.unwrap();
    assert_eq!(close_code(&mut ws).await, Some(1009));
    assert!(sent_at.elapsed() < Duration::from_secs(31));
}

#[tokio::test(start_paused = true)]
async fn frame_size_is_read_from_the_header() {
    let env = start();
    // A header announcing 512 KiB, under any message cap a larger frame cap would leave, and no
    // payload: the socket closes at once, without waiting for bytes that never come.
    let mut ws = env.connect(id(510), None).await;
    let mut header = vec![0x81, 0xFF];
    header.extend_from_slice(&(512u64 * 1024).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    ws.get_mut().write_all(&header).await.unwrap();
    let sent = Instant::now();
    assert_eq!(close_code(&mut ws).await, Some(1009));
    assert!(sent.elapsed() < Duration::from_secs(1));

    // A message of two 10 KiB fragments, each under the frame cap, is over the message cap.
    let mut ws = env.connect(id(511), None).await;
    let mut body = String::from("{\"t\":\"pong\"}");
    body.push_str(&" ".repeat(20 * 1024 - body.len()));
    let (first, rest) = body.as_bytes().split_at(10 * 1024);
    let mut a = Frame::message(first.to_vec(), OpCode::Data(Data::Text), false);
    a.header_mut().is_final = false;
    let b = Frame::message(rest.to_vec(), OpCode::Data(Data::Continue), true);
    ws.send(Message::Frame(a)).await.unwrap();
    ws.send(Message::Frame(b)).await.unwrap();
    assert_eq!(close_code(&mut ws).await, Some(1009));
}

#[tokio::test(start_paused = true)]
async fn the_drain_stops_at_its_byte_bound() {
    let env = start();
    let mut ws = env.connect(id(520), None).await;
    // A header announcing 8 MiB, then its payload without a pause: the server closes with 1009,
    // reads off at most 1 MiB, then drops the connection, and the client's write fails.
    let mut header = vec![0x81, 0xFF];
    header.extend_from_slice(&(8u64 << 20).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    let raw = ws.get_mut();
    raw.write_all(&header).await.unwrap();
    let payload = vec![b' '; 8 << 20];
    assert!(raw.write_all(&payload).await.is_err());
    env.settle(0).await;
}

#[tokio::test(start_paused = true)]
async fn the_connection_ends_with_the_close_handshake() {
    use futures_util::StreamExt;
    let env = start();
    // Reads on until the close handshake is over, the client answering the server's close on
    // the way, then until the server ends the connection itself.
    async fn ended_after(ws: &mut Client) -> Duration {
        use tokio::io::AsyncReadExt;
        let t0 = Instant::now();
        while let Some(Ok(_)) = ws.next().await {}
        let mut buf = [0u8; 64];
        while ws.get_mut().read(&mut buf).await.unwrap_or(0) > 0 {}
        t0.elapsed()
    }
    // The server closes: once the client's answer is read, the server drops the connection.
    let user = id(530);
    let mut ws = env.connect(user, None).await;
    env.hub.close_user(user);
    assert_eq!(close_code(&mut ws).await, Some(4002));
    let waited = ended_after(&mut ws).await;
    assert!(waited < Duration::from_millis(10), "{waited:?}");
    // The client closes: the echo goes, and the connection ends with it.
    let mut ws = env.connect(id(540), None).await;
    ws.close(None).await.unwrap();
    let waited = ended_after(&mut ws).await;
    assert!(waited < Duration::from_millis(10), "{waited:?}");
    env.settle(0).await;
}

#[tokio::test(start_paused = true)]
async fn malformed_closes_1003() {
    let env = start();
    let bad: Vec<Message> = vec![
        Message::text("not json"),
        Message::text("{\"t\":\"launch\"}"),
        Message::text("{\"t\":\"ack\",\"conversation_id\":\"1\"}"),
        Message::text("[1,2]"),
        Message::binary(vec![1u8, 2, 3]),
    ];
    for (i, msg) in bad.into_iter().enumerate() {
        let mut ws = env.connect(id(600 + i as i64 * 10), None).await;
        ws.send(msg.clone()).await.unwrap();
        assert_eq!(close_code(&mut ws).await, Some(1003), "{msg:?}");
    }

    // The first frame must be hello.
    let mut ws = env.open(id(690)).await;
    send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
    assert_eq!(close_code(&mut ws).await, Some(1003));
    // Invalid UTF-8 in a text frame is malformed too.
    let mut ws = env.connect(id(692), None).await;
    ws.get_mut()
        .write_all(&[0x81, 0x82, 0, 0, 0, 0, 0xC3, 0x28])
        .await
        .unwrap();
    assert_eq!(close_code(&mut ws).await, Some(1003));
}

#[tokio::test(start_paused = true)]
async fn queue_full_closes_4001() {
    let env = start();
    let (user, device) = (id(700), id(701));
    env.own(user, device);
    // A pipe of 64 bytes: the client reads nothing, so the server's first push stalls.
    let mut ws = env
        .open_with(Open {
            pipe_bytes: 64,
            ..Open::user(user)
        })
        .await
        .unwrap();
    hello(&mut ws, Some(device)).await;

    let accepted: Vec<bool> = (0..300)
        .map(|_| env.hub.send_to_device(device, ServerFrame::Resync))
        .collect();
    assert!(accepted[..sn_hub::QUEUE_FRAMES].iter().all(|ok| *ok));
    assert!(accepted[sn_hub::QUEUE_FRAMES..].iter().all(|ok| !*ok));
    assert!(!env.hub.device_online(device));
    assert!(!env.hub.online(user));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 0);
    assert!(env.metric("sn_ws_queue_full_total 1"));

    assert_eq!(close_code(&mut ws).await, Some(4001));
}

#[tokio::test(start_paused = true)]
async fn queue_bytes_full_closes_4001() {
    let env = start();
    let (user, device) = (id(750), id(751));
    env.own(user, device);
    let mut ws = env
        .open_with(Open {
            pipe_bytes: 64,
            ..Open::user(user)
        })
        .await
        .unwrap();
    hello(&mut ws, Some(device)).await;

    // Frames of about 300 KiB: the queue holds up to 2 MiB of them.
    let big = ServerFrame::Conversation {
        conversation: serde_json::json!({"pad": "x".repeat(300 * 1024)}),
    };
    let accepted: Vec<bool> = (0..10)
        .map(|_| env.hub.send_to_device(device, big.clone()))
        .collect();
    let taken = accepted.iter().take_while(|ok| **ok).count();
    let len = serde_json::to_string(&big).unwrap().len();
    assert_eq!(taken, sn_hub::QUEUE_BYTES / len);
    assert!(taken < sn_hub::QUEUE_FRAMES);
    assert!(accepted[taken..].iter().all(|ok| !*ok));
    assert!(!env.hub.device_online(device));
    assert_eq!(close_code(&mut ws).await, Some(4001));
}

#[tokio::test(start_paused = true)]
async fn queue_bytes_are_released_as_frames_leave() {
    let env = start();
    let (user, device) = (id(760), id(761));
    env.own(user, device);
    let mut ws = env.connect(user, Some(device)).await;
    let big = ServerFrame::Conversation {
        conversation: serde_json::json!({"pad": "x".repeat(300 * 1024)}),
    };
    // 3 MiB over the socket's life, read as it comes: more than the queue's bound in total, never
    // at once.
    for _ in 0..10 {
        assert!(env.hub.send_to_device(device, big.clone()));
        assert_eq!(next_frame(&mut ws).await, big);
    }
    assert!(env.hub.device_online(device));
    assert!(env.metric("sn_ws_queue_full_total 0"));
}

#[tokio::test(start_paused = true)]
async fn server_frame_over_1_mib_refused() {
    let env = start();
    let (user, device) = (id(770), id(771));
    env.own(user, device);
    let mut ws = env.connect(user, Some(device)).await;
    let huge = ServerFrame::Conversation {
        conversation: serde_json::json!({"pad": "x".repeat(sn_hub::SERVER_FRAME_MAX_BYTES)}),
    };
    assert!(!env.hub.send_to_device(device, huge.clone()));
    assert_eq!(env.hub.send_to_user(user, huge), 0);
    assert!(env.metric("sn_ws_frames_too_big_total 2"));
    // The socket is untouched: the next frame is the ping.
    assert!(env.hub.device_online(device));
    assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
}

#[tokio::test(start_paused = true)]
async fn ten_connections_per_user() {
    let env = start();
    let user = id(800);
    let (s1, s2, s3, s4, s5) = (id(1), id(2), id(3), id(4), id(5));
    let mut open = Vec::new();
    for session in [s1, s1, s1, s1, s2, s2, s2, s2, s3, s3] {
        open.push(env.connect_session(user, session).await);
    }
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for ws in &mut open {
        assert_eq!(next_frame(ws).await, ServerFrame::Resync);
    }
    // Sockets that wait for hello count apart and evict nobody: four of another session open.
    let mut waiting = Vec::new();
    for _ in 0..4 {
        waiting.push(env.open_session(user, s4).await);
    }
    // A fifth waiting socket of that session is refused.
    assert_eq!(
        env.open_with(Open {
            session: Some(s4),
            ..Open::user(user)
        })
        .await
        .err(),
        Some(429)
    );
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for ws in &mut open {
        assert_eq!(next_frame(ws).await, ServerFrame::Resync);
    }

    // A session holding none of the ten is let in at hello: the session holding the most gives
    // its oldest socket with 4004, at once. s1 and s2 hold 4 each; s2's newest socket is the more
    // recent, so s2, the newcomer side, gives way.
    hello(&mut waiting[0], None).await;
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    assert_eq!(close_code(&mut open[4]).await, Some(4004));
    // Then s1 holds the most, 4 against s4's 1 and the one it admits.
    hello(&mut waiting[1], None).await;
    assert_eq!(close_code(&mut open[0]).await, Some(4004));
    // Now s1 and s2 hold 3, s3 and s4 hold 2: s2's newest is the more recent.
    let _s5 = env.connect_session(user, s5).await;
    assert_eq!(close_code(&mut open[5]).await, Some(4004));
    // Every other socket is untouched and the user holds exactly ten.
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for i in [1, 2, 3, 6, 7, 8, 9] {
        assert_eq!(next_frame(&mut open[i]).await, ServerFrame::Resync);
    }
    // Another user is not held back by this one's cap.
    let _other = env.connect(id(810), None).await;
}

#[tokio::test(start_paused = true)]
async fn two_sockets_let_in_together_keep_ten() {
    let env = start();
    let user = id(860);
    let (s1, s2, s3, s4, s5) = (id(21), id(22), id(23), id(24), id(25));
    let mut open = Vec::new();
    for session in [s1, s1, s1, s1, s2, s2, s2, s2, s3, s3] {
        open.push(env.connect_session(user, session).await);
    }
    // Two new sessions say hello together: they share one check and become active in the same
    // turn, before the socket the first evicts has run.
    let mut a = env.open_session(user, s4).await;
    let mut b = env.open_session(user, s5).await;
    for ws in [&mut a, &mut b] {
        send_json(ws, serde_json::json!({"t": "hello", "device_id": null})).await;
    }
    for ws in [&mut a, &mut b] {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    // Each evicted a different socket: s2's oldest (the tie goes to the newcomer side), then
    // s1's.
    assert_eq!(close_code(&mut open[0]).await, Some(4004));
    assert_eq!(close_code(&mut open[4]).await, Some(4004));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
}

#[tokio::test(start_paused = true)]
async fn a_stolen_session_churns_itself_not_the_owner() {
    let env = start();
    let user = id(890);
    let (s1, s2, s3, stolen) = (id(31), id(32), id(33), id(34));
    // The owner's established sockets: ten over three sessions.
    let mut owner = Vec::new();
    for session in [s1, s1, s1, s1, s2, s2, s2, s2, s3, s3] {
        owner.push(env.connect_session(user, session).await);
    }
    // The thief reconnects its one session over and over.
    let mut thief = Vec::new();
    for _ in 0..30 {
        thief.push(env.connect_session(user, stolen).await);
    }
    // It took two of the owner's (s2's oldest on the tie, then s1's oldest) and since then evicts
    // only its own: it never holds as many as a session it would evict from.
    assert_eq!(close_code(&mut owner[4]).await, Some(4004));
    assert_eq!(close_code(&mut owner[0]).await, Some(4004));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for i in [1, 2, 3, 5, 6, 7, 8, 9] {
        assert_eq!(next_frame(&mut owner[i]).await, ServerFrame::Resync);
    }
    for ws in thief.iter_mut().take(28) {
        assert_eq!(close_code(ws).await, Some(4004));
    }
    for ws in thief.iter_mut().skip(28) {
        assert_eq!(next_frame(ws).await, ServerFrame::Resync);
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_takes_only_from_one_two_ahead() {
    let env = start();
    let user = id(1800);
    let (a, b, c, d) = (id(1801), id(1802), id(1803), id(1804));
    let mut open = Vec::new();
    for session in [a, a, a, a, b, b, c, c, d, d] {
        open.push(env.connect_session(user, session).await);
    }
    // B holds 2 and A 4, two more: B's new socket takes A's oldest.
    let _b3 = env.connect_session(user, b).await;
    assert_eq!(close_code(&mut open[0]).await, Some(4004));
    // Now A holds 3 and B 3: B's next closes its own oldest, A keeps its three.
    let _b4 = env.connect_session(user, b).await;
    assert_eq!(close_code(&mut open[4]).await, Some(4004));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for i in [1, 2, 3, 5, 6, 7, 8, 9] {
        assert_eq!(next_frame(&mut open[i]).await, ServerFrame::Resync);
    }
}

#[tokio::test(start_paused = true)]
async fn eleven_sessions_of_one_socket_hold_ten() {
    let env = start();
    let user = id(1950);
    let mut open = Vec::new();
    for s in 0..11 {
        open.push(env.connect_session(user, id(1960 + s)).await);
    }
    // The eleventh session held none, so it took a place from the largest: on the tie, the
    // newest of the ten, the tenth session's socket.
    assert_eq!(close_code(&mut open[9]).await, Some(4004));
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 10);
    for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 10] {
        assert_eq!(next_frame(&mut open[i]).await, ServerFrame::Resync);
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_holds_at_most_four() {
    let env = start();
    let user = id(850);
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(env.connect(user, None).await);
    }
    // A fifth socket evicts nothing until it is past hello.
    let mut fifth = env.open(user).await;
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 4);
    for ws in &mut open {
        assert_eq!(next_frame(ws).await, ServerFrame::Resync);
    }
    hello(&mut fifth, None).await;
    assert_eq!(close_code(&mut open[0]).await, Some(4004));
    // The others are untouched, and the session holds four.
    assert_eq!(env.hub.send_to_user(user, ServerFrame::Resync), 4);
    for ws in open.iter_mut().skip(1) {
        assert_eq!(next_frame(ws).await, ServerFrame::Resync);
    }
}

#[tokio::test(start_paused = true)]
async fn a_user_holds_at_most_ten_waiting() {
    let env = start();
    let user = id(870);
    // The shape: many sessions of one account, each from its own address, none saying
    // hello. Four per session and a hundred per address would let it hold the hub.
    const ADDRS: [&str; 6] = [
        "10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4", "10.0.0.5", "10.0.0.6",
    ];
    let from = |s: usize| Open {
        session: Some(id(900 + s as i64 * 10)),
        addr: ADDRS[s],
        ..Open::user(user)
    };
    let mut waiting = Vec::new();
    for n in 0..10 {
        waiting.push(env.open_with(from(n / 3)).await.unwrap());
    }
    // An eleventh waiting socket of the user is refused, whatever its session and address.
    assert_eq!(env.open_with(from(5)).await.err(), Some(429));
    assert_eq!(env.open_with(from(3)).await.err(), Some(429));
    // Another account is untouched.
    let _other = env.connect(id(880), None).await;
    // A socket past hello frees its place.
    hello(&mut waiting[0], None).await;
    let _late = env.open_with(from(5)).await.unwrap();
    assert_eq!(env.open_with(from(5)).await.err(), Some(429));
}

#[tokio::test(start_paused = true)]
async fn hundred_connections_per_address() {
    let env = start();
    let from = |user: i64, addr: &'static str| Open {
        addr,
        ..Open::user(id(user))
    };
    let mut open = Vec::new();
    for u in 0..sn_hub::MAX_CONNECTIONS_PER_ADDRESS {
        open.push(
            env.open_with(from(10_000 + u as i64 * 10, "2001:db8::1"))
                .await
                .unwrap(),
        );
    }
    // Another address in the same /64 counts as the same client.
    assert_eq!(
        env.open_with(from(20_000, "2001:db8::ffff")).await.err(),
        Some(429)
    );
    // Another /64 is another client.
    let _ok = env
        .open_with(from(20_010, "2001:db8:0:1::1"))
        .await
        .unwrap();

    // Only sockets before hello count: one that says hello frees its place.
    hello(&mut open[0], None).await;
    let mut late = env.open_with(from(20_020, "2001:db8::2")).await.unwrap();
    assert_eq!(
        env.open_with(from(20_030, "2001:db8::3")).await.err(),
        Some(429)
    );

    // Sockets that leave give their places back.
    hello(&mut late, None).await;
    open.truncate(1);
    env.settle(3).await;
    for u in 0..sn_hub::MAX_CONNECTIONS_PER_ADDRESS - 1 {
        open.push(
            env.open_with(from(30_000 + u as i64 * 10, "2001:db8::4"))
                .await
                .unwrap(),
        );
    }
}

#[tokio::test(start_paused = true)]
async fn loopback_without_a_forwarded_address_is_not_counted() {
    let env = start();
    let from_proxy = |user: i64, forwarded: Option<&'static str>| Open {
        addr: "127.0.0.1",
        forwarded,
        ..Open::user(id(user))
    };
    // A proxy that sends no usable X-Forwarded-For: every client would share 127.0.0.1, so no
    // address cap applies.
    let mut open = Vec::new();
    for u in 0..sn_hub::MAX_CONNECTIONS_PER_ADDRESS + 20 {
        open.push(
            env.open_with(from_proxy(40_000 + u as i64 * 10, None))
                .await
                .unwrap(),
        );
    }
    // Through the proxy with the header, the forwarded address is counted.
    for u in 0..sn_hub::MAX_CONNECTIONS_PER_ADDRESS {
        open.push(
            env.open_with(from_proxy(50_000 + u as i64 * 10, Some("198.51.100.9")))
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        env.open_with(from_proxy(60_000, Some("198.51.100.9")))
            .await
            .err(),
        Some(429)
    );
}

#[tokio::test(start_paused = true)]
async fn hub_wide_cap_answers_503() {
    let env = start_with_max(3);
    let from = |user: i64, addr: &'static str| Open {
        addr,
        ..Open::user(id(user))
    };
    let mut open = Vec::new();
    for (u, addr) in [
        (70_000, "198.51.100.1"),
        (70_010, "198.51.100.2"),
        (70_020, "198.51.100.3"),
    ] {
        open.push(env.open_with(from(u, addr)).await.unwrap());
    }
    assert_eq!(
        env.open_with(from(70_100, "198.51.100.4")).await.err(),
        Some(503)
    );
    drop(open.pop());
    env.settle(2).await;
    let _again = env.open_with(from(70_100, "198.51.100.4")).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn one_address_holds_a_tenth_of_the_hub() {
    let env = start_with_max(30);
    let from = |user: i64, addr: &'static str| Open {
        addr,
        ..Open::user(id(user))
    };
    // Three sockets, past hello or not, fill one address's share of 30.
    let mut open = Vec::new();
    for u in 0..3 {
        let mut ws = env
            .open_with(from(71_000 + u * 10, "2001:db8:5::1"))
            .await
            .unwrap();
        hello(&mut ws, None).await;
        open.push(ws);
    }
    assert_eq!(
        env.open_with(from(71_100, "2001:db8:5::2")).await.err(),
        Some(429)
    );
    // Another address is another share.
    let _ok = env.open_with(from(71_110, "198.51.100.5")).await.unwrap();
    // A socket that leaves gives its place back.
    drop(open.pop());
    env.settle(3).await;
    let _back = env.open_with(from(71_120, "2001:db8:5::3")).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn foreign_device_frame_dropped() {
    let mut env = start();
    let (user, own, foreign) = (id(900), id(901), id(911));
    env.own(user, own);
    env.own(id(910), foreign);
    let conv = id(950);

    let mut ws = env.connect(user, Some(own)).await;
    send_json(&mut ws, ack(conv, foreign, 7)).await;
    send_json(
        &mut ws,
        serde_json::json!({"t":"typing","conversation_id":conv,"device_id":foreign}),
    )
    .await;
    // A second hello cannot switch the socket to another device.
    send_json(
        &mut ws,
        serde_json::json!({"t":"hello","device_id":foreign}),
    )
    .await;
    send_json(&mut ws, ack(conv, foreign, 8)).await;
    send_json(&mut ws, ack(conv, own, 9)).await;
    let got = env.frames.recv().await.unwrap();
    assert_eq!(
        got,
        (
            user,
            Some(own),
            ClientFrame::Ack {
                conversation_id: conv,
                device_id: own,
                seq: 9
            }
        )
    );
    assert!(env.frames.try_recv().is_err());
    assert!(!env.hub.device_online(foreign));

    // A socket with no device passes on no device frame at all.
    let mut none = env.connect(user, None).await;
    send_json(&mut none, ack(conv, own, 10)).await;
    send_json(
        &mut ws,
        serde_json::json!({"t":"typing","conversation_id":conv,"device_id":own}),
    )
    .await;
    let got = env.frames.recv().await.unwrap();
    assert_eq!(
        got.2,
        ClientFrame::Typing {
            conversation_id: conv,
            device_id: own
        }
    );
    assert!(env.frames.try_recv().is_err());
    // The socket stays open: dropping is not closing.
    assert!(env.hub.device_online(own));
}

#[tokio::test(start_paused = true)]
async fn a_slow_handler_does_not_stop_the_socket() {
    let mut env = start();
    let (user, device) = (id(960), id(961));
    env.own(user, device);
    env.fake.hang_frame.store(true, Ordering::SeqCst);
    let mut ws = env.connect(user, Some(device)).await;
    let ready_at = Instant::now();
    send_json(&mut ws, ack(id(1), device, 1)).await;
    env.frames.recv().await.unwrap();
    // The handler never returns, and still pings go out and pushes arrive.
    assert!(env.hub.send_to_device(device, ServerFrame::Resync));
    let pushed = tokio::time::timeout(Duration::from_secs(1), next_frame(&mut ws)).await;
    assert_eq!(
        pushed.expect("a push while the handler works"),
        ServerFrame::Resync
    );
    assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
    assert_eq!(ready_at.elapsed(), Duration::from_secs(30));
    send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
    assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
    // And the session close is immediate.
    assert_eq!(env.hub.close_session(session_of(user)), 1);
    assert_eq!(close_code(&mut ws).await, Some(4002));
    assert_eq!(env.disconnects.recv().await.unwrap(), (user, Some(device)));
}

#[tokio::test(start_paused = true)]
async fn inbox_overflow_closes_1008() {
    let env = start();
    let (user, device) = (id(970), id(971));
    env.own(user, device);
    env.fake.hang_frame.store(true, Ordering::SeqCst);
    let mut ws = env.connect(user, Some(device)).await;
    // One frame with the handler, sixteen waiting: still open. The 16 is the contract, written out.
    for seq in 0..=16 {
        send_json(&mut ws, ack(id(1), device, seq)).await;
    }
    assert!(env.hub.send_to_device(device, ServerFrame::Resync));
    assert_eq!(next_frame(&mut ws).await, ServerFrame::Resync);
    // One more closes with 1008.
    send_json(&mut ws, ack(id(1), device, 99)).await;
    assert_eq!(close_code(&mut ws).await, Some(1008));
}

#[tokio::test(start_paused = true)]
async fn waiting_frames_reach_the_handler_in_order() {
    let mut env = start();
    let (user, device) = (id(980), id(981));
    env.own(user, device);
    *env.fake.frame_delay.lock().unwrap() = Duration::from_secs(1);
    let mut ws = env.connect(user, Some(device)).await;
    for seq in 0..=16 {
        send_json(&mut ws, ack(id(1), device, seq)).await;
    }
    let mut seen = Vec::new();
    for _ in 0..=16 {
        match env.frames.recv().await.unwrap().2 {
            ClientFrame::Ack { seq, .. } => seen.push(seq),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen, (0..=16).collect::<Vec<_>>());
    assert!(env.hub.device_online(device));
}

#[tokio::test(start_paused = true)]
async fn send_to_user_reaches_all_connections() {
    let env = start();
    let (user, other) = (id(1000), id(1010));
    let (d1, d2) = (id(1001), id(1002));
    env.own(user, d1);
    env.own(user, d2);
    let mut a = env.connect(user, Some(d1)).await;
    let mut b = env.connect(user, Some(d2)).await;
    let mut c = env.connect(user, None).await;
    let mut x = env.connect(other, None).await;

    let typing = ServerFrame::Typing {
        conversation_id: id(1),
        user_id: other,
    };
    assert_eq!(env.hub.send_to_user(user, typing.clone()), 3);
    for ws in [&mut a, &mut b, &mut c] {
        assert_eq!(next_frame(ws).await, typing);
    }
    // Only the device's own socket gets a device frame.
    assert!(env.hub.send_to_device(d2, ServerFrame::Resync));
    assert_eq!(next_frame(&mut b).await, ServerFrame::Resync);
    assert!(!env.hub.send_to_device(id(1099), ServerFrame::Resync));
    // The other user got nothing: the next frame on its socket is the 30 s ping.
    assert_eq!(next_frame(&mut x).await, ServerFrame::Ping);
    for ws in [&mut a, &mut c] {
        assert_eq!(next_frame(ws).await, ServerFrame::Ping);
    }
    assert_eq!(next_frame(&mut b).await, ServerFrame::Ping);
    assert!(env.metric("sn_ws_frames_sent_total{t=\"typing\"} 3"));
}

#[tokio::test(start_paused = true)]
async fn disconnect_cleans_state() {
    let mut env = start();
    let (user, device) = (id(1100), id(1101));
    env.own(user, device);
    let ws = env.connect(user, Some(device)).await;
    assert!(env.hub.online(user));
    drop(ws);
    assert_eq!(env.disconnects.recv().await.unwrap(), (user, Some(device)));
    env.settle(0).await;
    assert!(!env.hub.online(user));
    assert!(!env.hub.device_online(device));
    assert!(!env.hub.send_to_device(device, ServerFrame::Resync));
    assert!(env.metric("sn_ws_connections 0"));
}

#[tokio::test(start_paused = true)]
async fn a_session_ended_before_hello_gets_no_ready() {
    let env = start();
    let user = id(1200);
    let mut ws = env.open(user).await;
    env.sessions.end(session_of(user));
    tokio::time::sleep(Duration::from_secs(89)).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    // No ready, no push: the close is the first frame.
    assert_eq!(next(&mut ws).await, Got::Closed(Some(4002)));
    assert_eq!(env.sessions.calls(), vec![vec![session_of(user)]]);
}

#[tokio::test(start_paused = true)]
async fn session_ended_closes_within_a_tick() {
    let env = start();
    let user = id(1210);
    let mut ws = env.connect(user, None).await;
    let ready_at = Instant::now();
    env.sessions.end(session_of(user));
    assert_eq!(close_code(&mut ws).await, Some(4002));
    assert!(ready_at.elapsed() <= sn_hub::PING_EVERY);
}

#[tokio::test(start_paused = true)]
async fn the_session_check_is_one_call_per_tick() {
    let env = start();
    let (a, b) = (id(1220), id(1230));
    let mut open = Vec::new();
    for (user, session) in [
        (a, id(11)),
        (a, id(11)),
        (a, id(12)),
        (b, id(13)),
        (b, id(13)),
    ] {
        let mut ws = env.open_session(user, session).await;
        hello(&mut ws, None).await;
        open.push(ws);
    }
    assert_eq!(env.sessions.calls().len(), 5);
    // A socket that has not said hello is not in the tick's check.
    let _quiet = env.open_session(id(1235), id(14)).await;
    assert_eq!(next_frame(&mut open[0]).await, ServerFrame::Ping);
    let calls = env.sessions.calls();
    assert_eq!(calls.len(), 6, "{calls:?}");
    assert_eq!(calls[5], vec![id(11), id(12), id(13)]);
}

#[tokio::test(start_paused = true)]
async fn a_failing_check_closes_nobody() {
    let env = start();
    let mut open = Vec::new();
    for u in 0..20 {
        open.push(env.connect(id(1240 + u * 10), None).await);
    }
    let before = env.sessions.calls().len();
    // An outage of 150 s: the check hangs past its limit, then fails, then answers again. Clients
    // answer every 30 s, so no socket is idle.
    for period in 0..8 {
        env.sessions.set_mode(match period {
            0..=2 => HANG,
            3..=4 => FAIL,
            _ => ANSWER,
        });
        for ws in &mut open {
            send_json(ws, serde_json::json!({"t": "pong"})).await;
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    assert_eq!(env.hub.connection_count(), 20);
    assert_eq!(env.hub.send_to_user(id(1240), ServerFrame::Resync), 1);
    // One call per tick for all twenty, whatever the outage did.
    let calls = env.sessions.calls()[before..].to_vec();
    assert_eq!(calls.len(), 8, "{calls:?}");
    assert!(calls.iter().all(|c| c.len() == 20));
    assert!(env.metric("sn_ws_session_check_failures_total 5"));
    // After the outage the check answers again, and an ended session is closed at the next tick.
    env.sessions.end(session_of(id(1240)));
    assert_eq!(close_code(&mut open[0]).await, Some(4002));
}

#[tokio::test(start_paused = true)]
async fn a_panicking_check_does_not_stop_the_clock() {
    let env = start();
    let user = id(1255);
    let mut ws = env.connect(user, None).await;
    // The first tick's check panics; the clock goes on, and the panic counts as a failure.
    env.sessions.set_mode(PANIC_ONCE);
    for _ in 0..2 {
        assert_eq!(next_frame(&mut ws).await, ServerFrame::Ping);
        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
    }
    assert!(env.metric("sn_ws_session_check_failures_total 1"));
    assert!(env.metric("sn_ws_session_check_panics_total 1"));
    // A session ended after the panic is closed at the next tick.
    env.sessions.end(session_of(user));
    let ended_at = Instant::now();
    assert_eq!(close_code(&mut ws).await, Some(4002));
    assert!(ended_at.elapsed() <= Duration::from_secs(30));

    // A panic in the shared hello check lets the socket in, and counts.
    env.sessions.set_mode(PANIC_ONCE);
    let _in = env.connect(id(1256), None).await;
    assert!(env.metric("sn_ws_session_check_panics_total 2"));
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_sockets_close_after_ten_minutes_spread() {
    let env = start();
    // The check fails for ever, from before the first socket opens.
    env.sessions.set_mode(FAIL);
    let started = Instant::now();
    let (closes_tx, mut closes) = tokio::sync::mpsc::unbounded_channel();
    for u in 0..120 {
        let mut ws = env.open(id(1600 + u * 10)).await;
        hello(&mut ws, None).await;
        let closes_tx = closes_tx.clone();
        // Each client answers every 30 s, so nothing but the hub's rule closes it.
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    got = next(&mut ws) => {
                        if let Got::Closed(code) = got {
                            let _ = closes_tx.send((Instant::now(), code));
                            return;
                        }
                    }
                    _ = every.tick() => {
                        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
                    }
                }
            }
        });
    }
    let opened = started.elapsed();
    tokio::time::sleep(Duration::from_secs(12 * 60)).await;
    let mut seen = Vec::new();
    while let Ok(c) = closes.try_recv() {
        seen.push(c);
    }
    assert_eq!(
        seen.len(),
        120,
        "every socket closes once unconfirmed for 10 minutes"
    );
    let mut per_second = std::collections::HashMap::new();
    for (at, code) in &seen {
        assert_eq!(*code, Some(1013));
        let after = at.duration_since(started);
        // Not before 10 minutes from its upgrade, and within the minute's spread after that.
        assert!(after >= Duration::from_secs(600), "{after:?}");
        assert!(after <= opened + Duration::from_secs(600 + 61), "{after:?}");
        *per_second.entry(after.as_secs()).or_insert(0) += 1;
    }
    // Spread: about a sixtieth a second, never many at one instant.
    assert!(per_second.values().all(|n| *n <= 6), "{per_second:?}");
    assert!(per_second.len() >= 40, "{per_second:?}");
}

#[tokio::test(start_paused = true)]
async fn the_tick_leaves_sockets_before_hello_alone() {
    let env = start();
    let user = id(1700);
    let mut active = env.connect(user, None).await;
    let mut waiting = env.open(user).await;
    env.sessions.end(session_of(user));
    assert_eq!(close_code(&mut active).await, Some(4002));
    drop(active);
    // The tick closed the active socket alone; the one of the same session that has not said
    // hello is left to the check of its hello.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(env.hub.connection_count(), 1);
    let told = tokio::time::timeout(
        Duration::from_millis(1),
        futures_util::StreamExt::next(&mut waiting),
    )
    .await;
    assert!(
        told.is_err(),
        "the tick told a socket before hello: {told:?}"
    );
    send_json(
        &mut waiting,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut waiting).await, Got::Closed(Some(4002)));
}

#[tokio::test(start_paused = true)]
async fn a_failing_check_warns_once_a_minute() {
    let env = start();
    let mut ws = env.connect(id(1710), None).await;
    env.sessions.set_mode(FAIL);
    // Ten failed ticks over five minutes, the client answering every 30 s.
    tokio::time::sleep(Duration::from_secs(15)).await;
    for _ in 0..10 {
        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    assert!(env.metric("sn_ws_session_check_failures_total 10"));
    // Warned at 30, 90, 150, 210 and 270 s.
    assert!(env.metric("sn_ws_session_check_warnings_total 5"));
}

#[tokio::test(start_paused = true)]
async fn a_panicking_on_disconnect_is_caught() {
    let env = start();
    env.fake.panic_disconnect.store(true, Ordering::SeqCst);
    let mut ws = env.connect(id(1720), None).await;
    ws.close(None).await.unwrap();
    env.settle(0).await;
    assert_eq!(env.hub.close_all(Duration::from_secs(10)).await, 0);
    assert!(env.metric("sn_ws_handler_panics_total{handler=\"on_disconnect\"} 1"));
}

#[tokio::test(start_paused = true)]
async fn healthy_sockets_outlive_the_unconfirmed_limit() {
    let env = start();
    let (closes_tx, mut closes) = tokio::sync::mpsc::unbounded_channel();
    for u in 0..20 {
        let mut ws = env.connect(id(1900 + u * 10), None).await;
        let closes_tx = closes_tx.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    got = next(&mut ws) => {
                        if let Got::Closed(code) = got {
                            let _ = closes_tx.send(code);
                            return;
                        }
                    }
                    _ = every.tick() => {
                        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
                    }
                }
            }
        });
    }
    // Fifteen minutes of answered ticks: each one confirms every socket again. Then the check
    // fails: the limit counts from the last answer, not from the upgrade, so nine more minutes
    // close nobody.
    tokio::time::sleep(Duration::from_secs(15 * 60)).await;
    env.sessions.set_mode(FAIL);
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    let mut seen = Vec::new();
    while let Ok(code) = closes.try_recv() {
        seen.push(code);
    }
    assert!(seen.is_empty(), "healthy sockets closed: {seen:?}");
    assert_eq!(env.hub.connection_count(), 20);
}

#[test]
fn the_config_refuses_zero() {
    assert!(sn_hub::HubConfig::new(0, 10).is_err());
    assert!(sn_hub::HubConfig::new(20_000, 0).is_err());
    let one = sn_hub::HubConfig::new(1, 1).unwrap();
    assert_eq!(one.max_connections(), 1);
    assert_eq!(one.unconfirmed_close(), Duration::from_secs(60));
    let default = sn_hub::HubConfig::default();
    assert_eq!(default.max_connections(), 20_000);
    assert_eq!(default.unconfirmed_close(), Duration::from_secs(600));
}

#[test]
fn the_config_refuses_values_past_its_bounds() {
    // u64::MAX minutes once made the clock panic adding the limit to an Instant.
    assert!(sn_hub::HubConfig::new(20_000, u64::MAX).is_err());
    assert!(sn_hub::HubConfig::new(20_000, 24 * 60 + 1).is_err());
    assert!(sn_hub::HubConfig::new(1_000_001, 10).is_err());
    let most = sn_hub::HubConfig::new(1_000_000, 24 * 60).unwrap();
    assert_eq!(most.max_connections(), 1_000_000);
    assert_eq!(most.unconfirmed_close(), Duration::from_secs(24 * 60 * 60));
}

#[tokio::test(start_paused = true)]
async fn the_unconfirmed_close_leaves_sockets_before_hello_alone() {
    // At the shortest limit, a minute, a socket that never says hello still ends by its idle
    // limit at 90 s, never by the unconfirmed close.
    // The check fails throughout, so the unconfirmed close is live.
    let env = start_with(sn_hub::HubConfig::new(20_000, 1).unwrap());
    env.sessions.set_mode(FAIL);
    let mut active = env.connect(id(1990), None).await;
    let mut waiting = Vec::new();
    for u in 0..8 {
        waiting.push(env.open(id(2000 + u * 10)).await);
    }
    send_json(&mut active, serde_json::json!({"t": "pong"})).await;
    for ws in &mut waiting {
        assert_eq!(close_code(ws).await, Some(4000));
    }
}

#[tokio::test(start_paused = true)]
async fn an_answered_check_stops_the_unconfirmed_closes() {
    let env = start();
    env.sessions.set_mode(FAIL);
    let started = Instant::now();
    let (closes_tx, mut closes) = tokio::sync::mpsc::unbounded_channel();
    for u in 0..120 {
        let mut ws = env.open(id(2500 + u * 10)).await;
        hello(&mut ws, None).await;
        let closes_tx = closes_tx.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    got = next(&mut ws) => {
                        if let Got::Closed(code) = got {
                            let _ = closes_tx.send((Instant::now(), code));
                            return;
                        }
                    }
                    _ = every.tick() => {
                        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
                    }
                }
            }
        });
    }
    // The database comes back at 605 s, between two ticks, and a hello's check answers. That
    // confirms only the hello's own session; the tick's answer, at 630 s, stops the closes.
    tokio::time::sleep_until(started + Duration::from_secs(605)).await;
    env.sessions.set_mode(ANSWER);
    let mut late = env.connect(id(3800), None).await;
    let answered = started + Duration::from_secs(631);
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_secs(30)).await;
        send_json(&mut late, serde_json::json!({"t": "pong"})).await;
    }
    let mut seen = Vec::new();
    while let Ok(c) = closes.try_recv() {
        seen.push(c);
    }
    // Some closed before, none after the tick's answer.
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|(at, code)| *at <= answered && *code == Some(1013)),
        "{seen:?}"
    );
    assert_eq!(env.hub.connection_count(), 120 - seen.len() + 1);
}

#[tokio::test(start_paused = true)]
async fn a_partial_outage_keeps_the_spread() {
    partial_outage(FAIL_LISTS).await;
}

#[tokio::test(start_paused = true)]
async fn a_partial_outage_that_times_out_keeps_the_spread() {
    partial_outage(SLOW_FAIL_LISTS).await;
}

/// The clock's check, a list of every session, fails, at once or past its limit by `mode`;
/// lone hellos answer every 500 ms.
async fn partial_outage(mode: u8) {
    let env = start_with(sn_hub::HubConfig::new(20_000, 1).unwrap());
    env.sessions.set_mode(mode);
    let started = Instant::now();
    let (closes_tx, mut closes) = tokio::sync::mpsc::unbounded_channel();
    let ended_user = id(60_000);
    let mut ended_confirmed = started;
    for u in 0..2000i64 {
        let user = id(60_000 + u * 10);
        let addr: &'static str =
            Box::leak(format!("10.5.{}.{}", u / 200, u % 200).into_boxed_str());
        let mut ws = env
            .open_with(Open {
                addr,
                ..Open::user(user)
            })
            .await
            .unwrap();
        hello(&mut ws, None).await;
        if user == ended_user {
            ended_confirmed = Instant::now();
        }
        let closes_tx = closes_tx.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    got = next(&mut ws) => {
                        if let Got::Closed(code) = got {
                            let _ = closes_tx.send((user, Instant::now(), code));
                            return;
                        }
                    }
                    _ = every.tick() => {
                        send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
                    }
                }
            }
        });
    }
    env.sessions.end(session_of(ended_user));
    let mut lone = Vec::new();
    for u in 0..480i64 {
        let addr: &'static str =
            Box::leak(format!("10.6.{}.{}", u / 200, u % 200).into_boxed_str());
        let mut ws = env
            .open_with(Open {
                addr,
                ..Open::user(id(90_000 + u * 10))
            })
            .await
            .unwrap();
        hello(&mut ws, None).await;
        lone.push(ws);
        tokio::time::sleep_until(
            started + Duration::from_millis(500 * (u as u64 + 1)) + Duration::from_secs(25),
        )
        .await;
    }
    let mut per_second = std::collections::BTreeMap::<u64, usize>::new();
    let mut ended_close = None;
    let mut all = 0;
    while let Ok((user, at, code)) = closes.try_recv() {
        assert_eq!(code, Some(1013), "{user:?}");
        all += 1;
        *per_second.entry((at - started).as_secs()).or_default() += 1;
        if user == ended_user {
            ended_close = Some(at);
        }
    }
    assert_eq!(all, 2000);
    // A sixtieth of 2,000 is 33 a second; the bound allows twice that.
    let largest = per_second.values().max().copied().unwrap();
    assert!(largest <= 66, "largest second {largest}: {per_second:?}");
    // The ended session, which no check can confirm, closes within the limit, the spread and
    // one tick of its last confirmation.
    let ended_close = ended_close.unwrap();
    assert!(ended_close - ended_confirmed <= Duration::from_secs(60 + 60 + 30));
}

#[tokio::test(start_paused = true)]
async fn a_failed_hello_check_closes_nobody_while_the_clock_answers() {
    // Two sockets upgraded at 0 s say hello at 85 s, past the 1 minute limit, each alone: their
    // hello checks fail, so nothing has confirmed them since the upgrade. The clock's checks
    // answer, so they are not closed; its first answer, at 115 s, confirms them.
    let env = start_with(sn_hub::HubConfig::new(20_000, 1).unwrap());
    env.sessions.set_mode(FAIL_LONE);
    let mut a = env.open(id(4100)).await;
    let mut b = env.open(id(4110)).await;
    tokio::time::sleep(Duration::from_secs(85)).await;
    hello(&mut a, None).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    hello(&mut b, None).await;
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_secs(30)).await;
        send_json(&mut a, serde_json::json!({"t": "pong"})).await;
        send_json(&mut b, serde_json::json!({"t": "pong"})).await;
    }
    assert_eq!(env.hub.connection_count(), 2);
    assert!(env.sessions.calls().iter().any(|c| c.len() == 2));
}

/// Pongs every 30 s until the server closes; the close code and when it came.
async fn closed_at(mut ws: Client) -> (Option<u16>, Instant) {
    let mut every = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            got = next(&mut ws) => {
                if let Got::Closed(code) = got {
                    return (code, Instant::now());
                }
            }
            _ = every.tick() => {
                send_json(&mut ws, serde_json::json!({"t": "pong"})).await;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_hello_check_confirms_its_sessions() {
    // Upgraded at 0 s, hello at 80 s, whose check answers; then every check fails. The limit
    // counts from the hello's answer, so the socket closes no sooner than 680 s.
    let env = start();
    let started = Instant::now();
    let mut ws = env.open(id(4200)).await;
    tokio::time::sleep(Duration::from_secs(80)).await;
    hello(&mut ws, None).await;
    env.sessions.set_mode(FAIL);
    let (code, at) = closed_at(ws).await;
    assert_eq!(code, Some(1013));
    assert!(
        at - started >= Duration::from_secs(680),
        "{:?}",
        at - started
    );
}

#[tokio::test(start_paused = true)]
async fn an_ended_session_is_never_confirmed() {
    // The tick at 30 s confirms the socket; its session ends at 55 s, and a new socket's hello
    // check finds it ended. Then every check fails. That answer must not confirm the old socket,
    // so it closes by 630 s plus its jitter, not 25 s later. The bound leans on that jitter: the
    // old socket is connection id 1 of this hub, whose jitter is 2654435761 % 60000 ms, 35.8 s.
    // Should the hub number its connections otherwise, recompute the bound.
    let env = start();
    let started = Instant::now();
    let user = id(4300);
    let old = env.connect(user, None).await;
    tokio::time::sleep(Duration::from_secs(55)).await;
    env.sessions.end(session_of(user));
    let mut new = env.open(user).await;
    send_json(
        &mut new,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut new).await, Got::Closed(Some(4002)));
    env.sessions.set_mode(FAIL);
    let (code, at) = closed_at(old).await;
    assert_eq!(code, Some(1013));
    assert!(
        at - started <= Duration::from_secs(630 + 36 + 1),
        "{:?}",
        at - started
    );
}

#[tokio::test(start_paused = true)]
async fn a_queued_hello_batch_is_checked_itself() {
    // The check takes 2 s. Hello A starts one; hello B, of an ended session, comes 500 ms later
    // and queues behind it. B's batch gets a check of its own, and B is refused.
    let env = start();
    env.sessions.set_mode(SLOW_ANSWER);
    let mut a = env.open(id(4400)).await;
    send_json(&mut a, serde_json::json!({"t": "hello", "device_id": null})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    env.sessions.end(session_of(id(4410)));
    let mut b = env.open(id(4410)).await;
    send_json(&mut b, serde_json::json!({"t": "hello", "device_id": null})).await;
    assert!(matches!(
        next_frame(&mut a).await,
        ServerFrame::Ready { .. }
    ));
    assert_eq!(next(&mut b).await, Got::Closed(Some(4002)));
    assert_eq!(env.sessions.calls().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_full_outage_that_times_out_keeps_the_spread() {
    // 5,000 sockets confirmed together, then every check hangs to its 5 s limit. The closes
    // keep their own moments, and no clock check starts on top of one in flight.
    let env = start_with(sn_hub::HubConfig::new(20_000, 1).unwrap());
    let mut open = Vec::new();
    for u in 0..5000i64 {
        let addr: &'static str = Box::leak(format!("10.7.{}.{}", u / 50, u % 50).into_boxed_str());
        let ws = env
            .open_with(Open {
                addr,
                ..Open::user(id(200_000 + u * 10))
            })
            .await
            .unwrap();
        open.push(ws);
    }
    for ws in &mut open {
        send_json(ws, serde_json::json!({"t": "hello", "device_id": null})).await;
    }
    for ws in &mut open {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    let started = Instant::now();
    env.sessions.set_mode(HANG);
    let (closes_tx, mut closes) = tokio::sync::mpsc::unbounded_channel();
    for ws in open {
        let closes_tx = closes_tx.clone();
        tokio::spawn(async move {
            let _ = closes_tx.send(closed_at(ws).await);
        });
    }
    tokio::time::sleep(Duration::from_secs(200)).await;
    let mut per_second = std::collections::BTreeMap::<u64, usize>::new();
    let mut all = 0;
    while let Ok((code, at)) = closes.try_recv() {
        assert_eq!(code, Some(1013));
        all += 1;
        *per_second.entry((at - started).as_secs()).or_default() += 1;
    }
    assert_eq!(all, 5000);
    // A sixtieth of 5,000 is 83 a second; the bound allows twice that.
    let largest = per_second.values().max().copied().unwrap();
    assert!(largest <= 166, "largest second {largest}: {per_second:?}");
    assert_eq!(
        env.sessions
            .most_in_flight
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_check_before_hello_lets_the_socket_in() {
    let env = start();
    env.sessions.set_mode(FAIL);
    let user = id(1250);
    let mut ws = env.connect(user, None).await;
    assert!(env.hub.online(user));
    // The next good answer covers it.
    env.sessions.set_mode(ANSWER);
    env.sessions.end(session_of(user));
    let ready_at = Instant::now();
    assert_eq!(close_code(&mut ws).await, Some(4002));
    assert!(ready_at.elapsed() <= Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn a_lone_hello_is_checked_within_ten_ms() {
    let env = start();
    let mut ws = env.open(id(1490)).await;
    let t0 = Instant::now();
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert!(matches!(
        next_frame(&mut ws).await,
        ServerFrame::Ready { .. }
    ));
    let waited = t0.elapsed();
    assert!(waited <= Duration::from_millis(10), "{waited:?}");
    // A hello that joins in those 10 ms shares the check, which then waits out the window.
    let mut a = env.open(id(1491 + 9)).await;
    let mut b = env.open(id(1491 + 19)).await;
    let t0 = Instant::now();
    send_json(&mut a, serde_json::json!({"t": "hello", "device_id": null})).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    send_json(&mut b, serde_json::json!({"t": "hello", "device_id": null})).await;
    for ws in [&mut a, &mut b] {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    assert_eq!(t0.elapsed(), Duration::from_millis(100));
    let calls = env.sessions.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1].len(), 2);
}

#[tokio::test(start_paused = true)]
async fn one_hello_check_runs_at_a_time() {
    let env = start();
    let _active = env.connect(id(2100), None).await;
    let before = env.sessions.calls().len();
    // The database stalls each check 6 s, past the hub's 5 s limit, while a hello comes every
    // 11 ms for 3.3 s, from ten addresses.
    env.sessions.set_mode(STALL);
    const ADDRS: [&str; 10] = [
        "10.3.0.1",
        "10.3.0.2",
        "10.3.0.3",
        "10.3.0.4",
        "10.3.0.5",
        "10.3.0.6",
        "10.3.0.7",
        "10.3.0.8",
        "10.3.0.9",
        "10.3.0.10",
    ];
    let mut open = Vec::new();
    for u in 0..300i64 {
        let mut ws = env
            .open_with(Open {
                addr: ADDRS[(u % 10) as usize],
                ..Open::user(id(2200 + u * 10))
            })
            .await
            .unwrap();
        send_json(
            &mut ws,
            serde_json::json!({"t": "hello", "device_id": null}),
        )
        .await;
        open.push(ws);
        tokio::time::sleep(Duration::from_millis(11)).await;
    }
    // Every socket is let in once its check gives up, fail open.
    for ws in &mut open {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    // One hello check at a time, the next taking every hello that came while it ran.
    assert_eq!(env.sessions.most_in_flight.load(Ordering::SeqCst), 1);
    let calls = env.sessions.calls().len() - before;
    assert!(calls <= 3, "{calls} hello checks");
}

#[tokio::test(start_paused = true)]
async fn hello_checks_are_shared() {
    let env = start();
    let mut open = Vec::new();
    for u in 0..30 {
        open.push(env.open(id(1500 + u * 10)).await);
    }
    for ws in &mut open {
        send_json(ws, serde_json::json!({"t": "hello", "device_id": null})).await;
    }
    for ws in &mut open {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    let calls = env.sessions.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].len(), 30);
}

#[tokio::test(start_paused = true)]
async fn a_socket_racing_a_deletion_request_closes_4005() {
    let env = start();
    let user = id(2400);
    let mut active = env.connect(user, None).await;
    // Reserved before the request, its hello comes after it.
    let mut racing = env.open(user).await;
    // A deletion request: the account is pending, and the request closes what it finds.
    env.sessions.end_pending(session_of(user));
    assert_eq!(env.hub.close_user_with(user, CloseCode::ACCOUNT_PENDING), 2);
    assert_eq!(close_code(&mut active).await, Some(4005));
    assert_eq!(close_code(&mut racing).await, Some(4005));
    // One upgraded after the request, before the session layer refused it, gets 4005 at hello.
    let mut late = env.open(user).await;
    send_json(
        &mut late,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut late).await, Got::Closed(Some(4005)));
    // And the tick gives the reason too, for a socket no close call reached.
    let other = id(2410);
    let mut missed = env.connect(other, None).await;
    env.sessions.end_pending(session_of(other));
    assert_eq!(close_code(&mut missed).await, Some(4005));
}

#[tokio::test(start_paused = true)]
async fn close_session_user_and_device_close_at_once() {
    let env = start();
    let (u1, u2, d) = (id(1260), id(1270), id(1271));
    env.own(u2, d);
    let mut a = env.connect(u1, None).await;
    let mut b = env.open(u1).await;
    let mut c = env.connect(u2, Some(d)).await;
    let mut other = env.connect(u2, None).await;
    let t0 = Instant::now();
    assert_eq!(env.hub.close_session(session_of(u1)), 2);
    assert_eq!(close_code(&mut a).await, Some(4002));
    assert_eq!(close_code(&mut b).await, Some(4002));
    assert_eq!(env.hub.close_device(d, CloseCode::FORBIDDEN_DEVICE), 1);
    assert_eq!(close_code(&mut c).await, Some(4003));
    assert_eq!(env.hub.close_user(u2), 1);
    assert_eq!(close_code(&mut other).await, Some(4002));
    // An account pending deletion: the client goes to the restore page, not to sign in.
    let u3 = id(1280);
    let mut pending = env.connect(u3, None).await;
    let mut waiting = env.open(u3).await;
    assert_eq!(env.hub.close_user_with(u3, CloseCode::ACCOUNT_PENDING), 2);
    assert_eq!(close_code(&mut pending).await, Some(4005));
    assert_eq!(close_code(&mut waiting).await, Some(4005));
    assert!(t0.elapsed() < Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn a_socket_told_to_close_during_on_connect_gets_no_ready() {
    let env = start();
    let user = id(1280);
    *env.fake.close_self_on_connect.lock().unwrap() = Some(user);
    let mut ws = env.open(user).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut ws).await, Got::Closed(Some(4002)));
    assert!(!env.hub.online(user));
}

#[tokio::test(start_paused = true)]
async fn close_device_reaches_a_socket_in_on_connect() {
    let env = start();
    let (user, device) = (id(1290), id(1291));
    env.own(user, device);
    *env.fake.connect_delay.lock().unwrap() = Duration::from_secs(3);
    let mut ws = env.open(user).await;
    send_json(
        &mut ws,
        serde_json::json!({"t": "hello", "device_id": device}),
    )
    .await;
    // The device is revoked at 1 s, while on_connect still has 2 s to go.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(env.hub.close_device(device, CloseCode::FORBIDDEN_DEVICE), 1);
    assert_eq!(next(&mut ws).await, Got::Closed(Some(4003)));
    assert!(!env.hub.device_online(device));
    assert!(!env.hub.send_to_device(device, ServerFrame::Resync));
}

#[tokio::test(start_paused = true)]
async fn close_all_ends_stalled_sockets() {
    let env = start();
    let (user, device) = (id(1300), id(1301));
    env.own(user, device);
    let mut calm = env.connect(id(1310), None).await;
    let mut stalled = env
        .open_with(Open {
            pipe_bytes: 64,
            ..Open::user(user)
        })
        .await
        .unwrap();
    hello(&mut stalled, Some(device)).await;
    // The stalled client reads nothing; its server task blocks in the first write.
    let big = ServerFrame::Conversation {
        conversation: serde_json::json!({"pad": "x".repeat(4096)}),
    };
    assert!(env.hub.send_to_device(device, big));
    tokio::time::sleep(Duration::from_millis(10)).await;

    let started = Instant::now();
    let left = env.hub.close_all(Duration::from_secs(60)).await;
    assert_eq!(left, 0);
    assert!(started.elapsed() <= sn_hub::CLOSE_GRACE + sn_hub::DRAIN_LIMIT);
    assert_eq!(close_code(&mut calm).await, Some(1001));
    assert_eq!(env.hub.connection_count(), 0);
    drop(stalled);

    // After close_all the hub takes no new socket.
    assert_eq!(env.open_with(Open::user(id(1320))).await.err(), Some(503));
}

#[tokio::test(start_paused = true)]
async fn close_all_ends_a_thousand_sockets_opened_together() {
    let env = start();
    let mut open = Vec::new();
    for u in 0..1000i64 {
        let addr: &'static str =
            Box::leak(format!("10.2.{}.{}", u / 100, u % 100).into_boxed_str());
        let ws = env
            .open_with(Open {
                addr,
                ..Open::user(id(200_000 + u * 10))
            })
            .await
            .unwrap();
        open.push(ws);
    }
    // Together: every hello first, then every ready, so they share the window's checks.
    for ws in &mut open {
        send_json(ws, serde_json::json!({"t": "hello", "device_id": null})).await;
    }
    for ws in &mut open {
        assert!(matches!(next_frame(ws).await, ServerFrame::Ready { .. }));
    }
    let readers: Vec<_> = open
        .into_iter()
        .map(|mut ws| tokio::spawn(async move { close_code(&mut ws).await }))
        .collect();
    let started = Instant::now();
    assert_eq!(env.hub.close_all(Duration::from_secs(60)).await, 0);
    assert!(started.elapsed() <= sn_hub::CLOSE_GRACE + sn_hub::DRAIN_LIMIT);
    for reader in readers {
        assert_eq!(reader.await.unwrap(), Some(1001));
    }
    assert_eq!(env.hub.connection_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn close_all_waits_for_on_disconnect_within_its_bound() {
    let env = start();
    env.fake.hang_disconnect.store(true, Ordering::SeqCst);
    let _a = env.connect(id(1330), None).await;
    let _b = env.connect(id(1340), None).await;
    let started = Instant::now();
    assert_eq!(env.hub.close_all(Duration::from_secs(60)).await, 0);
    let took = started.elapsed();
    // The handler never returns: each task waits its bound for it, then ends.
    assert!(took >= sn_hub::ON_DISCONNECT_TIMEOUT, "{took:?}");
    assert!(
        took <= sn_hub::CLOSE_GRACE + sn_hub::DRAIN_LIMIT + sn_hub::ON_DISCONNECT_TIMEOUT,
        "{took:?}"
    );

    // A shorter grace returns the tasks still running.
    let env = start();
    env.fake.hang_disconnect.store(true, Ordering::SeqCst);
    let _c = env.connect(id(1350), None).await;
    assert_eq!(env.hub.close_all(Duration::from_secs(2)).await, 1);
}

#[tokio::test(start_paused = true)]
async fn the_idle_limit_holds_in_a_stalled_write() {
    let env = start();
    let (user, device) = (id(1400), id(1401));
    env.own(user, device);
    let mut ws = env
        .open_with(Open {
            pipe_bytes: 64,
            ..Open::user(user)
        })
        .await
        .unwrap();
    hello(&mut ws, Some(device)).await;
    let ready_at = Instant::now();
    // One push that stalls in the write, and a client that neither reads nor speaks.
    let big = ServerFrame::Conversation {
        conversation: serde_json::json!({"pad": "x".repeat(4096)}),
    };
    assert!(env.hub.send_to_device(device, big));
    env.settle(0).await;
    let took = ready_at.elapsed();
    assert!(took >= sn_hub::IDLE_CLOSE, "{took:?}");
    assert!(
        took <= sn_hub::IDLE_CLOSE
            + sn_hub::CLOSE_GRACE
            + sn_hub::DRAIN_LIMIT
            + Duration::from_millis(10),
        "{took:?}"
    );
    drop(ws);
}

/// A socket that registers just after its account was suspended or asked to be deleted: the
/// request closed the sockets it found, and this one was not yet in the registry. It gets nothing
/// (no frame before `ready`), and closes at its hello with the reason of the account, or at the
/// idle limit when it never says hello. Both orders of the race are covered: the change first and
/// the socket after, and the socket first and the change after.
#[tokio::test(start_paused = true)]
async fn a_socket_registering_after_a_suspension_or_a_deletion_request_is_closed() {
    let env = start();

    // Suspended: the close of the suspension finds nothing, then the socket registers and says hello.
    let suspended = id(2500);
    env.sessions.end(session_of(suspended));
    assert_eq!(env.hub.close_user(suspended), 0);
    let mut late = env.open(suspended).await;
    send_json(
        &mut late,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut late).await, Got::Closed(Some(4002)));

    // Pending deletion: the same, with the reason of its own.
    let pending = id(2510);
    env.sessions.end_pending(session_of(pending));
    assert_eq!(
        env.hub.close_user_with(pending, CloseCode::ACCOUNT_PENDING),
        0
    );
    let mut late = env.open(pending).await;
    send_json(
        &mut late,
        serde_json::json!({"t": "hello", "device_id": null}),
    )
    .await;
    assert_eq!(next(&mut late).await, Got::Closed(Some(4005)));

    // A late socket that never says hello gets no frame and is closed at the idle limit.
    let silent = id(2520);
    env.sessions.end_pending(session_of(silent));
    env.hub.close_user_with(silent, CloseCode::ACCOUNT_PENDING);
    let mut never = env.open(silent).await;
    tokio::time::sleep(sn_hub::IDLE_CLOSE + Duration::from_secs(1)).await;
    assert!(matches!(next(&mut never).await, Got::Closed(_)));

    // The other order: the socket is registered and waiting when the change comes.
    let first = id(2530);
    let mut waiting = env.open(first).await;
    env.sessions.end(session_of(first));
    assert_eq!(env.hub.close_user(first), 1);
    assert_eq!(close_code(&mut waiting).await, Some(4002));
}
