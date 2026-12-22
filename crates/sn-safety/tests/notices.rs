//! The public notice and its status page (DESIGN 4.4.3 "Safety", PRD R40, THREAT-MODEL T34,
//! T56).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::type_complexity,
    reason = "tests"
)]

mod support;

use serde_json::{Value, json};
use support::*;

fn token_of(status_url: &str) -> (i64, String) {
    let rest = status_url
        .strip_prefix(&format!("{ORIGIN}/notices/"))
        .unwrap_or_else(|| panic!("not a status link: {status_url}"));
    let (id, token) = rest.split_once('#').unwrap();
    (id.parse().unwrap(), token.to_owned())
}

#[tokio::test]
async fn notice_without_session() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let r = notice(&app, &notice_body("https://elsewhere.example/a")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.headers["cache-control"], "no-store");
    let (id, token) = token_of(r.body["status_url"].as_str().unwrap());
    assert_eq!(id, r.id());
    // 32 bytes in base64url without padding.
    assert_eq!(token.len(), 43, "{token}");
    let row = report_row(&app, id).await;
    assert_eq!(row["source"], 2);
    assert_eq!(row["reporter_id"], Value::Null);
    assert_eq!(row["reporter_name"], "Ana Example");
    assert_eq!(row["reporter_email"], "ana@example.org");
    assert_eq!(row["target_url"], "https://elsewhere.example/a");
    assert_eq!(row["category"], 10);
    assert_eq!(row["state"], 0);
    // Only the token's hash is stored.
    let hash: Vec<u8> = sqlx::query_scalar("SELECT status_token_hash FROM reports WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(hash.len(), 32);
    // A signed in visitor may send one too; it is a notice all the same, with no reporter.
    let ana = seed(&app, "ana").await;
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notices",
            Some(&notice_body("https://x.example/")),
            Some(&ana.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(report_row(&app, r.id()).await["reporter_id"], Value::Null);
}

#[tokio::test]
async fn notice_url_mapping() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let commenter = seed(&app, "commenter").await;
    let p = post(&app, &author).await;
    let other = post(&app, &author).await;
    let c = comment_with(&app, p, &commenter, 1).await;
    let deleted = post_with(&app, &author, 1, 3).await;
    let mapped = |t: i16, id: Option<i64>, owner: Option<i64>| (t, id, owner);
    let cases: Vec<(String, (i16, Option<i64>, Option<i64>))> = vec![
        (
            format!("{ORIGIN}/p/{p}"),
            mapped(1, Some(p), Some(author.id)),
        ),
        (
            format!("{ORIGIN}/p/{p}/"),
            mapped(1, Some(p), Some(author.id)),
        ),
        (
            format!("{ORIGIN}/p/{p}?utm=1#x"),
            mapped(1, Some(p), Some(author.id)),
        ),
        (
            format!("{ORIGIN}/p/{p}/c/{c}"),
            mapped(2, Some(c), Some(commenter.id)),
        ),
        (
            format!("{ORIGIN}/u/author"),
            mapped(3, Some(author.id), Some(author.id)),
        ),
        (
            format!("{ORIGIN}/u/AUTHOR"),
            mapped(3, Some(author.id), Some(author.id)),
        ),
        // A comment under another post, a deleted post, missing targets, other paths, other
        // origins and unicode stay unknown.
        (format!("{ORIGIN}/p/{other}/c/{c}"), mapped(0, None, None)),
        (format!("{ORIGIN}/p/{deleted}"), mapped(0, None, None)),
        (format!("{ORIGIN}/p/999"), mapped(0, None, None)),
        (format!("{ORIGIN}/p/0{p}"), mapped(0, None, None)),
        (format!("{ORIGIN}/u/nobody"), mapped(0, None, None)),
        (format!("{ORIGIN}/u/%C3%A9t%C3%A9"), mapped(0, None, None)),
        (format!("{ORIGIN}/x/{p}"), mapped(0, None, None)),
        (format!("{ORIGIN}/p/{p}/extra"), mapped(0, None, None)),
        (format!("http://app.example/p/{p}"), mapped(0, None, None)),
        (
            format!("https://app.example:8443/p/{p}"),
            mapped(0, None, None),
        ),
        (format!("https://evil.example/p/{p}"), mapped(0, None, None)),
        (
            format!("https://app.example.evil.example/p/{p}"),
            mapped(0, None, None),
        ),
        (
            "https://\u{e9}t\u{e9}.example/p/1".to_owned(),
            mapped(0, None, None),
        ),
    ];
    for (url, (t, id, owner)) in cases {
        let r = notice(&app, &notice_body(&url)).await;
        assert_eq!(r.status, 201, "{url}: {}", r.body);
        // The answer has the same shape whatever the URL names.
        let mut keys: Vec<&String> = r.body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["id", "status_url"], "{url}");
        let row = report_row(&app, r.id()).await;
        assert_eq!(row["target_type"], t, "{url}");
        assert_eq!(row["target_id"], json!(id), "{url}");
        assert_eq!(row["target_owner_id"], json!(owner), "{url}");
        assert_eq!(row["target_url"], url.as_str(), "{url}");
    }
}

