#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! The privacy routes and jobs through the assembled application (DESIGN 4.2.16,
//! 4.11): an export requested, built by the job runner, reported ready and fetched from the
//! media host; a deletion with a step up that ends the sessions, a restore inside the grace, a
//! second deletion, the grace passing, `user.purge` removing the account, and the audit row
//! `deletion.purged`. Every step is an HTTP call or a row the server's own runner writes.

mod common;
mod hard;

use std::time::Duration;

use common::*;
use hard::*;
use serde_json::{Value, json};

/// Entry names of a ustar archive, each header checksum verified.
fn tar_names(bytes: &[u8]) -> Vec<String> {
    assert_eq!(bytes.len() % 512, 0, "whole blocks");
    let mut names = Vec::new();
    let mut at = 0;
    loop {
        let header = &bytes[at..at + 512];
        if header.iter().all(|b| *b == 0) {
            return names;
        }
        let octal = |f: &[u8]| {
            let t: String = f
                .iter()
                .take_while(|b| **b != 0 && **b != b' ')
                .map(|b| char::from(*b))
                .collect();
            usize::from_str_radix(&t, 8).unwrap()
        };
        let sum: usize = header
            .iter()
            .enumerate()
            .map(|(i, b)| usize::from(if (148..156).contains(&i) { b' ' } else { *b }))
            .sum();
        assert_eq!(octal(&header[148..156]), sum, "header checksum");
        let end = header[..100].iter().position(|b| *b == 0).unwrap_or(100);
        names.push(String::from_utf8(header[..end].to_vec()).unwrap());
        at += 512 + octal(&header[124..136]).div_ceil(512) * 512;
    }
}

