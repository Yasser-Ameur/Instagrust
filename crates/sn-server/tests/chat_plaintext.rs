#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! `no_plaintext_on_server` (THREAT-MODEL section 9): two users exchange real MLS messages built
//! by the native client through the mounted routes, then every text, JSON and bytea column of
//! every table and everything the server logged is searched for what they said.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::chat::*;
use common::*;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Buffer;
    fn make_writer(&'a self) -> Buffer {
        self.clone()
    }
}

/// The columns that can hold text or bytes: (table, column, type).
async fn columns(env: &Env) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT c.table_name::text, c.column_name::text, c.data_type::text \
         FROM information_schema.columns c \
         JOIN information_schema.tables t \
           ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
         WHERE c.table_schema = 'public' AND t.table_type = 'BASE TABLE' \
           AND c.data_type IN ('text', 'character varying', 'character', 'bytea', 'jsonb', 'json', 'ARRAY')",
    )
    .fetch_all(&env.db.owner)
    .await
    .unwrap()
}

/// How many cells of the database hold `needle`, as UTF-8 bytes in a bytea column or as a
/// substring of the text form of any other.
async fn hits(env: &Env, cols: &[(String, String, String)], needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (table, column, kind) in cols {
        let sql = if kind == "bytea" {
            format!(
                "SELECT count(*) FROM \"{table}\" WHERE position(convert_to($1, 'UTF8') IN \"{column}\") > 0"
            )
        } else {
            format!("SELECT count(*) FROM \"{table}\" WHERE strpos(\"{column}\"::text, $1) > 0")
        };
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(needle)
            .fetch_one(&env.db.owner)
            .await
            .unwrap();
        if n > 0 {
            found.push(format!("{table}.{column} ({n} rows)"));
        }
    }
    found
}

/// One thread runs the whole test, so the subscriber set for it sees every event of every
/// request and of the background tasks.
#[tokio::test(flavor = "current_thread")]
async fn no_plaintext_on_server() {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(FmtSpan::FULL)
        .with_ansi(false)
        .with_writer(buffer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let Some(env) = Env::new("chat-plaintext").await else {
        return;
    };
    let app = env.app().clone();
    let ana = person(&app, "ana").await;
    let bea = person(&app, "bea").await;
    befriend(&app, &ana, &bea).await;
    let mut da = device(&app, &ana, "a").await;
    let mut db = device(&app, &bea, "b").await;
    let (cid, group) = create(&app, &mut da, &ana, &[(&bea, &db)], true).await;
    let rows = welcomes(&app, &db).await;
    join(&app, &mut db, &rows[0], &[&ana, &bea]).await;

    let from_ana = "zq-plain-ana-to-bea-6d41 caf\u{e9} \u{1f680}";
    let from_bea = "zq-plain-bea-to-ana-93be";
    let mut last_seq = 0;
    for (who, text) in [(&mut da, from_ana), (&mut db, from_bea)] {
        let sent = say(&app, who, &cid, &group, text).await;
        assert_eq!(sent.status, 201, "{}", sent.body);
        last_seq = sent.body["seq"].as_i64().unwrap();
    }
    assert!(last_seq >= 3);
    // Each reads the other's message with the real client: the exchange is not a stub.
    let people = [&ana, &bea];
    let theirs = fetch(&app, &db, &cid, 0).await;
    let seen = read(
        &app,
        &mut db,
        theirs
            .iter()
            .find(|e| e["content_type"] == "application")
            .unwrap(),
        &people,
    )
    .await;
    assert_eq!(seen.as_deref(), Some(from_ana));
    let theirs = fetch(&app, &da, &cid, 0).await;
    let mut seen = None;
    for e in theirs.iter().filter(|e| e["content_type"] == "application") {
        seen = read(&app, &mut da, e, &people).await;
    }
    assert_eq!(seen.as_deref(), Some(from_bea));

    // The search itself works: a name the server stores is found, in a text column.
    let cols = columns(&env).await;
    assert!(cols.len() > 40, "only {} columns", cols.len());
    assert!(
        cols.iter()
            .any(|(t, c, k)| t == "chat_messages" && c == "body" && k == "bytea"),
        "the message bodies are not searched"
    );
    assert!(
        !hits(&env, &cols, "ana").await.is_empty(),
        "the search finds nothing"
    );

    use base64::Engine as _;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let mut leaked = Vec::new();
    for needle in [
        from_ana.to_owned(),
        from_bea.to_owned(),
        "zq-plain".to_owned(),
        b64(from_ana),
        b64(from_bea),
    ] {
        for h in hits(&env, &cols, &needle).await {
            leaked.push(format!("{needle:?} in {h}"));
        }
    }
    assert!(leaked.is_empty(), "plaintext in the database: {leaked:?}");

    let logged = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
    assert!(
        logged.contains("request_id"),
        "the capture saw no request span"
    );
    for needle in ["zq-plain", &b64(from_ana), &b64(from_bea), &b64("zq-plain")] {
        assert!(!logged.contains(needle), "{needle:?} is in the log");
    }
    env.finish().await;
}