#[tokio::test]
async fn notice_status_token() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let r = notice(&app, &notice_body("https://x.example/")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let (id, token) = token_of(r.body["status_url"].as_str().unwrap());
    let path = format!("/api/v1/notices/{id}?token={token}");
    let s = get_anon(&app, &path).await;
    assert_eq!(s.status, 200, "{}", s.body);
    assert_eq!(s.headers["cache-control"], "no-store");
    let mut keys: Vec<&String> = s.body.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["decided_at", "decision", "id", "received_at", "state"]
    );
    assert_eq!(s.body["id"], id.to_string());
    assert_eq!(s.body["state"], "open");
    assert_eq!(s.body["decision"], Value::Null);
    assert_eq!(s.body["decided_at"], Value::Null);
    // The token is 32 bytes, sent as 43 characters of base64url without padding, and the row
    // holds its SHA-256 alone, never the token.
    assert_eq!(token.len(), 43, "{token}");
    let bytes = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token)
            .unwrap()
    };
    assert_eq!(bytes.len(), 32);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT status_token_hash FROM reports WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    {
        use sha2::Digest;
        assert_eq!(stored, sha2::Sha256::digest(&bytes).to_vec());
    }

    // Every wrong key answers the same 404 as an unknown id.
    let mut flipped = token.clone().into_bytes();
    flipped[0] = if flipped[0] == b'A' { b'B' } else { b'A' };
    let flipped = String::from_utf8(flipped).unwrap();
    let other = notice(&app, &notice_body("https://y.example/")).await;
    let (other_id, other_token) = token_of(other.body["status_url"].as_str().unwrap());
    for wrong in [
        format!("/api/v1/notices/{id}?token={flipped}"),
        format!("/api/v1/notices/{id}?token={other_token}"),
        format!("/api/v1/notices/{other_id}?token={token}"),
        format!("/api/v1/notices/{id}"),
        format!("/api/v1/notices/{id}?token="),
        format!("/api/v1/notices/{id}?token={}", &token[..42]),
        format!("/api/v1/notices/{id}?token={token}A"),
        format!("/api/v1/notices/{id}?token=%00"),
        format!("/api/v1/notices/{}?token={token}", id + 1),
        format!("/api/v1/notices/abc?token={token}"),
    ] {
        let s = get_anon(&app, &wrong).await;
        assert_eq!(s.status, 404, "{wrong}: {}", s.body);
        assert_eq!(s.code(), "not_found");
    }

    // A user report has no token, so no status page.
    let ana = seed(&app, "ana").await;
    let p = post(&app, &ana).await;
    let rep = report(&app, &ana, &report_body("post", p)).await;
    assert_eq!(rep.status, 201, "{}", rep.body);
    let s = get_anon(&app, &format!("/api/v1/notices/{}?token={token}", rep.id())).await;
    assert_eq!(s.status, 404);

    // After the decision the holder reads it, and still nothing of the submitter or target.
    sqlx::query(
        "UPDATE reports SET state = 1, decided_at = now(), \
         decision_summary = 'The post was removed for spam.' WHERE id = $1",
    )
    .bind(id)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let s = get_anon(&app, &path).await;
    assert_eq!(s.status, 200, "{}", s.body);
    assert_eq!(s.body["state"], "actioned");
    assert_eq!(s.body["decision"], "The post was removed for spam.");
    assert!(s.body["decided_at"].is_string());
    let text = s.body.to_string();
    for secret in ["Ana Example", "ana@example.org", "x.example"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[tokio::test]
async fn notice_body_is_validated_before_the_rate_rule() {
    let _slot = db_slot().await;
    let mut rules = open_rules();
    for r in &mut rules {
        if r.action == sn_core::RateAction::Notice {
            r.per_hour = 1;
            r.burst = 1;
        }
    }
    let app = app_with(sn_db::db_or_skip!(), &rules).await;
    let good = notice_body("https://x.example/");
    let with = |key: &str, v: Value| {
        let mut b = good.clone();
        b[key] = v;
        b
    };
    let long = |n: usize| Value::String("a".repeat(n));
    let cases = [
        with("target_url", json!("not a url")),
        with("target_url", json!("/p/1")),
        with("target_url", json!("ftp://x.example/")),
        with("target_url", json!("javascript:alert(1)")),
        with("target_url", json!("https://x.example/\u{0}")),
        with("target_url", json!("https://ana@x.example/p/1")),
        with("target_url", json!("https://ana:secret@x.example/p/1")),
        with("target_url", json!("https://:secret@x.example/p/1")),
        with(
            "target_url",
            json!(format!("https://x.example/{}", "a".repeat(2_031))),
        ),
        with("category", json!("illegal")),
        with("explanation", json!("")),
        with("explanation", json!("   ")),
        with("explanation", long(5_001)),
        with("explanation", json!("a\u{0}b")),
        with("reporter_name", json!("")),
        with("reporter_name", long(201)),
        with("reporter_name", json!("Ana\nExample")),
        with("reporter_email", json!("ana")),
        with("reporter_email", json!("a@b@c")),
        with("reporter_email", json!(format!("{}@x", "a".repeat(253)))),
        with("good_faith", json!(false)),
        with("good_faith", Value::Null),
    ];
    for body in &cases {
        let r = notice(&app, body).await;
        assert_eq!(r.status, 422, "{body}: {}", r.body);
        assert_eq!(r.code(), "validation_failed");
    }
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("good_faith");
    assert_eq!(notice(&app, &missing).await.status, 422);
    let mut unknown = good.clone();
    unknown["reporter_id"] = json!("1");
    assert_eq!(notice(&app, &unknown).await.status, 400);
    // At the limits, and with the nullable fields null, it passes.
    let mut edge = with("explanation", long(5_000));
    edge["reporter_name"] = long(200);
    edge["reporter_email"] = Value::Null;
    let r = notice(&app, &edge).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 1);
}