/// Polls `check` until it answers `Some`, for at most 30 s.
async fn until<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    for _ in 0..300 {
        if let Some(v) = check().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn delete_me(env: &Env, sid: &str, name: &str) -> Resp {
    call(
        env.app(),
        "DELETE",
        "/api/v1/me",
        Some(sid),
        Some(json!({"confirm_username": name, "password": PASSWORD})),
    )
    .await
}

/// Queues one `user.purge` scan now, as the hourly period would.
async fn queue_purge(env: &Env, tag: &str) {
    let id = env.next_id();
    env.exec(&format!(
        "INSERT INTO jobs (id, kind, dedup_key, payload, run_at, max_attempts) \
         VALUES ({id}, 'user.purge', 'test:{tag}', '{{}}', now(), 3)"
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_periodic_jobs_of_privacy_are_scheduled() {
    let Some(env) = Env::new("priv_periodic").await else {
        return;
    };
    for kind in ["user.purge", "exports.expire"] {
        let q = format!("SELECT count(*) FROM jobs WHERE kind = '{kind}'");
        until(kind, || async { (env.scalar(&q).await > 0).then_some(()) }).await;
    }
    env.finish().await;
}

/// What a caller can tell of an answer: the status, the body and every header but the request id.
fn shape(resp: &Resp) -> (u16, Vec<u8>, Vec<(String, String)>) {
    let mut headers: Vec<(String, String)> = resp
        .headers
        .iter()
        .filter(|(name, _)| name.as_str() != "x-request-id")
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or("").to_owned()))
        .collect();
    headers.sort();
    (resp.status, resp.bytes.clone(), headers)
}

/// The media host matches the path after dot segments, empty segments and escapes are resolved and
/// hands the server the path as it came. Every spelling of the archive layout is answered as the
/// clean path is: the archive of a ready export, and for an archive no export names the answer for
/// a missing one, in the same bytes. A path that does not clean to the layout is no archive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_archive_is_answered_alike_in_every_spelling() {
    let Some(env) = Env::new("priv_spelling").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "ana").await;
    let made = call(
        app,
        "POST",
        "/api/v1/me/export",
        Some(&ana.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(made.status, 202, "{}", made.text());
    let path = format!(
        "/api/v1/me/export/{}",
        made.json()["export_id"].as_str().unwrap()
    );
    let ready: Value = until("the export to be ready", || async {
        let r = call(app, "GET", &path, Some(&ana.sid), None).await;
        (r.json()["state"] == "ready").then(|| r.json())
    })
    .await;
    let url = ready["download_url"].as_str().unwrap();
    let real = url
        .strip_prefix("http://localhost:8080")
        .unwrap()
        .to_owned();
    let key = real.strip_prefix("/m/").unwrap().to_owned();
    let (head, tail) = key.split_at(6);
    let (ab, cd) = (&head[..2], &head[3..5]);
    let unknown_key = format!("ab/cd/{}.tar", "7".repeat(64));

    let clean_real = shape(&call(app, "GET", &real, None, None).await);
    assert_eq!(clean_real.0, 200);
    let clean_unknown = shape(&call(app, "GET", &format!("/m/{unknown_key}"), None, None).await);
    assert_eq!(clean_unknown.0, 404);
    assert!(!clean_unknown.1.is_empty());

    let spellings = |key: &str| -> Vec<String> {
        let (head, tail) = key.split_at(6);
        let (ab, cd) = (&head[..2], &head[3..5]);
        vec![
            format!("/m//{key}"),
            format!("/m/{ab}//{cd}/{tail}"),
            format!("/m/./{key}"),
            format!("/m/{ab}/../{key}"),
            format!("/x/../m/{key}"),
            format!("//m/{key}"),
            format!("/m/{ab}%2F{cd}/{tail}"),
            format!("/m/{ab}%2f{cd}/{tail}"),
            format!("/m/%2e%2e/m/{key}"),
            format!("/m/{key}?x=1"),
        ]
    };
    for raw in spellings(&key) {
        assert_eq!(
            shape(&call(app, "GET", &raw, None, None).await),
            clean_real,
            "{raw}"
        );
    }
    for raw in spellings(&unknown_key) {
        assert_eq!(
            shape(&call(app, "GET", &raw, None, None).await),
            clean_unknown,
            "{raw}"
        );
    }
    // After the link's expiry the real archive answers as the unknown one in every spelling too.
    sqlx::query("UPDATE exports SET expires_at = clock_timestamp() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    for raw in spellings(&key).into_iter().chain([real.clone()]) {
        assert_eq!(
            shape(&call(app, "GET", &raw, None, None).await),
            clean_unknown,
            "{raw}"
        );
    }
    // What does not clean to the layout is no archive: a different extension, a name outside
    // the layout, a trailing slash and a double escape each answer as a missing blob.
    sqlx::query("UPDATE exports SET expires_at = clock_timestamp() + interval '1 hour'")
        .execute(&env.db.app)
        .await
        .unwrap();
    for raw in [
        format!("/m/{key}/"),
        format!("/m/{ab}%252F{cd}/{tail}"),
        format!("/m/{ab}/{cd}/x/{tail}"),
        format!("/m/{ab}/../../{key}"),
    ] {
        let resp = call(app, "GET", &raw, None, None).await;
        assert_eq!(resp.status, 404, "{raw}");
        assert!(!resp.bytes.starts_with(b"account.json"), "{raw}");
        assert!(resp.bytes.len() < 100, "{raw}");
    }
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_delete_restore_delete_purge_through_the_router() {
    let Some(env) = Env::new("priv_lifecycle").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "ana").await;
    let bob = person(app, "bob").await;
    let uid = ana.id;

    // An export is queued, built by the runner, reported ready, and its archive fetched.
    let r = call(
        app,
        "POST",
        "/api/v1/me/export",
        Some(&ana.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.text());
    assert_eq!(r.json()["state"], "queued");
    let export_id = r.json()["export_id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/me/export/{export_id}");
    let ready: Value = until("the export to be ready", || async {
        let r = call(app, "GET", &path, Some(&ana.sid), None).await;
        assert_eq!(r.status, 200, "{}", r.text());
        (r.json()["state"] == "ready").then(|| r.json())
    })
    .await;
    let url = ready["download_url"].as_str().unwrap();
    let rel = url
        .strip_prefix("http://localhost:8080")
        .unwrap_or_else(|| panic!("unexpected link {url}"));
    let archive = call(app, "GET", rel, None, None).await;
    assert_eq!(archive.status, 200, "{}", archive.text());
    let names = tar_names(&archive.bytes);
    for want in ["account.json", "social.json", "manifest.json"] {
        assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
    }
    // No shared cache keeps the archive, and it downloads.
    assert_eq!(
        archive.header("cache-control").as_deref(),
        Some("private, no-store")
    );
    assert_eq!(
        archive.header("content-disposition").as_deref(),
        Some("attachment")
    );
    // The link works until its expiry and not after: with the time moved in the database a
    // second past it, the same link is refused as a missing export, though the file is still on
    // disk for the hourly job, and the status says expired.
    sqlx::query("UPDATE exports SET expires_at = clock_timestamp() + interval '1 hour'")
        .execute(&env.db.app)
        .await
        .unwrap();
    assert_eq!(call(app, "GET", rel, None, None).await.status, 200);
    sqlx::query("UPDATE exports SET expires_at = clock_timestamp() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    let gone = call(app, "GET", rel, None, None).await;
    assert_eq!(gone.status, 404, "{}", gone.text());
    let head = Call::new("HEAD", rel).send(app).await;
    assert_eq!(head.status, 404);
    let status = call(app, "GET", &path, Some(&ana.sid), None).await;
    assert_eq!(status.json()["state"], "expired", "{}", status.text());
    // Time moved back inside the days, the same archive is served again to the same link.
    sqlx::query("UPDATE exports SET expires_at = clock_timestamp() + interval '1 hour'")
        .execute(&env.db.app)
        .await
        .unwrap();
    assert_eq!(call(app, "GET", rel, None, None).await.status, 200);
    // A second export on the same day is the 409 of the day rule.
    let again = call(
        app,
        "POST",
        "/api/v1/me/export",
        Some(&ana.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(again.status, 409, "{}", again.text());
    // Another user's export id is the 404 of an unknown one.
    let other = call(app, "GET", &path, Some(&bob.sid), None).await;
    assert_eq!(other.status, 404, "{}", other.text());

    // A deletion without the step up is refused, with it it is promised and ends the sessions.
    let r = call(
        app,
        "DELETE",
        "/api/v1/me",
        Some(&ana.sid),
        Some(json!({"confirm_username": "ana", "password": null})),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.text());
    assert_eq!(r.code(), "step_up_required");
    let r = delete_me(&env, &ana.sid, "ana").await;
    assert_eq!(r.status, 202, "{}", r.text());
    assert!(r.json()["purge_at"].is_string());
    let after = call(app, "GET", "/api/v1/me", Some(&ana.sid), None).await;
    assert_eq!(after.status, 401, "the session ended: {}", after.text());

    // Signing in is allowed inside the grace, and the restore undoes the deletion.
    let sid = login(app, "ana").await;
    let me = call(app, "GET", "/api/v1/me", Some(&sid), None).await;
    assert_eq!(me.status, 200);
    assert!(
        me.json()["me"]["pending_deletion_at"].is_string()
            || me.json()["pending_deletion_at"].is_string()
    );
    let r = call(
        app,
        "POST",
        "/api/v1/me/restore",
        Some(&sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(r.json()["pending_deletion_at"].is_null(), "{}", r.text());
    let r = call(
        app,
        "POST",
        "/api/v1/me/restore",
        Some(&sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, 404, "nothing is pending: {}", r.text());

    // Deleted again, the grace passes, and the purge job removes the account.
    let r = delete_me(&env, &sid, "ana").await;
    assert_eq!(r.status, 202, "{}", r.text());
    env.exec(&format!(
        "UPDATE users SET deletion_due_at = deletion_due_at - interval '30 days' WHERE id = {uid}"
    ))
    .await;
    queue_purge(&env, "lifecycle").await;
    let users = format!("SELECT count(*) FROM users WHERE id = {uid}");
    until("the purge", || async {
        (env.scalar(&users).await == 0).then_some(())
    })
    .await;
    let audit = |action: &str| {
        format!("SELECT count(*) FROM audit_log WHERE object_id = {uid} AND action = '{action}'")
    };
    // The row is written after the account is gone (DECISIONS Revision 36), so it is waited for.
    let purged = audit("deletion.purged");
    until("the purge row", || async {
        (env.scalar(&purged).await == 1).then_some(())
    })
    .await;
    assert_eq!(env.scalar(&audit("deletion.scheduled")).await, 2);
    assert_eq!(env.scalar(&audit("deletion.cancelled")).await, 1);
    let r = call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(json!({"username": "ana", "password": PASSWORD})),
    )
    .await;
    assert_eq!(r.status, 401, "sign in is refused: {}", r.text());
    env.finish().await;
}

/// `DELETE /me` closes the user's open sockets at once with 4005 (ACCOUNT_PENDING), so their
/// client goes to the restore page, and no one else's: the answer of the route is what ends them,
/// not the hub's check some 30 s later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_request_closes_the_users_sockets_with_4005() {
    let Some(env) = Env::new("priv_ws_pending").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "ana").await;
    let bob = person(app, "bob").await;
    let server = serve(app).await;
    let mut first = server.connect(&ana.sid, None).await;
    ready(&mut first).await;
    let again = login(app, "ana").await;
    let mut second = server.connect(&again, None).await;
    ready(&mut second).await;
    let mut theirs = server.connect(&bob.sid, None).await;
    ready(&mut theirs).await;

    let r = delete_me(&env, &ana.sid, "ana").await;
    assert_eq!(r.status, 202, "{}", r.text());
    assert_eq!(closed(&mut first).await, 4005);
    assert_eq!(closed(&mut second).await, 4005);
    assert!(
        matches!(
            next_json(&mut theirs, Duration::from_secs(1)).await,
            Ok(None)
        ),
        "another user's socket stays open"
    );
    server.stop();
    env.finish().await;
}

/// `DELETE /me` ends the user's counter streams with their sockets, not at their lifetime of 10
/// minutes: the stream's body finishes, the connection closes. Another user's stream goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_request_ends_the_users_counter_streams() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(env) = Env::new("priv_sse_pending").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "ana").await;
    let bob = person(app, "bob").await;
    let post = env.post(&ana, 1, 1, false).await;
    let server = serve(app).await;
    let open = async |sid: &str| {
        let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let request = format!(
            "GET /api/v1/stream/counters?post_ids={post} HTTP/1.1\r\nHost: app.test\r\n\
             Connection: close\r\nCookie: sid={sid}\r\n\r\n",
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    };
    let mut hers = open(&ana.sid).await;
    let mut his = open(&bob.sid).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let r = delete_me(&env, &ana.sid, "ana").await;
    assert_eq!(r.status, 202, "{}", r.text());
    // Her stream reaches its end: the read answers 0 bytes within a few seconds.
    let mut buf = [0u8; 4096];
    let ended = async {
        loop {
            match hers.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    };
    assert!(
        tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .is_ok(),
        "her stream is still open after the deletion request"
    );
    // His stream is still there: nothing ended it, so a read finds no end.
    let still = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            match his.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(still.is_err(), "another user's stream ended");
    server.stop();
    env.finish().await;
}

/// The delete screen says a pending account's name leaves other people's lists of comments,
/// followers, following and search results until the restore. Read through the routes as another person, before,
/// during the wait and after the restore.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_account_leaves_other_peoples_comment_and_follow_lists_until_the_restore() {
    let Some(env) = Env::new("priv_hidden").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "ana").await;
    let bob = person(app, "bob").await;
    env.follow(&ana, &bob).await;
    env.follow(&bob, &ana).await;
    let post = env.post(&bob, 1, 1, false).await;
    env.comment(post, &ana).await;
    env.comment(post, &bob).await;

    // The names bob reads in each list: the comments of his post, his followers, his following.
    let seen = || async {
        let mut lists = Vec::new();
        for path in [
            format!("/api/v1/posts/{post}/comments"),
            format!("/api/v1/users/{}/followers", bob.id),
            format!("/api/v1/users/{}/following", bob.id),
        ] {
            let r = call(app, "GET", &path, Some(&bob.sid), None).await;
            assert_eq!(r.status, 200, "{path}: {}", r.text());
            let names: Vec<String> = r.json()["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    item["user"]["username"]
                        .as_str()
                        .or_else(|| item["author"]["username"].as_str())
                        .or_else(|| item["username"].as_str())
                        .unwrap_or("?")
                        .to_owned()
                })
                .collect();
            lists.push((path, names.iter().any(|n| n == "ana")));
        }
        let r = call(
            app,
            "GET",
            "/api/v1/search/users?q=an",
            Some(&bob.sid),
            None,
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let found = r
            .json()
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["username"] == "ana");
        lists.push(("/api/v1/search/users?q=an".to_owned(), found));
        lists
    };
    for (path, has_ana) in seen().await {
        assert!(has_ana, "ana is in {path} before the deletion");
    }
    let r = delete_me(&env, &ana.sid, "ana").await;
    assert_eq!(r.status, 202, "{}", r.text());
    for (path, has_ana) in seen().await {
        assert!(!has_ana, "ana is gone from {path} during the wait");
    }
    let sid = login(app, "ana").await;
    let r = call(
        app,
        "POST",
        "/api/v1/me/restore",
        Some(&sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text());
    for (path, has_ana) in seen().await {
        assert!(has_ana, "ana is back in {path} after the restore");
    }
    env.finish().await;
}
