#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use std::net::{IpAddr, SocketAddr};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use sn_core::{client_ip, client_ip_trusted};

fn headers(values: &[&str]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for value in values {
        map.append(
            HeaderName::from_static("x-forwarded-for"),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

fn peer(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn client_ip_rightmost_from_loopback() {
    let loopback = peer("127.0.0.1:40000");
    // One entry, then a chain: the rightmost is the one Caddy appended.
    assert_eq!(
        client_ip(&headers(&["198.51.100.7"]), loopback),
        ip("198.51.100.7")
    );
    assert_eq!(
        client_ip(&headers(&["1.2.3.4, 5.6.7.8,  198.51.100.7 "]), loopback),
        ip("198.51.100.7")
    );
    // Several header lines: the last line's last entry.
    assert_eq!(
        client_ip(&headers(&["1.2.3.4", "9.9.9.9, 198.51.100.7"]), loopback),
        ip("198.51.100.7")
    );
    // IPv6, with and without brackets, and with a port.
    assert_eq!(
        client_ip(&headers(&["2001:db8::1"]), loopback),
        ip("2001:db8::1")
    );
    assert_eq!(
        client_ip(&headers(&["[2001:db8::1]"]), loopback),
        ip("2001:db8::1")
    );
    assert_eq!(
        client_ip(&headers(&["[2001:db8::1]:5555"]), loopback),
        ip("2001:db8::1")
    );
    // A port suffix on IPv4.
    assert_eq!(
        client_ip(&headers(&["198.51.100.7:8080"]), loopback),
        ip("198.51.100.7")
    );
    // An IPv6 loopback peer is as local as 127.0.0.1.
    assert_eq!(
        client_ip(&headers(&["198.51.100.7"]), peer("[::1]:40000")),
        ip("198.51.100.7")
    );
    // No header: the peer itself.
    assert_eq!(client_ip(&HeaderMap::new(), loopback), ip("127.0.0.1"));
}

#[test]
fn client_ip_garbage_falls_back_to_the_peer() {
    let loopback = peer("127.0.0.1:40000");
    // The rightmost entry is the only one that counts: a bad one is never skipped for an
    // earlier, client supplied one.
    for bad in [
        "1.2.3.4, not-an-ip",
        "1.2.3.4,",
        "1.2.3.4, ",
        "",
        "999.1.1.1",
        "1.2.3.4, 1.2.3.4.5",
        "1.2.3.4, fe80::1%eth0",
        "1.2.3.4, unknown",
        "1.2.3.4, 198.51.100.7:99999",
        "1.2.3.4, [2001:db8::1",
    ] {
        assert_eq!(
            client_ip(&headers(&[bad]), loopback),
            ip("127.0.0.1"),
            "{bad:?}"
        );
    }
    let mut raw = HeaderMap::new();
    raw.append(
        HeaderName::from_static("x-forwarded-for"),
        HeaderValue::from_bytes(b"1.2.3.4, \xff\xfe").unwrap(),
    );
    assert_eq!(client_ip(&raw, loopback), ip("127.0.0.1"));
}

#[test]
fn client_ip_ignores_header_from_others() {
    let h = headers(&["198.51.100.7"]);
    // Peers that are not local: the header is ignored, whatever it says.
    for (text, expected) in [
        ("203.0.113.9:1234", "203.0.113.9"),
        ("10.0.0.5:1234", "10.0.0.5"),
        ("[2001:db8::5]:1234", "2001:db8::5"),
        ("[::ffff:203.0.113.9]:1", "203.0.113.9"),
    ] {
        assert_eq!(client_ip(&h, peer(text)), ip(expected), "{text}");
    }
    // Local peers other than 127.0.0.1 are the proxy too.
    assert_eq!(client_ip(&h, peer("127.0.0.2:1234")), ip("198.51.100.7"));
}

#[test]
fn client_ip_trusted_says_where_the_address_came_from() {
    let loopback = peer("127.0.0.1:1");
    assert_eq!(
        client_ip_trusted(&headers(&["198.51.100.7"]), loopback),
        (ip("198.51.100.7"), true)
    );
    // A loopback peer without a usable header: the peer, flagged so the caller can count it.
    assert_eq!(
        client_ip_trusted(&headers(&["garbage"]), loopback),
        (ip("127.0.0.1"), false)
    );
    assert_eq!(
        client_ip_trusted(&HeaderMap::new(), loopback),
        (ip("127.0.0.1"), false)
    );
    assert_eq!(
        client_ip_trusted(&headers(&["198.51.100.7"]), peer("203.0.113.9:1")),
        (ip("203.0.113.9"), false)
    );
}

#[test]
fn client_ip_mapped_addresses_are_plain_addresses() {
    let loopback = peer("127.0.0.1:1");
    assert_eq!(
        client_ip(&headers(&["::ffff:198.51.100.7"]), loopback),
        ip("198.51.100.7")
    );
    assert_eq!(
        client_ip(&headers(&["198.51.100.7"]), peer("[::ffff:127.0.0.1]:1")),
        ip("198.51.100.7")
    );
}