#[tokio::test]
async fn notice_rate_limited_per_address() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules()).await;
    // The notice rule admits a burst of 5 per address.
    for _ in 0..5 {
        let r = notice_from(&app, &notice_body("https://x.example/"), [10, 0, 0, 7]).await;
        assert_eq!(r.status, 201, "{}", r.body);
    }
    let r = notice_from(&app, &notice_body("https://x.example/"), [10, 0, 0, 7]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    assert!(r.headers.contains_key("retry-after"));
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"notice\"}"),
        1
    );
    // Another address has its own budget.
    let r = notice_from(&app, &notice_body("https://x.example/"), [10, 0, 0, 8]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 6);
}

/// An IPv6 sender counts as its /48, so one site cannot rotate through its /64 prefixes.
#[tokio::test]
async fn notice_rate_counts_ipv6_by_48() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules()).await;
    let addr = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    for i in 0..5 {
        let ip = addr(&format!("2001:db8:1:{i}::1"));
        let r = notice_from_addr(&app, &notice_body("https://x.example/"), ip).await;
        assert_eq!(r.status, 201, "{ip}: {}", r.body);
    }
    let r = notice_from_addr(
        &app,
        &notice_body("https://x.example/"),
        addr("2001:db8:1:ff::9"),
    )
    .await;
    assert_eq!(r.status, 429, "{}", r.body);
    // Another /48 has its own budget.
    let r = notice_from_addr(
        &app,
        &notice_body("https://x.example/"),
        addr("2001:db8:2::1"),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
}

/// Past the per address rule, one ceiling holds for every sender together, so a flood from
/// many addresses stores a bounded number of notices (DESIGN 4.12, `notice_ceiling`).
#[tokio::test]
async fn notice_ceiling_holds_across_addresses() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules()).await;
    for i in 0..30u8 {
        let r = notice_from(&app, &notice_body("https://x.example/"), [10, 1, 0, i]).await;
        assert_eq!(r.status, 201, "{i}: {}", r.body);
    }
    let r = notice_from(&app, &notice_body("https://x.example/"), [10, 2, 0, 1]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    let wait: u64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"notice\"}"),
        1
    );
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 30);
}

#[tokio::test]
async fn urgent_category_flagged() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let p = post(&app, &ana).await;
    let series = "sn_urgent_reports_total";
    let mut expected = 0;
    for (category, urgent) in [
        ("terms_spam", false),
        ("illegal_hate", false),
        ("illegal_csam", true),
        ("illegal_threat", true),
    ] {
        let mut n = notice_body("https://x.example/");
        n["category"] = json!(category);
        assert_eq!(notice(&app, &n).await.status, 201);
        let mut r = report_body("post", p);
        r["category"] = json!(category);
        assert_eq!(report(&app, &ana, &r).await.status, 201);
        if urgent {
            expected += 2;
        }
        assert_eq!(counter(&app.metrics, series), expected, "{category}");
    }
    // The category is stored, which is what the queue orders by.
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM reports WHERE category IN (1, 4)"
        )
        .await,
        4
    );
}

/// The decision summary a status page shows is bounded in the database, whoever writes it.
#[tokio::test]
async fn decision_summary_is_bounded() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let id = notice(&app, &notice_body("https://x.example/")).await.id();
    let set = |n: usize| {
        format!("UPDATE reports SET decision_summary = repeat('é', {n}) WHERE id = {id}")
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(set(5_000)))
        .execute(&app.db.app)
        .await
        .unwrap();
    let err = sqlx::raw_sql(sqlx::AssertSqlSafe(set(5_001)))
        .execute(&app.db.app)
        .await
        .unwrap_err();
    let code = err
        .as_database_error()
        .and_then(|e| e.code().map(|c| c.into_owned()));
    assert_eq!(code.as_deref(), Some("23514"), "{err}");
}

/// What the server shows a moderator holds no bidirectional formatting character and no control
/// character but line feed and tab, so one text cannot pass for another on a moderator's screen.
/// The plaintext of a reported message is evidence and is stored as sent.
#[tokio::test]
async fn written_fields_refuse_bidi_and_control_characters() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let p = post(&app, &me).await;
    let refused = [
        '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
        '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{61C}', '\u{1B}', '\u{7}', '\u{85}',
        '\r',
    ];
    for c in refused {
        let text = format!("look{c}here");
        for (key, value) in [
            ("explanation", text.clone()),
            ("reporter_name", text.clone()),
            ("reporter_email", format!("a{c}@b.example")),
            ("target_url", format!("https://x.example/p/{c}1")),
        ] {
            let mut body = notice_body("https://x.example/");
            body[key] = json!(value);
            let r = notice(&app, &body).await;
            assert_eq!(r.status, 422, "{key} with U+{:04X}: {}", c as u32, r.body);
        }
        let mut body = report_body("post", p);
        body["explanation"] = json!(text);
        let r = report(&app, &me, &body).await;
        assert_eq!(r.status, 422, "report explanation with U+{:04X}", c as u32);
    }
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
    // Line feed and tab stay allowed in an explanation.
    let mut body = notice_body("https://x.example/");
    body["explanation"] = json!("first line\n\tsecond");
    assert_eq!(notice(&app, &body).await.status, 201);
    let mut body = report_body("post", p);
    body["explanation"] = json!("first line\n\tsecond");
    assert_eq!(report(&app, &me, &body).await.status, 201);
    // A message's plaintext is kept as sent.
    app.chat.join(me.id, 3, 1);
    app.chat.sent(3, 1, None);
    let body = json!({
        "target_type": "message", "category": "terms_spam", "explanation": "",
        "conversation_id": "3", "message_seq": 1, "message_plaintext": "pay\u{202E}moc.evil",
    });
    let r = report(&app, &me, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(
        report_row(&app, r.id()).await["message_plaintext"],
        "pay\u{202E}moc.evil"
    );
}

/// Every byte of the status token is drawn at random: twelve tokens decode to 32 bytes each, all
/// differ, and no byte position holds the same value in all of them, so neither a shortened token
/// padded out nor one with a fixed prefix or suffix passes.
#[tokio::test]
async fn status_tokens_are_random_in_every_byte() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let mut tokens: Vec<Vec<u8>> = Vec::new();
    for i in 0..12u8 {
        let ip = std::net::IpAddr::from([10, 9, 0, i]);
        let r = notice_from_addr(&app, &notice_body("https://x.example/"), ip).await;
        assert_eq!(r.status, 201, "{}", r.body);
        let (_, token) = token_of(r.body["status_url"].as_str().unwrap());
        let bytes = {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(&token)
                .unwrap()
        };
        assert_eq!(bytes.len(), 32, "{token}");
        tokens.push(bytes);
    }
    let mut distinct = tokens.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), tokens.len());
    for at in 0..32 {
        assert!(
            tokens.iter().any(|t| t[at] != tokens[0][at]),
            "byte {at} is the same in every token"
        );
    }
}
