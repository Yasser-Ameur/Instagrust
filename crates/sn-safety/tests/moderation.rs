//! Moderation: the
//! `/mod` routes, decisions with their statements, evidence holds, blocked hashes and the
//! reporters' notifications.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::type_complexity,
    reason = "tests"
)]

mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sn_core::Id;
use support::*;

/// A `POST /mod/actions` body.
fn action_body(target_type: &str, target_id: i64, action: &str, reports: &[i64]) -> Value {
    json!({
        "target_type": target_type,
        "target_id": target_id.to_string(),
        "action": action,
        "ground": "terms",
        "reference": "Terms 4.2, spam",
        "facts": "The post repeats one link forty times.",
        "report_ids": reports.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "block_reupload": false,
        "preserve": false,
    })
}

async fn act(app: &App, moderator: &User, body: &Value) -> Resp {
    post_json(app, "/api/v1/mod/actions", body, moderator).await
}

/// A report of `kind` about `target` by `reporter`, in `category`; its id.
async fn reported(app: &App, reporter: &User, kind: &str, target: i64, category: &str) -> i64 {
    let mut body = report_body(kind, target);
    body["category"] = json!(category);
    let r = report(app, reporter, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.id()
}

async fn audit_rows(app: &App, action: &str) -> i64 {
    count(
        app,
        &format!("SELECT count(*) FROM audit_log WHERE action = '{action}'"),
    )
    .await
}

/// A media asset of `owner` whose original had the bytes `content`, with one file in its own
/// blob, attached to `post` at `position`; its id.
async fn asset(app: &App, owner: &User, post: i64, position: i16, content: &[u8]) -> i64 {
    let id = app.seeds.next_id().unwrap().as_i64();
    let key = Sha256::digest(format!("blob-{id}").as_bytes()).to_vec();
    sqlx::query(
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, byte_size, attached_at) \
         VALUES ($1, $2, 1, 2, $3, 10, now())",
    )
    .bind(id)
    .bind(owner.id)
    .bind(Sha256::digest(content).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, 1, 10, 1)")
        .bind(&key)
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO media_files (media_id, name, blob_key, blob_ext, byte_size) \
         VALUES ($1, 'img_1080', $2, 1, 10)",
    )
    .bind(id)
    .bind(&key)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query("INSERT INTO post_media (post_id, position, media_id) VALUES ($1, $2, $3)")
        .bind(post)
        .bind(position)
        .bind(id)
        .execute(&app.db.owner)
        .await
        .unwrap();
    id
}

/// Every `/mod` route answers a signed in user who is no moderator 403 with one body, for an
/// existing id, a missing one and a malformed one alike, before anything is read or written;
/// signed out, 401; a moderator gets past the check.
#[tokio::test]
async fn non_moderator_403() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let user = seed(&app, "user").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let post = post(&app, &author).await;
    let report = reported(&app, &user, "post", post, "terms_spam").await;
    let missing = 4_242_424_242_i64;
    let target = json!({"target_type": "post", "target_id": post.to_string()});
    let requests: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", "/api/v1/mod/queue".into(), None),
        ("GET", "/api/v1/mod/queue?cursor=junk&limit=x".into(), None),
        (
            "POST",
            format!("/api/v1/mod/reports/{report}/target"),
            Some(target.clone()),
        ),
        (
            "POST",
            format!("/api/v1/mod/reports/{missing}/target"),
            Some(target.clone()),
        ),
        (
            "POST",
            "/api/v1/mod/reports/nope/target".into(),
            Some(json!("junk")),
        ),
        ("GET", format!("/api/v1/mod/posts/{post}"), None),
        ("GET", format!("/api/v1/mod/posts/{missing}"), None),
        ("GET", "/api/v1/mod/posts/nope".into(), None),
        (
            "POST",
            "/api/v1/mod/actions".into(),
            Some(action_body("post", post, "remove", &[report])),
        ),
        (
            "POST",
            "/api/v1/mod/actions".into(),
            Some(action_body("post", missing, "remove", &[])),
        ),
        (
            "POST",
            "/api/v1/mod/actions".into(),
            Some(json!({"junk": true})),
        ),
        ("GET", "/api/v1/mod/audit".into(), None),
    ];
    let audit_before = count(&app, "SELECT count(*) FROM audit_log").await;
    let mut bodies = std::collections::HashSet::new();
    for (method, path, body) in &requests {
        let r = send(
            &app.router,
            request(method, path, body.as_ref(), Some(&user.sid)),
        )
        .await;
        assert_eq!(r.status, 403, "{method} {path}: {}", r.body);
        bodies.insert(r.body.to_string());
        let r = send(&app.router, request(method, path, body.as_ref(), None)).await;
        assert_eq!(r.status, 401, "{method} {path} signed out");
    }
    assert_eq!(bodies.len(), 1, "one body for every refusal: {bodies:?}");
    assert_eq!(
        count(&app, "SELECT count(*) FROM audit_log").await,
        audit_before,
        "a refusal reads and writes nothing"
    );
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM posts WHERE id = {post}")
        )
        .await,
        1,
        "the post stands"
    );
    // The moderator gets past the check on the same routes.
    let r = get(&app, "/api/v1/mod/queue", &moderator).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = get(&app, &format!("/api/v1/mod/posts/{post}"), &moderator).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = get(&app, &format!("/api/v1/mod/posts/{missing}"), &moderator).await;
    assert_eq!(r.status, 404);
    let r = get(&app, "/api/v1/mod/audit", &moderator).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // Answer times for a non moderator, an existing and a missing post, interleaved; printed,
    // not asserted (a shared machine), since the refusal comes before any statement by
    // construction.
    let mut times = (Vec::new(), Vec::new());
    for i in 0..200 {
        let id = if i % 2 == 0 { post } else { missing };
        let t = Instant::now();
        let r = get(&app, &format!("/api/v1/mod/posts/{id}"), &user).await;
        assert_eq!(r.status, 403);
        let e = t.elapsed();
        if i % 2 == 0 {
            times.0.push(e)
        } else {
            times.1.push(e)
        }
    }
    times.0.sort();
    times.1.sort();
    println!(
        "non moderator 403, p50 existing {:?}, missing {:?}",
        times.0[100 / 2],
        times.1[100 / 2]
    );
}

/// The queue serves urgent reports (illegal_csam, illegal_threat) first, oldest first within
/// each rank, notices among them, and its cursor walks them in that order.
#[tokio::test]
async fn urgent_first_in_queue() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &author).await;
    let spam = reported(&app, &reporter, "post", p, "terms_spam").await;
    let csam = reported(&app, &reporter, "post", p, "illegal_csam").await;
    let other = reported(&app, &reporter, "user", author.id, "terms_other").await;
    let mut n = notice_body(&format!("{ORIGIN}/p/{p}"));
    n["category"] = json!("illegal_threat");
    let threat = notice(&app, &n).await.id();
    let mut order = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            Some(c) => format!("/api/v1/mod/queue?limit=1&cursor={c}"),
            None => "/api/v1/mod/queue?limit=1".to_owned(),
        };
        let r = get(&app, &path, &moderator).await;
        assert_eq!(r.status, 200, "{}", r.body);
        for item in r.body["items"].as_array().unwrap() {
            order.push(
                item["report"]["id"]
                    .as_str()
                    .unwrap()
                    .parse::<i64>()
                    .unwrap(),
            );
        }
        match r.body["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert_eq!(order, [csam, threat, spam, other]);
    let r = get(&app, "/api/v1/mod/queue", &moderator).await;
    let first = &r.body["items"][0];
    assert_eq!(first["report"]["category"], "illegal_csam");
    assert_eq!(first["target"]["id"], p.to_string());
    assert_eq!(first["open_reports_on_target"], 3, "{first}");
    assert_eq!(r.body["items"][1]["report"]["source"], "notice");
}

/// Every restriction carries exactly one statement of reasons, addressed to the affected user,
/// in the StatementView shape and with no reporter field, and a notification of kind statement;
/// a dismissal carries none. The action and its statement are one statement of SQL, so no
/// restriction stands without its statement.
#[tokio::test]
async fn statement_on_every_restriction() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let owners: Vec<User> = {
        let mut v = Vec::new();
        for i in 0..7 {
            v.push(seed(&app, &format!("owner{i}")).await);
        }
        v
    };
    let p0 = post(&app, &owners[0]).await;
    let p1 = post(&app, &owners[1]).await;
    let p6 = post(&app, &owners[6]).await;
    let c4 = comment_with(&app, p0, &owners[4], 1).await;
    app.chat.join(reporter.id, 77, 1);
    app.chat.join(owners[5].id, 77, 1);
    app.chat
        .sent(77, 3, Some(envelope(9, Some(owners[5].id), 2, vec![1, 2])));
    let message = report(
        &app,
        &reporter,
        &json!({"target_type": "message", "category": "terms_harassment", "explanation": "",
                "conversation_id": "77", "message_seq": 3, "message_plaintext": "you again"}),
    )
    .await
    .id();
    let r0 = reported(&app, &reporter, "post", p0, "terms_spam").await;
    let cases: Vec<(Value, i64)> = vec![
        (action_body("post", p0, "remove", &[r0]), owners[0].id),
        (action_body("post", p1, "restrict", &[]), owners[1].id),
        (
            action_body("user", owners[2].id, "restrict", &[]),
            owners[2].id,
        ),
        (
            action_body("user", owners[3].id, "suspend_user", &[]),
            owners[3].id,
        ),
        (action_body("comment", c4, "remove", &[]), owners[4].id),
        (
            action_body("message", message, "restrict", &[]),
            owners[5].id,
        ),
        (action_body("post", p6, "dismiss", &[]), owners[6].id),
    ];
    for (body, owner) in &cases {
        let r = act(&app, &moderator, body).await;
        assert_eq!(r.status, 201, "{body}: {}", r.body);
        let statement = &r.body["statement_id"];
        if body["action"] == "dismiss" {
            assert!(statement.is_null());
            continue;
        }
        let sid: i64 = statement.as_str().unwrap().parse().unwrap();
        let who = owners.iter().find(|u| u.id == *owner).unwrap();
        // A suspended owner has no session left; the row is read directly then.
        let view = if body["action"] == "suspend_user" {
            sqlx::query_scalar::<_, Value>("SELECT body FROM statements_of_reasons WHERE id = $1")
                .bind(sid)
                .fetch_one(&app.db.owner)
                .await
                .unwrap()
        } else {
            let r = get(&app, &format!("/api/v1/me/statements/{sid}"), who).await;
            assert_eq!(r.status, 200, "{}", r.body);
            r.body
        };
        let mut keys: Vec<&str> = view
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "action",
                "automated",
                "created_at",
                "duration",
                "facts",
                "ground",
                "id",
                "redress",
                "reference",
                "target_id",
                "target_type"
            ]
        );
        assert_eq!(view["action"], body["action"]);
        assert_eq!(view["reference"], "Terms 4.2, spam");
        assert_eq!(view["automated"], false);
        assert!(!view.to_string().contains("reporter"), "{view}");
        assert!(!view.to_string().contains(&reporter.name), "{view}");
        assert_eq!(
            count(
                &app,
                &format!(
                    "SELECT count(*) FROM notifications WHERE user_id = {owner} \
                          AND kind = 6 AND statement_id = {sid}"
                )
            )
            .await,
            1
        );
    }
    // One statement per restricting action, to the action's owner; none for the dismissal.
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM moderation_actions a WHERE a.action <> 4 AND \
             (SELECT count(*) FROM statements_of_reasons s WHERE s.action_id = a.id \
              AND s.user_id = a.target_owner_id) <> 1"
        )
        .await,
        0
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        7
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM statements_of_reasons").await,
        6
    );
    // The message statement names the message and no id.
    let body: Value =
        sqlx::query_scalar("SELECT body FROM statements_of_reasons WHERE user_id = $1")
            .bind(owners[5].id)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(body["target_type"], "message");
    assert!(body["target_id"].is_null());
    // A combination that restricts nothing real is refused before anything is written.
    for bad in [
        action_body("comment", c4, "restrict", &[]),
        action_body("user", owners[2].id, "remove", &[]),
        action_body("message", message, "remove", &[]),
    ] {
        let r = act(&app, &moderator, &bad).await;
        assert_eq!(r.status, 422, "{bad}: {}", r.body);
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        7
    );
}

/// A suspended user cannot sign in to read their statement, so sn-safety answers the current
/// suspension's statement for the sign in refusal to carry: with its duration
/// and redress. A user who is not suspended has none; a restriction's statement says its
/// duration too, a removal's has none.
#[tokio::test]
async fn a_suspended_user_has_their_statement() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "owner").await;
    let other = seed(&app, "other").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &other).await;
    assert!(
        app.safety
            .suspension_statement(owner.id())
            .await
            .unwrap()
            .is_none()
    );
    let r = act(
        &app,
        &moderator,
        &action_body("user", owner.id, "suspend_user", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let view = app
        .safety
        .suspension_statement(owner.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view["id"], r.body["statement_id"]);
    assert_eq!(view["action"], "suspend_user");
    assert_eq!(view["duration"], "until further notice");
    assert!(view["redress"].as_str().unwrap().contains("Article 21"));
    let r = act(
        &app,
        &moderator,
        &action_body("user", other.id, "restrict", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(
        app.safety
            .suspension_statement(other.id())
            .await
            .unwrap()
            .is_none()
    );
    let list = get(&app, "/api/v1/me/statements", &other).await;
    assert_eq!(list.body["items"][0]["duration"], "until further notice");
    let r = act(&app, &moderator, &action_body("post", p, "remove", &[])).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let list = get(&app, "/api/v1/me/statements", &other).await;
    assert!(list.body["items"][0]["duration"].is_null(), "{}", list.body);
}

/// Restricting a user marks the account restricted: every post of theirs counts as restricted
/// on every surface sn-social feeds, the account keeps its sessions and posts, and the statement
/// says so; restricting a post does the same for that post alone.
#[tokio::test]
async fn restrict_user_effects() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "owner").await;
    let other = seed(&app, "other").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let reel = post_with(&app, &owner, 3, 1).await;
    let photo = post(&app, &owner).await;
    let others = post_with(&app, &other, 3, 1).await;
    let since = Id::from_i64(1);
    let before: Vec<i64> = app
        .social
        .recent_public_reels(since, 100)
        .await
        .unwrap()
        .iter()
        .map(|m| m.post_id.as_i64())
        .collect();
    assert!(before.contains(&reel) && before.contains(&others));
    let r = act(
        &app,
        &moderator,
        &action_body("user", owner.id, "restrict", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT restricted::int::bigint FROM users WHERE id = {}",
                owner.id
            )
        )
        .await,
        1
    );
    let metas = app
        .social
        .post_meta(&[
            Id::from_i64(reel),
            Id::from_i64(photo),
            Id::from_i64(others),
        ])
        .await
        .unwrap();
    for m in &metas {
        assert_eq!(m.restricted, m.author_id.as_i64() == owner.id, "{m:?}");
    }
    let after: Vec<i64> = app
        .social
        .recent_public_reels(since, 100)
        .await
        .unwrap()
        .iter()
        .map(|m| m.post_id.as_i64())
        .collect();
    assert!(
        !after.contains(&reel) && after.contains(&others),
        "{after:?}"
    );
    // Still signed in, still the author of both posts.
    let r = get(&app, "/api/v1/me/statements", &owner).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body["items"][0]["action"], "restrict");
    assert_eq!(r.body["items"][0]["target_type"], "user");
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM posts WHERE author_id = {} AND state = 1",
                owner.id
            )
        )
        .await,
        2
    );
    // A restricted post of the other user.
    let r = act(
        &app,
        &moderator,
        &action_body("post", others, "restrict", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let m = app.social.post_meta(&[Id::from_i64(others)]).await.unwrap();
    assert!(m[0].restricted);
    // A suspension ends the sessions.
    let r = act(
        &app,
        &moderator,
        &action_body("user", other.id, "suspend_user", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let r = get(&app, "/api/v1/me/statements", &other).await;
    assert_eq!(r.status, 401, "a suspended user's session ended");
}

/// A body that does not parse answers 400 without echoing what was sent: the error names the
/// kind of fault and where, never the value.
#[tokio::test]
async fn a_bad_body_is_not_echoed() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let mut body = action_body("post", 1, "remove", &[]);
    body["preserve"] = json!("SECRET<b>");
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 400);
    assert!(!r.body.to_string().contains("SECRET"), "{}", r.body);
    let r = post_json(
        &app,
        "/api/v1/mod/reports/1/target",
        &json!({"target_type": "post", "target_id": "SECRET<b>"}),
        &moderator,
    )
    .await;
    assert_eq!(r.status, 400);
    assert!(!r.body.to_string().contains("SECRET"), "{}", r.body);
}

/// Restricting a user takes the owner's row `FOR NO KEY UPDATE`, as the hooks of Revision 35
/// do, not `FOR UPDATE`: a transaction holding the row `FOR KEY SHARE` (any insert that
/// references the user) does not hold the restriction up.
#[tokio::test]
async fn restricting_a_user_waits_for_no_key_share() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
        .bind(owner.id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let r = tokio::time::timeout(
        Duration::from_secs(5),
        act(
            &app,
            &moderator,
            &action_body("user", owner.id, "restrict", &[]),
        ),
    )
    .await
    .expect("the restriction waited on a key share lock");
    assert_eq!(r.status, 201, "{}", r.body);
    holder.rollback().await.unwrap();
}

/// Removing a post with `block_reupload` blocks its media's content hash: an upload of the same
/// bytes is then refused at its completion, other bytes are not.
#[tokio::test]
async fn blocked_hash_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let content = b"0123456789".to_vec();
    let p = post(&app, &owner).await;
    let media = asset(&app, &owner, p, 0, &content).await;
    let mut body = action_body("post", p, "remove", &[]);
    body["block_reupload"] = json!(true);
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let action: i64 = r.body["action_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        count(&app, "SELECT action_id FROM blocked_hashes").await,
        action
    );
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM audit_log WHERE action = 'blocked_hash.added' AND object_id = {media}")
        )
        .await,
        1
    );
    let upload = |bytes: Vec<u8>| {
        let app = &app;
        let owner = owner.clone();
        async move {
            let r = send(
                &app.full,
                request(
                    "POST",
                    "/api/v1/uploads",
                    Some(&json!({"purpose": "post_image", "byte_size": bytes.len(), "content_type": "image/jpeg"})),
                    Some(&owner.sid),
                ),
            )
            .await;
            assert_eq!(r.status, 201, "{}", r.body);
            let id = r.body["upload_id"].as_str().unwrap().to_owned();
            let mut req = request(
                "PUT",
                &format!("/api/v1/uploads/{id}"),
                None,
                Some(&owner.sid),
            );
            req.headers_mut()
                .insert("upload-offset", "0".parse().unwrap());
            req.headers_mut().insert(
                "content-type",
                "application/offset+octet-stream".parse().unwrap(),
            );
            *req.body_mut() = axum::body::Body::from(bytes);
            let r = send(&app.full, req).await;
            assert_eq!(r.status, 204, "{}", r.body);
            send(
                &app.full,
                request(
                    "POST",
                    &format!("/api/v1/uploads/{id}/complete"),
                    Some(&json!({})),
                    Some(&owner.sid),
                ),
            )
            .await
        }
    };
    let refused = upload(content.clone()).await;
    assert_eq!(refused.status, 422, "{}", refused.body);
    assert_eq!(refused.body["error"]["message"], "content not allowed");
    let other = upload(b"9876543210".to_vec()).await;
    assert_ne!(other.status, 422, "{}", other.body);
    // Re-upload blocking goes with a removal of a post only.
    let mut body = action_body("user", owner.id, "restrict", &[]);
    body["block_reupload"] = json!(true);
    assert_eq!(act(&app, &moderator, &body).await.status, 422);
}

/// `preserve` holds every blob of the target's media until `safety.evidence_hold_days` from now,
/// once per action, keyed by the action whether or not it decides reports.
#[tokio::test]
async fn preserve_creates_holds() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &owner).await;
    asset(&app, &owner, p, 0, b"one").await;
    asset(&app, &owner, p, 1, b"two").await;
    let r1 = reported(&app, &reporter, "post", p, "illegal_csam").await;
    let r2 = reported(&app, &reporter, "post", p, "illegal_other").await;
    let mut body = action_body("post", p, "remove", &[r1, r2]);
    body["preserve"] = json!(true);
    body["ground"] = json!("illegal_content");
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let first = r.body["action_id"].as_str().unwrap();
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM evidence_holds WHERE report_id = {first}")
        )
        .await,
        2,
        "both blobs held once, for the action deciding two reports"
    );
    let days = sn_core::Config::for_tests().safety.evidence_hold_days;
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM evidence_holds WHERE until BETWEEN \
                 now() + interval '{days} days' - interval '1 minute' AND now() + interval '{days} days'"
            )
        )
        .await,
        2
    );
    // Without a report, a restriction's hold is keyed by the action too.
    let q = post(&app, &owner).await;
    asset(&app, &owner, q, 0, b"three").await;
    let mut body = action_body("post", q, "restrict", &[]);
    body["preserve"] = json!(true);
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let action = r.body["action_id"].as_str().unwrap();
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM evidence_holds WHERE report_id = {action}")
        )
        .await,
        1
    );
}

/// An action's holds write one `evidence.held` row, after the action's own row, whatever the
/// number of decided reports and assets: the action as object, the reports, `until`, the asset
/// count, a SHA-256 of the sorted asset ids and the first 20 ids. The full list is the holds
/// table's.
#[tokio::test]
async fn hold_writes_audit_row() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    // A user wide preserve: 25 assets over three posts of at most 10.
    let mut assets = Vec::new();
    for n in 0..25i16 {
        if n % 10 == 0 {
            let p = post(&app, &owner).await;
            assets.push((p, n));
        } else {
            assets.push((assets[usize::try_from(n - n % 10).unwrap()].0, n));
        }
    }
    let mut ids = Vec::new();
    for (p, n) in assets {
        ids.push(asset(&app, &owner, p, n % 10, format!("asset {n}").as_bytes()).await);
    }
    let mut assets = ids;
    assets.sort_unstable();
    let r1 = reported(&app, &reporter, "user", owner.id, "illegal_csam").await;
    let r2 = reported(&app, &reporter, "user", owner.id, "illegal_other").await;
    let mut body = action_body("user", owner.id, "restrict", &[r1, r2]);
    body["preserve"] = json!(true);
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let action: i64 = r.body["action_id"].as_str().unwrap().parse().unwrap();
    let rows: Vec<(String, String, i64, Option<i64>, String)> = sqlx::query_as(
        "SELECT action, object_type, object_id, actor_id, detail FROM audit_log ORDER BY id",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(actions, ["mod.action", "evidence.held"]);
    let held = &rows[1];
    assert_eq!(
        (held.1.as_str(), held.2, held.3),
        ("action", action, Some(moderator.id))
    );
    let detail: Value = serde_json::from_str(&held.4).unwrap();
    assert_eq!(detail["action_id"], action.to_string());
    assert_eq!(
        detail["report_ids"],
        json!([r1.to_string(), r2.to_string()])
    );
    assert_eq!(detail["asset_count"], 25);
    let first: Vec<String> = assets.iter().take(20).map(ToString::to_string).collect();
    assert_eq!(detail["assets"], json!(first));
    let joined: Vec<String> = assets.iter().map(ToString::to_string).collect();
    let digest: String = Sha256::digest(joined.join(",").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(detail["assets_sha256"], digest);
    assert!(detail["until"].as_str().unwrap().len() >= 20, "{detail}");
    assert!(held.4.len() < 2_000, "bounded: {} bytes", held.4.len());
    // Every asset is held once, keyed by the action, so blob.gc keeps them all.
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM evidence_holds h JOIN media_files f \
                     ON f.blob_key = h.blob_key AND f.blob_ext = h.blob_ext"
        )
        .await,
        25
    );
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM evidence_holds WHERE report_id = {action}")
        )
        .await,
        25
    );
}

/// Every report a moderator is shown is audited as viewed, with the moderator as actor, and so
/// is every post opened through `GET /mod/posts`; a message report's plaintext comes back as
/// the JSON string it was, hostile characters included, unverified, in the body only; nothing
/// names the reporter.
#[tokio::test]
async fn report_view_audited() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporterzq").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            state: 0,
        },
    )
    .await;
    follow(&app, &reporter, &private).await;
    let hidden = post(&app, &private).await;
    reported(&app, &reporter, "post", hidden, "terms_nudity").await;
    let hostile = "<script>alert(1)</script>\u{202E}gnp.exe\u{200B}\r\n";
    app.chat.join(reporter.id, 5, 1);
    app.chat.sent(5, 1, None);
    let message = report(
        &app,
        &reporter,
        &json!({"target_type": "message", "category": "terms_harassment", "explanation": "",
                "conversation_id": "5", "message_seq": 1, "message_plaintext": hostile}),
    )
    .await;
    assert_eq!(message.status, 201, "{}", message.body);
    let p = post(&app, &author).await;
    let r = get(&app, "/api/v1/mod/queue", &moderator).await;
    assert_eq!(r.status, 200);
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(audit_rows(&app, "mod.report_viewed").await, 2);
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action = 'mod.report_viewed' \
                      AND object_type = 'report' AND actor_id = {}",
                moderator.id
            )
        )
        .await,
        2
    );
    let m = items
        .iter()
        .find(|i| !i["report"]["message"].is_null())
        .unwrap();
    assert_eq!(m["report"]["message"]["plaintext"], hostile);
    assert_eq!(m["report"]["message"]["plaintext_verified"], false);
    assert_eq!(m["report"]["message"]["ciphertext_retained"], false);
    for (name, value) in &r.headers {
        assert!(
            !value.as_bytes().windows(8).any(|w| w == b"<script>"),
            "{name}"
        );
    }
    let text = r.body.to_string();
    assert!(
        !text.contains("reporterzq") && !text.contains("reporter_"),
        "{text}"
    );
    assert!(!text.contains(&reporter.id.to_string()), "{text}");
    let r = get(&app, &format!("/api/v1/mod/posts/{p}"), &moderator).await;
    assert_eq!(r.status, 200);
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action = 'mod.report_viewed' \
                              AND object_type = 'post' AND object_id = {p}"
            )
        )
        .await,
        1
    );
}

/// Nobody decides about their own account or content, in any way, a dismissal included; a
/// report about a moderator is decided by an admin, one about an admin by another admin
/// (DECISIONS Revision 48). A refusal writes nothing. The queue says who may
/// decide each report, and flags one nobody may decide.
#[tokio::test]
async fn moderators_never_act_on_themselves_or_each_other() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let moderator = seed(&app, "moderator").await;
    let colleague = seed(&app, "colleague").await;
    let admin = seed(&app, "admin").await;
    let second = seed(&app, "second").await;
    make_moderator(&app, &moderator).await;
    make_moderator(&app, &colleague).await;
    exec(
        &app,
        &format!("UPDATE users SET role = 2 WHERE id = {}", admin.id),
    )
    .await;
    let own = post(&app, &moderator).await;
    let theirs = post(&app, &colleague).await;
    let admins = post(&app, &admin).await;
    let r_own = reported(&app, &reporter, "post", own, "terms_spam").await;
    let r_theirs = reported(&app, &reporter, "post", theirs, "terms_spam").await;
    let r_admins = reported(&app, &reporter, "post", admins, "terms_spam").await;
    for body in [
        action_body("post", own, "remove", &[]),
        action_body("post", own, "restrict", &[]),
        action_body("post", own, "dismiss", &[r_own]),
        action_body("user", moderator.id, "suspend_user", &[]),
        action_body("user", moderator.id, "dismiss", &[]),
        action_body("post", theirs, "remove", &[]),
        action_body("post", theirs, "dismiss", &[r_theirs]),
        action_body("user", colleague.id, "suspend_user", &[]),
        action_body("user", colleague.id, "restrict", &[]),
        action_body("post", admins, "dismiss", &[r_admins]),
    ] {
        let r = act(&app, &moderator, &body).await;
        assert_eq!(r.status, 403, "{body}: {}", r.body);
    }
    // The lone admin decides about a moderator, never about themselves.
    let r = act(
        &app,
        &admin,
        &action_body("post", admins, "dismiss", &[r_admins]),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        0
    );
    assert_eq!(count(&app, "SELECT count(*) FROM audit_log").await, 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM posts WHERE state = 1").await,
        3
    );

    let flags = |r: &Resp| -> Vec<(String, String, bool)> {
        r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["report"]["id"].as_str().unwrap().to_owned(),
                    i["decided_by"].as_str().unwrap_or("").to_owned(),
                    i["no_eligible_decider"].as_bool().unwrap(),
                )
            })
            .collect()
    };
    let r = get(&app, "/api/v1/mod/queue", &colleague).await;
    assert_eq!(r.status, 200, "the colleague is still signed in");
    assert_eq!(
        flags(&r),
        [
            (r_own.to_string(), "admin".to_owned(), false),
            (r_theirs.to_string(), "admin".to_owned(), false),
            (r_admins.to_string(), "admin".to_owned(), true),
        ]
    );
    exec(
        &app,
        &format!("UPDATE users SET role = 2 WHERE id = {}", second.id),
    )
    .await;
    let r = get(&app, "/api/v1/mod/queue", &colleague).await;
    assert!(!flags(&r)[2].2, "a second admin may decide about the first");

    let r = act(
        &app,
        &admin,
        &action_body("post", theirs, "dismiss", &[r_theirs]),
    )
    .await;
    assert_eq!(
        r.status, 201,
        "an admin decides about a moderator: {}",
        r.body
    );
    let r = act(
        &app,
        &second,
        &action_body("post", admins, "remove", &[r_admins]),
    )
    .await;
    assert_eq!(
        r.status, 201,
        "another admin decides about an admin: {}",
        r.body
    );
    let r = act(
        &app,
        &moderator,
        &action_body("post", own, "remove", &[r_own]),
    )
    .await;
    assert_eq!(r.status, 403, "still not about oneself");
}

/// A refused action leaves nothing behind, the in-memory count of a removed comment included:
/// the owner's role is checked before the hook runs, so sn-social's delta is never taken.
#[tokio::test]
async fn a_refused_removal_leaves_the_comment_count() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    let colleague = seed(&app, "colleague").await;
    make_moderator(&app, &moderator).await;
    make_moderator(&app, &colleague).await;
    let p = post(&app, &author).await;
    exec(
        &app,
        &format!("INSERT INTO post_counters (post_id) VALUES ({p})"),
    )
    .await;
    let c = send(
        &app.full,
        request(
            "POST",
            &format!("/api/v1/posts/{p}/comments"),
            Some(&json!({"body": "hello", "request_id": null})),
            Some(&colleague.sid),
        ),
    )
    .await;
    assert_eq!(c.status, 201, "{}", c.body);
    let comment: i64 = c.body["id"].as_str().unwrap().parse().unwrap();
    let comments = |app: &App| {
        let social = app.social.clone();
        async move { social.load_counts(&[Id::from_i64(p)]).await.unwrap()[&Id::from_i64(p)].comments }
    };
    assert_eq!(comments(&app).await, 1);
    let r = act(
        &app,
        &moderator,
        &action_body("comment", comment, "remove", &[]),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(comments(&app).await, 1, "the refused removal took no delta");
}

/// Two moderators racing on one comment report: the loser is refused (409 once the comment is
/// gone, 422 once its report is decided) before sn-social puts a count delta in memory, and the
/// count stays equal to the visible comments (run 8 times).
#[tokio::test]
async fn racing_removals_of_one_comment_leave_its_count() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let reporter = seed(&app, "reporter").await;
    let first = seed(&app, "first").await;
    let second = seed(&app, "second").await;
    make_moderator(&app, &first).await;
    make_moderator(&app, &second).await;
    let p = post(&app, &author).await;
    exec(
        &app,
        &format!("INSERT INTO post_counters (post_id) VALUES ({p})"),
    )
    .await;
    let comments = |app: &App| {
        let social = app.social.clone();
        async move { social.load_counts(&[Id::from_i64(p)]).await.unwrap()[&Id::from_i64(p)].comments }
    };
    for round in 0..8 {
        let c = send(
            &app.full,
            request(
                "POST",
                &format!("/api/v1/posts/{p}/comments"),
                Some(&json!({"body": format!("comment {round}"), "request_id": null})),
                Some(&reporter.sid),
            ),
        )
        .await;
        assert_eq!(c.status, 201, "{}", c.body);
        let comment: i64 = c.body["id"].as_str().unwrap().parse().unwrap();
        let report = reported(&app, &author, "comment", comment, "terms_spam").await;
        let body = action_body("comment", comment, "remove", &[report]);
        let (a, b) = tokio::join!(act(&app, &first, &body), act(&app, &second, &body));
        let mut statuses = [a.status, b.status];
        statuses.sort_unstable();
        assert_eq!(statuses[0], 201, "round {round}: {} {}", a.body, b.body);
        assert!(
            matches!(statuses[1], 409 | 422),
            "round {round}: {} {}",
            a.body,
            b.body
        );
        let visible = count(
            &app,
            &format!("SELECT count(*) FROM comments WHERE post_id = {p} AND state = 1"),
        )
        .await;
        assert_eq!(comments(&app).await, visible, "round {round}");
    }
}

/// A dismissal racing a removal of the same comment report. The removal waits on the owner's
/// row (another transaction holds it), the dismissal comes second, then the row is released.
/// Every decision about an owner takes that row first and reads its reports open before any
/// hook, so the second decision is refused before sn-social puts a count delta in memory: the
/// count stays equal to the visible comments.
#[tokio::test]
async fn a_dismissal_racing_a_removal_leaves_the_count() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let commenter = seed(&app, "commenter").await;
    let remover = seed(&app, "remover").await;
    let dismisser = seed(&app, "dismisser").await;
    make_moderator(&app, &remover).await;
    make_moderator(&app, &dismisser).await;
    let p = post(&app, &author).await;
    exec(
        &app,
        &format!("INSERT INTO post_counters (post_id) VALUES ({p})"),
    )
    .await;
    let c = send(
        &app.full,
        request(
            "POST",
            &format!("/api/v1/posts/{p}/comments"),
            Some(&json!({"body": "hello", "request_id": null})),
            Some(&commenter.sid),
        ),
    )
    .await;
    assert_eq!(c.status, 201, "{}", c.body);
    let comment: i64 = c.body["id"].as_str().unwrap().parse().unwrap();
    let report = reported(&app, &author, "comment", comment, "terms_spam").await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(commenter.id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let remove = action_body("comment", comment, "remove", &[report]);
    let dismiss = action_body("comment", comment, "dismiss", &[report]);
    let wait = std::time::Duration::from_millis(300);
    let (r, d, ()) = tokio::join!(
        act(&app, &remover, &remove),
        async {
            tokio::time::sleep(wait).await;
            act(&app, &dismisser, &dismiss).await
        },
        async {
            tokio::time::sleep(wait * 2).await;
            holder.commit().await.unwrap();
        },
    );
    let mut statuses = [r.status, d.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 422], "{} {}", r.body, d.body);
    let visible = count(
        &app,
        &format!("SELECT count(*) FROM comments WHERE post_id = {p} AND state = 1"),
    )
    .await;
    let counted =
        app.social.load_counts(&[Id::from_i64(p)]).await.unwrap()[&Id::from_i64(p)].comments;
    assert_eq!(counted, visible);
}

/// Nobody decides about themselves, whatever their rank: an admin, whom no rank refuses, is
/// refused every decision kind about their own account, post and comment, and nothing is
/// written.
#[tokio::test]
async fn nobody_decides_about_themselves() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let admin = seed(&app, "admin").await;
    exec(
        &app,
        &format!("UPDATE users SET role = 2 WHERE id = {}", admin.id),
    )
    .await;
    let own = post(&app, &admin).await;
    let c = send(
        &app.full,
        request(
            "POST",
            &format!("/api/v1/posts/{own}/comments"),
            Some(&json!({"body": "mine", "request_id": null})),
            Some(&admin.sid),
        ),
    )
    .await;
    assert_eq!(c.status, 201, "{}", c.body);
    let comment: i64 = c.body["id"].as_str().unwrap().parse().unwrap();
    let r_post = reported(&app, &reporter, "post", own, "terms_spam").await;
    let r_user = reported(&app, &reporter, "user", admin.id, "terms_spam").await;
    for body in [
        action_body("post", own, "remove", &[r_post]),
        action_body("post", own, "restrict", &[r_post]),
        action_body("post", own, "suspend_user", &[r_post]),
        action_body("post", own, "dismiss", &[r_post]),
        action_body("comment", comment, "remove", &[]),
        action_body("comment", comment, "dismiss", &[]),
        action_body("user", admin.id, "restrict", &[r_user]),
        action_body("user", admin.id, "suspend_user", &[r_user]),
        action_body("user", admin.id, "dismiss", &[r_user]),
    ] {
        let r = act(&app, &admin, &body).await;
        assert_eq!(r.status, 403, "{body}: {}", r.body);
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        0
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM reports WHERE state = 0").await,
        2
    );
}

/// `audit.prune` keeps the rows of a hold still in force: with `evidence_hold_days` longer than
/// the audit retention and than the database's 3 year floor, a row 4 years old stays, as the
/// `evidence.held` row of a hold set then would (`kept_days`).
#[tokio::test]
async fn audit_prune_keeps_the_rows_of_a_live_hold() {
    let _slot = db_slot().await;
    let app = app_cfg(sn_db::db_or_skip!(), &open_rules(), |cfg| {
        cfg.safety.audit_retention_days = 30;
        cfg.safety.evidence_hold_days = 2_000;
    })
    .await;
    let dir = state_dir("held");
    app.safety.set_state_dir(&dir);
    old_chain(&app, 4, 4).await;
    appended(&app, 2).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    assert_eq!(run(&app, "audit.prune").await, 0);
    assert_eq!(count(&app, "SELECT count(*) FROM audit_log").await, 6);
    assert_eq!(run(&app, "audit.verify").await, 0);
}

/// A moderator whose account is scheduled for deletion is refused by the session layer of
/// sn-accounts, before any route, with its own 403 naming the caller's state. That body is the
/// same for an existing id, a missing one, a malformed one and every route, so it tells nothing
/// about what exists; a plain user's refusal is the one `forbidden` body.
#[tokio::test]
async fn a_leaving_moderator_is_refused_alike_everywhere() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let leaving = seed_with(
        &app,
        "leaving",
        Opts {
            state: 2,
            ..Opts::default()
        },
    )
    .await;
    make_moderator(&app, &leaving).await;
    let p = post(&app, &author).await;
    let mut bodies = Vec::new();
    for path in [
        "/api/v1/mod/queue".to_owned(),
        "/api/v1/mod/audit".to_owned(),
        format!("/api/v1/mod/posts/{p}"),
        "/api/v1/mod/posts/4242424242".to_owned(),
        "/api/v1/mod/posts/nope".to_owned(),
    ] {
        let r = get(&app, &path, &leaving).await;
        assert_eq!(r.status, 403, "{path}: {}", r.body);
        bodies.push(r.body);
    }
    let r = act(&app, &leaving, &action_body("post", p, "remove", &[])).await;
    assert_eq!(r.status, 403);
    bodies.push(r.body);
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
    assert_eq!(count(&app, "SELECT count(*) FROM audit_log").await, 0);
}

/// A moderator naming reports another moderator decided first gets 422 with `extra.reason`
/// `already_decided`, so a client need not match the message; ids that never named this
/// target keep the plain 422.
#[tokio::test]
async fn a_report_decided_first_is_refused_as_already_decided() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let owner = seed(&app, "owner").await;
    let first = seed(&app, "first").await;
    let second = seed(&app, "second").await;
    make_moderator(&app, &first).await;
    make_moderator(&app, &second).await;
    let p = post(&app, &owner).await;
    let q = post(&app, &owner).await;
    let r1 = reported(&app, &reporter, "post", p, "terms_spam").await;
    let r2 = reported(&app, &reporter, "post", p, "terms_other").await;
    let elsewhere = reported(&app, &reporter, "post", q, "terms_spam").await;
    let r = act(&app, &first, &action_body("post", p, "dismiss", &[r1])).await;
    assert_eq!(r.status, 201, "{}", r.body);
    for decision in ["dismiss", "restrict"] {
        let r = act(&app, &second, &action_body("post", p, decision, &[r1, r2])).await;
        assert_eq!(r.status, 422, "{}", r.body);
        assert_eq!(
            r.body["error"]["extra"]["reason"], "already_decided",
            "{}",
            r.body
        );
    }
    for ids in [vec![elsewhere], vec![r2, 4_242_424_242]] {
        let r = act(&app, &second, &action_body("post", p, "dismiss", &ids)).await;
        assert_eq!(r.status, 422, "{}", r.body);
        assert!(r.body["error"]["extra"].is_null(), "{}", r.body);
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM posts WHERE state = 1").await,
        2,
        "nothing was restricted"
    );
}

/// A decision reaches each reporter as a `report_decision` notification naming the report and
/// no moderator, and a notice's sender through the status page: the notice is mapped to its
/// target first, then decided.
#[tokio::test]
async fn decisions_reach_reporters_and_the_notice_status_page() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &author).await;
    let r1 = reported(&app, &reporter, "post", p, "terms_spam").await;
    let n = notice(&app, &notice_body("https://elsewhere.example/thing")).await;
    assert_eq!(n.status, 201);
    let notice_id = n.id();
    let token = n.body["status_url"]
        .as_str()
        .unwrap()
        .rsplit('#')
        .next()
        .unwrap()
        .to_owned();
    // Mapping: a missing target is 404, a mapped report 422, the notice 204 and audited.
    let missing = json!({"target_type": "post", "target_id": "4242424242"});
    let path = format!("/api/v1/mod/reports/{notice_id}/target");
    assert_eq!(
        post_json(&app, &path, &missing, &moderator).await.status,
        404
    );
    let mapped = json!({"target_type": "post", "target_id": p.to_string()});
    let r = post_json(
        &app,
        &format!("/api/v1/mod/reports/{r1}/target"),
        &mapped,
        &moderator,
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = post_json(&app, &path, &mapped, &moderator).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(audit_rows(&app, "mod.report_target_set").await, 1);
    let r = act(
        &app,
        &moderator,
        &action_body("post", p, "remove", &[r1, notice_id]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let status = get_anon(&app, &format!("/api/v1/notices/{notice_id}?token={token}")).await;
    assert_eq!(status.status, 200);
    assert_eq!(status.body["state"], "actioned");
    assert_eq!(
        status.body["decision"],
        "The reported content was removed under the terms of service."
    );
    assert!(status.body["decided_at"].is_string());
    deliver_decisions(&app).await;
    let rows: Vec<(i64, Option<i64>, Option<i64>)> =
        sqlx::query_as("SELECT user_id, actor_id, report_id FROM notifications WHERE kind = 7")
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(rows, [(reporter.id, None, Some(r1))]);
    // A decided report takes no second decision.
    let r = act(&app, &moderator, &action_body("post", p, "dismiss", &[r1])).await;
    assert_eq!(r.status, 422, "{}", r.body);
    // A dismissal of an unmapped notice.
    let junk = notice(&app, &notice_body("https://elsewhere.example/other"))
        .await
        .id();
    let r = act(
        &app,
        &moderator,
        &action_body("unknown", junk, "dismiss", &[]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM reports WHERE id = {junk}")
        )
        .await,
        2
    );
}

/// What follows a decision is one job, queued in the decision's transaction: when the commit
/// is the last thing that happens (no code runs after it), the job still delivers the
/// reporters' notifications, once however often it runs, and calls the suspension hook on each
/// delivery: closing a suspended user's connections again is harmless, their sessions having
/// ended in the decision's transaction.
#[tokio::test]
async fn a_decision_is_delivered_by_its_job() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let other = seed(&app, "other").await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let closed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = closed.clone();
    app.safety.set_on_suspend(std::sync::Arc::new(move |u: Id| {
        seen.lock().unwrap().push(u.as_i64())
    }));
    let r1 = reported(&app, &reporter, "user", owner.id, "terms_spam").await;
    let r2 = reported(&app, &other, "user", owner.id, "terms_harassment").await;
    let r = act(
        &app,
        &moderator,
        &action_body("user", owner.id, "suspend_user", &[r1, r2]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let kind7 = "SELECT count(*) FROM notifications WHERE kind = 7";
    assert_eq!(count(&app, kind7).await, 0, "nothing after the commit");
    assert!(closed.lock().unwrap().is_empty());
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM jobs WHERE kind = 'moderation.decided'"
        )
        .await,
        1
    );
    deliver_decisions(&app).await;
    assert_eq!(count(&app, kind7).await, 2);
    assert_eq!(*closed.lock().unwrap(), [owner.id]);
    deliver_decisions(&app).await;
    assert_eq!(
        count(&app, kind7).await,
        2,
        "once however often the job runs"
    );
    assert_eq!(
        *closed.lock().unwrap(),
        [owner.id, owner.id],
        "the hook runs on each delivery"
    );
}

/// The job is queued on the decision's own transaction, before its commit: a decision rolled
/// back by a failure at its audit insert leaves no job, and at the commit of a decision that
/// stands, a deferred check in that same transaction already sees the job beside the action
/// row. A job queued on another connection, or after the commit, fails one of the two.
#[tokio::test]
async fn a_decisions_job_is_queued_in_its_transaction() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let owner = seed(&app, "owner").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let jobs = "SELECT count(*) FROM jobs WHERE kind = 'moderation.decided'";

    // Rolled back at the audit insert, the last step before the commit.
    exec(
        &app,
        "CREATE FUNCTION test_fail_audit() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'forced failure at the audit insert'; END $$",
    )
    .await;
    exec(
        &app,
        "CREATE TRIGGER test_fail_audit BEFORE INSERT ON audit_log \
         FOR EACH ROW EXECUTE FUNCTION test_fail_audit()",
    )
    .await;
    let p = post(&app, &owner).await;
    let r1 = reported(&app, &reporter, "post", p, "terms_spam").await;
    let r = act(&app, &moderator, &action_body("post", p, "remove", &[r1])).await;
    assert_eq!(r.status, 500, "{}", r.body);
    assert_eq!(count(&app, jobs).await, 0, "no job outlives its rollback");
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        0
    );
    exec(&app, "DROP TRIGGER test_fail_audit ON audit_log").await;

    // Committed: checked at the commit, inside the deciding transaction.
    exec(
        &app,
        "CREATE FUNCTION test_job_beside_action() RETURNS trigger LANGUAGE plpgsql \
         SECURITY DEFINER AS $$ BEGIN \
           IF NOT EXISTS (SELECT 1 FROM jobs WHERE kind = 'moderation.decided' \
                          AND dedup_key = NEW.id::TEXT) THEN \
             RAISE EXCEPTION 'no job in the deciding transaction'; \
           END IF; RETURN NULL; END $$",
    )
    .await;
    exec(
        &app,
        "CREATE CONSTRAINT TRIGGER test_job_beside_action AFTER INSERT ON moderation_actions \
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_job_beside_action()",
    )
    .await;
    let r = act(&app, &moderator, &action_body("post", p, "remove", &[r1])).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(count(&app, jobs).await, 1);
    exec(
        &app,
        "DROP TRIGGER test_job_beside_action ON moderation_actions",
    )
    .await;
}

/// A report whose target its owner deleted is closed as `close_gone`: no hook, no statement, an
/// audit row, the report dismissed with "no longer available" (a notice's status page says so),
/// the reporter told. A decision that finds the target gone answers 409, which the client follows
/// with that closure, not 404. A target that still exists is not closed as gone.
#[tokio::test]
async fn a_report_on_deleted_content_is_closed_as_gone() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &author).await;
    let report = reported(&app, &reporter, "post", p, "terms_spam").await;
    let n = notice(&app, &notice_body(&format!("{ORIGIN}/p/{p}"))).await;
    let notice_id = n.id();
    let token = n.body["status_url"]
        .as_str()
        .unwrap()
        .rsplit('#')
        .next()
        .unwrap()
        .to_owned();
    let r = act(
        &app,
        &moderator,
        &action_body("post", p, "close_gone", &[report]),
    )
    .await;
    assert_eq!(r.status, 422, "the post still exists: {}", r.body);
    let d = send(
        &app.full,
        request(
            "DELETE",
            &format!("/api/v1/posts/{p}"),
            None,
            Some(&author.sid),
        ),
    )
    .await;
    assert_eq!(d.status, 204, "{}", d.body);
    let r = act(
        &app,
        &moderator,
        &action_body("post", p, "remove", &[report]),
    )
    .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["code"], "conflict");
    let r = act(
        &app,
        &moderator,
        &action_body("post", p, "close_gone", &[report, notice_id]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(r.body["statement_id"].is_null());
    assert_eq!(
        count(&app, "SELECT count(*) FROM statements_of_reasons").await,
        0
    );
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM reports WHERE state = 2 AND id IN ({report}, {notice_id})"
            )
        )
        .await,
        2
    );
    assert_eq!(audit_rows(&app, "mod.action").await, 1);
    let status = get_anon(&app, &format!("/api/v1/notices/{notice_id}?token={token}")).await;
    assert_eq!(
        status.body["decision"],
        "The reported content is no longer available."
    );
    deliver_decisions(&app).await;
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM notifications WHERE kind = 7 AND user_id = {}",
                reporter.id
            )
        )
        .await,
        1
    );
}

/// The refusal of `close_gone` with something to preserve names every kind of target it closes,
/// the note and the instant too, as the other refusals that list the kinds do.
#[tokio::test]
async fn the_close_gone_refusal_names_every_kind_it_closes() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let mut body = action_body("post", 1, "close_gone", &[]);
    body["preserve"] = json!(true);
    let r = act(&app, &moderator, &body).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let message = r.body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("a post, comment, note, instant, user or message that is gone"),
        "{message}"
    );
}

/// A decision that loses the race with the owner's purge answers 409, and the reports are then
/// closed as gone; a suspension of a purged user too.
#[tokio::test]
async fn a_decision_after_the_owners_purge_answers_409() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let p = post(&app, &author).await;
    let on_post = reported(&app, &reporter, "post", p, "terms_spam").await;
    let on_user = reported(&app, &reporter, "user", author.id, "terms_spam").await;
    app.safety.purge_user(author.id()).await.unwrap();
    app.social.purge_user(author.id()).await.unwrap();
    app.accounts.purge_user(author.id()).await.unwrap();
    for body in [
        action_body("post", p, "remove", &[on_post]),
        action_body("post", p, "dismiss", &[on_post]),
        action_body("user", author.id, "suspend_user", &[on_user]),
    ] {
        let r = act(&app, &moderator, &body).await;
        assert_eq!(r.status, 409, "{body}: {}", r.body);
    }
    let r = act(
        &app,
        &moderator,
        &action_body("user", author.id, "close_gone", &[on_user]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let r = act(
        &app,
        &moderator,
        &action_body("post", p, "close_gone", &[on_post]),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    // A target nobody ever reported is still just missing.
    let r = act(
        &app,
        &moderator,
        &action_body("post", 4_242_424_242, "remove", &[]),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
}

/// Runs every `moderation.decided` job queued so far, as the job runner would.
async fn deliver_decisions(app: &App) {
    let handler = app
        .safety
        .handlers()
        .into_iter()
        .find(|h| h.kind() == "moderation.decided")
        .unwrap();
    let payloads: Vec<String> = sqlx::query_scalar(
        "SELECT payload::text FROM jobs WHERE kind = 'moderation.decided' ORDER BY id",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    for payload in payloads {
        let mut job = job("moderation.decided");
        job.payload = serde_json::from_str(&payload).unwrap();
        handler.run(&job).await.unwrap();
    }
}

/// SHA-256 of one audit row as DESIGN 4.3.1 encodes it.
fn row_hash(
    prev: &[u8],
    id: i64,
    at_us: i64,
    action: &str,
    object_id: i64,
    detail: &str,
) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(prev);
    h.update(id.to_be_bytes());
    h.update(at_us.to_be_bytes());
    h.update(0i64.to_be_bytes());
    for text in [action, "user"] {
        h.update(u32::try_from(text.len()).unwrap().to_be_bytes());
        h.update(text.as_bytes());
    }
    h.update(object_id.to_be_bytes());
    h.update(u32::try_from(detail.len()).unwrap().to_be_bytes());
    h.update(detail.as_bytes());
    h.finalize().to_vec()
}

/// Writes `n` chained rows with ids 1 to n, `years` years back, straight as the owner; the
/// hash of the last.
async fn old_chain(app: &App, n: i64, years: i64) -> Vec<u8> {
    let start = (time::OffsetDateTime::now_utc() - time::Duration::days(365 * years + 2))
        .unix_timestamp()
        * 1_000_000;
    let mut prev = vec![0u8; 32];
    for id in 1..=n {
        let at_us = start + id * 1_000_000;
        let hash = row_hash(&prev, id, at_us, "auth.signup", 9, "{}");
        sqlx::query(
            "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
             VALUES ($1, to_timestamp($2::DOUBLE PRECISION / 1000000), NULL, 'auth.signup', 'user', 9, '{}', $3, $4)",
        )
        .bind(id)
        .bind(at_us as f64)
        .bind(&prev)
        .bind(&hash)
        .execute(&app.db.owner)
        .await
        .unwrap();
        prev = hash;
    }
    prev
}

/// Appends `n` rows as the application does.
async fn appended(app: &App, n: usize) {
    let ids = IdGenFor::get();
    for _ in 0..n {
        let mut conn = app.db.app.acquire().await.unwrap();
        sn_db::audit::append(
            &mut conn,
            ids,
            sn_db::audit::AuditEntry {
                actor_id: None,
                action: "auth.signup",
                object_type: "user",
                object_id: Id::from_i64(9),
                detail: json!({}),
            },
        )
        .await
        .unwrap();
    }
}

const PASSWORD: &str = "correct horse battery staple";

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

struct IdGenFor;

impl IdGenFor {
    fn get() -> &'static sn_core::IdGen {
        static IDS: std::sync::OnceLock<sn_core::IdGen> = std::sync::OnceLock::new();
        IDS.get_or_init(|| sn_core::IdGen::new(1002).unwrap())
    }
}

fn job(kind: &str) -> sn_jobs::ClaimedJob {
    sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: kind.to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    }
}

/// Runs the job `kind` of `Safety::handlers`; then the value of `sn_audit_chain_broken`.
async fn run(app: &App, kind: &str) -> i64 {
    let handler = app
        .safety
        .handlers()
        .into_iter()
        .find(|h| h.kind() == kind)
        .unwrap();
    handler.run(&job(kind)).await.unwrap();
    chain_gauge(app)
}

fn chain_gauge(app: &App) -> i64 {
    app.metrics
        .render()
        .lines()
        .find_map(|l| {
            l.strip_prefix("sn_audit_chain_broken")
                .and_then(|v| v.trim().parse().ok())
        })
        .unwrap()
}

/// An empty state directory.
fn bare_dir(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sn-safety-anchor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A state directory whose first verification accepts the log as found, as an operator does
/// on a first deployment.
fn state_dir(name: &str) -> std::path::PathBuf {
    let dir = bare_dir(name);
    std::fs::write(dir.join(sn_safety::ACCEPT_FILE), "test setup\n").unwrap();
    dir
}

/// `audit.verify` alerts (`sn_audit_chain_broken` 1) on a changed row, on the newest rows
/// deleted, on the newest rows replaced by an append with correct previous hashes, on a row
/// inserted before the chain's head, and on an anchor that cannot be read; it clears the alert
/// on an intact log and moves the anchor forward then.
#[tokio::test]
async fn audit_verify_alerts_on_break() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("verify");
    app.safety.set_state_dir(&dir);
    let anchor = dir.join(sn_safety::ANCHOR_FILE);
    appended(&app, 5).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    let first_anchor = std::fs::read_to_string(&anchor).unwrap();
    appended(&app, 2).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    assert_ne!(
        std::fs::read_to_string(&anchor).unwrap(),
        first_anchor,
        "the anchor moved"
    );
    let newest = count(&app, "SELECT max(id) FROM audit_log").await;

    // A changed row: the chain alone catches it.
    exec(
        &app,
        "UPDATE audit_log SET detail = '{\"x\":1}' WHERE id = (SELECT id FROM audit_log ORDER BY id OFFSET 1 LIMIT 1)",
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 1);
    exec(
        &app,
        "UPDATE audit_log SET detail = '{}' WHERE id = (SELECT id FROM audit_log ORDER BY id OFFSET 1 LIMIT 1)",
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 0);

    // The newest row deleted: the chain still verifies, the anchor does not.
    let saved: (i64, Vec<u8>) = sqlx::query_as("SELECT id, hash FROM audit_log WHERE id = $1")
        .bind(newest)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    exec(
        &app,
        "CREATE TABLE saved AS SELECT * FROM audit_log WHERE id = (SELECT max(id) FROM audit_log)",
    )
    .await;
    exec(&app, &format!("DELETE FROM audit_log WHERE id = {newest}")).await;
    assert!(matches!(
        sn_db::audit::verify_chain(&app.db.app).await.unwrap(),
        sn_db::audit::ChainStatus::Intact { .. }
    ));
    assert_eq!(run(&app, "audit.verify").await, 1);
    // ... and replaced by the application role's append, chained correctly.
    appended(&app, 1).await;
    assert!(matches!(
        sn_db::audit::verify_chain(&app.db.app).await.unwrap(),
        sn_db::audit::ChainStatus::Intact { .. }
    ));
    assert_eq!(run(&app, "audit.verify").await, 1);
    exec(
        &app,
        &format!("DELETE FROM audit_log WHERE id > {}", newest - 1),
    )
    .await;
    exec(&app, "INSERT INTO audit_log SELECT * FROM saved").await;
    assert_eq!(saved.0, newest);
    assert_eq!(run(&app, "audit.verify").await, 0);

    // A row before the chain's first row, with any previous hash.
    let first = count(&app, "SELECT min(id) FROM audit_log").await;
    exec(&app, &format!(
        "INSERT INTO audit_log SELECT {} , at, actor_id, action, object_type, object_id, detail, \
         prev_hash, hash FROM audit_log WHERE id = {first}", first - 1
    )).await;
    assert_eq!(run(&app, "audit.verify").await, 1);
    exec(
        &app,
        &format!("DELETE FROM audit_log WHERE id = {}", first - 1),
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 0);

    // An anchor that is not one: alert, and the file is left for the operator.
    std::fs::write(&anchor, "not json").unwrap();
    assert_eq!(run(&app, "audit.verify").await, 1);
    assert_eq!(std::fs::read_to_string(&anchor).unwrap(), "not json");
    // Removed, the next run reports it until an operator accepts the log as found.
    std::fs::remove_file(&anchor).unwrap();
    assert_eq!(run(&app, "audit.verify").await, 1);
    assert!(!anchor.exists());
    std::fs::write(dir.join(sn_safety::ACCEPT_FILE), "ops after the incident\n").unwrap();
    assert_eq!(run(&app, "audit.verify").await, 0);
    assert!(anchor.exists());
}

/// The limit the anchor leaves, pinned: an append with a correct previous hash after the last
/// verification is not detected, since the hash has no key (THREAT-MODEL T33).
#[tokio::test]
async fn an_append_after_the_anchor_is_not_detected() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("limit");
    app.safety.set_state_dir(&dir);
    appended(&app, 3).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    appended(&app, 1).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
}

/// `audit.prune` removes rows past the retention and anchors the chain's new first row, so what
/// remains still verifies; a deletion of the oldest rows inside the retention afterwards is
/// caught. Rows inside the retention are never pruned.
#[tokio::test]
async fn audit_prune_keeps_what_remains_verifiable() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("prune");
    app.safety.set_state_dir(&dir);
    old_chain(&app, 4, 4).await;
    appended(&app, 3).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    assert_eq!(run(&app, "audit.prune").await, 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM audit_log").await,
        3,
        "only the old rows went"
    );
    assert_eq!(run(&app, "audit.verify").await, 0, "what remains verifies");
    // An owner deleting the oldest row inside the retention.
    exec(
        &app,
        "DELETE FROM audit_log WHERE id = (SELECT min(id) FROM audit_log)",
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 1);
}

/// No anchor for a log that holds rows is a break, not a fresh start: an operator accepts the
/// log once with the accept file, which the verification then removes. An empty log anchors
/// itself, and its first rows are accepted. Before the first verification of a process the
/// gauge reads -1, unknown, never 0.
#[tokio::test]
async fn a_missing_anchor_is_broken_until_accepted() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    assert_eq!(chain_gauge(&app), -1, "unknown before the first run");
    let dir = bare_dir("missing");
    app.safety.set_state_dir(&dir);
    let anchor = dir.join(sn_safety::ANCHOR_FILE);
    let accept = dir.join(sn_safety::ACCEPT_FILE);
    exec(&app, "DELETE FROM audit_log").await;
    assert_eq!(run(&app, "audit.verify").await, 0, "an empty log");
    assert!(anchor.exists());
    appended(&app, 2).await;
    assert_eq!(
        run(&app, "audit.verify").await,
        0,
        "rows after an empty anchor"
    );

    std::fs::remove_file(&anchor).unwrap();
    assert_eq!(run(&app, "audit.verify").await, 1, "rows and no anchor");
    assert_eq!(
        run(&app, "audit.prune").await,
        1,
        "nor does a prune adopt the log"
    );
    std::fs::write(&accept, "ops restored the backup of Tuesday\n").unwrap();
    assert_eq!(run(&app, "audit.verify").await, 0);
    assert!(anchor.exists() && !accept.exists(), "accepted once");
    std::fs::remove_file(&anchor).unwrap();
    assert_eq!(run(&app, "audit.verify").await, 1, "and only once");
}

/// Rows old enough to prune, newer rows, a verification, then every row
/// below the newest deleted by hand. Only `audit.prune` may move the chain's first row, so the
/// next verification reports the log broken, however old the anchored first row was.
#[tokio::test]
async fn deleting_every_row_below_the_newest_is_broken() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("prefix");
    app.safety.set_state_dir(&dir);
    old_chain(&app, 4, 4).await;
    appended(&app, 3).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    exec(
        &app,
        "DELETE FROM audit_log WHERE id < (SELECT max(id) FROM audit_log)",
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 1);
}

/// A prefix deleted between a verification and a prune: the prune verifies against the anchor
/// first and refuses a broken log, so it adopts nothing, and the alert stays.
#[tokio::test]
async fn a_prefix_deleted_before_a_prune_is_refused() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("prefix-prune");
    app.safety.set_state_dir(&dir);
    old_chain(&app, 4, 4).await;
    appended(&app, 3).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    exec(
        &app,
        "DELETE FROM audit_log WHERE id <= (SELECT min(id) FROM audit_log \
         WHERE at > now() - interval '1 day')",
    )
    .await;
    assert_eq!(run(&app, "audit.prune").await, 1, "the prune refuses");
    assert_eq!(run(&app, "audit.verify").await, 1);
}

/// The anchor as JSON, with `pending_first` naming the row `id` (its `prev_hash`).
async fn with_pending(app: &App, anchor: &std::path::Path, id: i64) {
    let prev: Vec<u8> = sqlx::query_scalar("SELECT prev_hash FROM audit_log WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    let hex: String = prev.iter().map(|b| format!("{b:02x}")).collect();
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(anchor).unwrap()).unwrap();
    file["pending_first"] = json!({"id": id, "hash": hex, "at_us": 0});
    std::fs::write(anchor, file.to_string()).unwrap();
}

/// A prune that wrote its intended first row and deleted, but stopped before promoting it: the
/// next verification accepts the pending first row and promotes it. A first row that is neither
/// the anchored one nor the pending one is a break.
#[tokio::test]
async fn a_prune_stopped_after_its_delete_is_completed_by_verify() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let dir = state_dir("pending");
    app.safety.set_state_dir(&dir);
    let anchor = dir.join(sn_safety::ANCHOR_FILE);
    old_chain(&app, 4, 4).await;
    appended(&app, 3).await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    let new_first = count(
        &app,
        "SELECT min(id) FROM audit_log WHERE at > now() - interval '1 day'",
    )
    .await;
    with_pending(&app, &anchor, new_first).await;
    exec(
        &app,
        &format!("DELETE FROM audit_log WHERE id < {new_first}"),
    )
    .await;
    assert_eq!(run(&app, "audit.verify").await, 0);
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&anchor).unwrap()).unwrap();
    assert_eq!(file["first"]["id"], new_first, "{file}");
    assert!(file["pending_first"].is_null(), "{file}");

    // A pending row that is not the one the log starts at.
    let second = count(
        &app,
        &format!("SELECT min(id) FROM audit_log WHERE id > {new_first}"),
    )
    .await;
    with_pending(&app, &anchor, second).await;
    exec(&app, &format!("DELETE FROM audit_log WHERE id < {second}")).await;
    exec(&app, &format!("DELETE FROM audit_log WHERE id = {second}")).await;
    assert_eq!(run(&app, "audit.verify").await, 1);
}

/// A small generator for the storm's choices; no dependency for a test.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

/// A user of the storm with a password and two posts.
async fn storm_user(app: &App, name: &str, phc: &str) -> User {
    let u = seed(app, name).await;
    sqlx::query("INSERT INTO password_credentials (user_id, phc) VALUES ($1, $2)")
        .bind(u.id)
        .bind(phc)
        .execute(&app.db.owner)
        .await
        .unwrap();
    for _ in 0..2 {
        post(app, &u).await;
    }
    u
}

/// A published photo of `user`, None once the user is purged.
async fn try_post(app: &App, user: &User) -> Option<i64> {
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
         SELECT $1, $2, id, 1, 1, now() FROM users WHERE id = $3",
    )
    .bind(id)
    .bind(app.seeds.next_id().unwrap().as_i64())
    .bind(user.id)
    .execute(&app.db.owner)
    .await
    .ok()
    .filter(|done| done.rows_affected() == 1)
    .map(|_| id)
}

/// A post of `user` a moderator can still act on, made when none is left; a missing id once
/// the user is purged.
async fn live_post(app: &App, user: &User) -> i64 {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM posts WHERE author_id = $1 AND state = 1 ORDER BY random() LIMIT 1",
    )
    .bind(user.id)
    .fetch_optional(&app.db.owner)
    .await
    .unwrap();
    match found {
        Some(p) => p,
        None => try_post(app, user).await.unwrap_or(4_242_424_242),
    }
}

/// Moderation decisions of every kind storm against the owners' own deletes, account purges,
/// sign ins, blocks and new reports on the same 16 users, 12 workers for `SN_STORM_SECS` (20 by
/// default): no deadlock seen or counted by the database, no answer of 500 or above, nothing
/// waits a minute, and every restriction stands with its statement.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn moderation_storm_never_deadlocks() {
    let _slot = db_slot().await;
    let app = std::sync::Arc::new(app(sn_db::db_or_skip!()).await);
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    // One sign up through the route gives a password hash every storm user then shares, so
    // the sign ins verify and take the users row as a real one does (DECISIONS Revision 36).
    let signup = json!({"username": "pwsource", "password": PASSWORD, "birth_month": "1990-05",
        "terms_version": 1, "invite_code": null,
        "identity": {"identity_key": b64(&[7u8; 32]), "escrow": b64(&[9u8; 48]),
                     "escrow_salt": b64(&[5u8; 16])}});
    let r = send(
        &app.full,
        request("POST", "/api/v1/auth/signup/password", Some(&signup), None),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let phc: String = sqlx::query_scalar(
        "SELECT phc FROM password_credentials p JOIN users u ON u.id = p.user_id \
         WHERE u.username = 'pwsource'",
    )
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    const USERS: usize = 16;
    let mut users = Vec::new();
    for i in 0..USERS {
        users.push(storm_user(&app, &format!("storm{i}"), &phc).await);
    }
    let users = std::sync::Arc::new(std::sync::Mutex::new(users));
    let secs: u64 = std::env::var("SN_STORM_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let deadlocks_before = deadlocks(&app).await;
    let began = Instant::now();
    let deadline = began + Duration::from_secs(secs);
    let statuses = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
        String,
        u32,
    >::new()));
    let fresh = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut workers = Vec::new();
    for w in 0..12u64 {
        let (app, users, statuses, moderator, fresh, phc) = (
            app.clone(),
            users.clone(),
            statuses.clone(),
            moderator.clone(),
            fresh.clone(),
            phc.clone(),
        );
        workers.push(tokio::spawn(async move {
            let mut rng = Lcg(w * 7_919 + 17);
            let mut slowest = Duration::ZERO;
            while Instant::now() < deadline {
                let (ia, ib) = (rng.next(USERS), rng.next(USERS));
                let (a, b) = {
                    let u = users.lock().unwrap();
                    (u[ia].clone(), u[ib].clone())
                };
                let t = Instant::now();
                let mod_send = |body: Value| {
                    let app = app.clone();
                    let sid = moderator.sid.clone();
                    async move {
                        send(
                            &app.router,
                            request("POST", "/api/v1/mod/actions", Some(&body), Some(&sid)),
                        )
                        .await
                        .status
                    }
                };
                let label = match rng.next(12) {
                    0 => format!(
                        "remove post {}",
                        mod_send(action_body(
                            "post",
                            live_post(&app, &a).await,
                            "remove",
                            &[]
                        ))
                        .await
                    ),
                    1 => format!(
                        "restrict post {}",
                        mod_send(action_body(
                            "post",
                            live_post(&app, &a).await,
                            "restrict",
                            &[]
                        ))
                        .await
                    ),
                    2 => {
                        // A suspension, then a fresh user in the slot, so the storm keeps
                        // signed in owners to race.
                        let status = mod_send(action_body("user", a.id, "suspend_user", &[])).await;
                        let n = fresh.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let new = storm_user(&app, &format!("fresh{n}"), &phc).await;
                        users.lock().unwrap()[ia] = new;
                        format!("suspend {status}")
                    }
                    3 => format!(
                        "restrict user {}",
                        mod_send(action_body("user", a.id, "restrict", &[])).await
                    ),
                    4 => {
                        // A report and its decision, the reporter b, removing a's post.
                        let p = live_post(&app, &a).await;
                        let r = send(
                            &app.router,
                            request(
                                "POST",
                                "/api/v1/reports",
                                Some(&report_body("post", p)),
                                Some(&b.sid),
                            ),
                        )
                        .await;
                        let reports: Vec<i64> = if r.status == 201 {
                            vec![r.id()]
                        } else {
                            vec![]
                        };
                        let m = mod_send(action_body("post", p, "remove", &reports)).await;
                        format!("report {} remove {m}", r.status)
                    }
                    5 => {
                        // A comment of b on a's post, then its removal.
                        let p = live_post(&app, &a).await;
                        let c = send(
                            &app.full,
                            request(
                                "POST",
                                &format!("/api/v1/posts/{p}/comments"),
                                Some(&json!({"body": "hey", "request_id": null})),
                                Some(&b.sid),
                            ),
                        )
                        .await;
                        let m = match c.body["id"].as_str() {
                            Some(id) => {
                                mod_send(action_body("comment", id.parse().unwrap(), "remove", &[]))
                                    .await
                            }
                            None => 0,
                        };
                        format!("comment {} remove comment {m}", c.status)
                    }
                    6 => {
                        let p = live_post(&app, &a).await;
                        let r = send(
                            &app.full,
                            request("DELETE", &format!("/api/v1/posts/{p}"), None, Some(&a.sid)),
                        )
                        .await;
                        format!("own delete {}", r.status)
                    }
                    7 => {
                        let r = send(
                            &app.full,
                            request(
                                "POST",
                                "/api/v1/auth/login/password",
                                Some(&json!({"username": a.name, "password": PASSWORD})),
                                None,
                            ),
                        )
                        .await;
                        format!("sign in {}", r.status)
                    }
                    8 if a.id != b.id => {
                        // A block as sn-graph takes it: both users rows FOR UPDATE, ascending.
                        let unblock = rng.next(2) == 0;
                        let done: Result<(), sqlx::Error> = async {
                            let mut tx = app.db.app.begin().await?;
                            let (lo, hi) = (a.id.min(b.id), a.id.max(b.id));
                            let mut both = true;
                            for id in [lo, hi] {
                                let got: Option<i32> = sqlx::query_scalar(
                                    "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
                                )
                                .bind(id)
                                .fetch_optional(&mut *tx)
                                .await?;
                                both &= got.is_some();
                            }
                            if both && unblock {
                                sqlx::query(
                                    "DELETE FROM blocks WHERE blocker_id = $1 AND blocked_id = $2",
                                )
                                .bind(b.id)
                                .bind(a.id)
                                .execute(&mut *tx)
                                .await?;
                            } else if both {
                                sqlx::query(
                                    "DELETE FROM follows WHERE (follower_id = $1 AND followee_id = $2) \
                                     OR (follower_id = $2 AND followee_id = $1)",
                                )
                                .bind(a.id)
                                .bind(b.id)
                                .execute(&mut *tx)
                                .await?;
                                sqlx::query(
                                    "INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2) \
                                     ON CONFLICT DO NOTHING",
                                )
                                .bind(b.id)
                                .bind(a.id)
                                .execute(&mut *tx)
                                .await?;
                            }
                            tx.commit().await
                        }
                        .await;
                        match done {
                            Ok(()) => if unblock { "unblock" } else { "block" }.to_owned(),
                            Err(e) => format!("block failed: {e}"),
                        }
                    }
                    9 if rng.next(6) == 0 => {
                        // The purge order of DESIGN 6.2 for the parts built so far, then a new
                        // user in the slot.
                        app.safety.purge_user(a.id()).await.unwrap();
                        app.social.purge_user(a.id()).await.unwrap();
                        app.accounts.purge_user(a.id()).await.unwrap();
                        let n = fresh.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let new = storm_user(&app, &format!("fresh{n}"), &phc).await;
                        users.lock().unwrap()[ia] = new;
                        "purge".to_owned()
                    }
                    10 => {
                        let r = send(
                            &app.router,
                            request("GET", "/api/v1/mod/queue", None, Some(&moderator.sid)),
                        )
                        .await;
                        format!("queue {}", r.status)
                    }
                    _ => format!("new post {}", try_post(&app, &a).await.is_some()),
                };
                slowest = slowest.max(t.elapsed());
                *statuses.lock().unwrap().entry(label).or_default() += 1;
            }
            slowest
        }));
    }
    let mut slowest = Duration::ZERO;
    for w in workers {
        let took = tokio::time::timeout(Duration::from_secs(secs + 60), w)
            .await
            .expect("a worker waited a minute past the storm")
            .unwrap();
        slowest = slowest.max(took);
    }
    let statuses = statuses.lock().unwrap().clone();
    println!(
        "storm: {} operations in {:.1} s, slowest {:.2} s, {statuses:?}",
        statuses.values().sum::<u32>(),
        began.elapsed().as_secs_f64(),
        slowest.as_secs_f64()
    );
    for label in statuses.keys() {
        assert!(
            !label.split(' ').any(|w| w.starts_with('5') && w.len() == 3),
            "an answer of 500 or above: {label}"
        );
        assert!(!label.contains("failed"), "{label}");
    }
    assert!(slowest < Duration::from_secs(60));
    assert_eq!(
        deadlocks(&app).await,
        deadlocks_before,
        "deadlocks counted by the database"
    );
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM moderation_actions a WHERE a.action <> 4 AND NOT EXISTS \
             (SELECT 1 FROM statements_of_reasons s WHERE s.action_id = a.id)"
        )
        .await,
        0
    );
}

/// Waits until `n` backends of this database wait on a lock another holds, by
/// `pg_blocking_pids`, so a backend that never blocked fails the caller instead of passing on
/// timing.
async fn wait_blocked(app: &App, n: i64) -> bool {
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND cardinality(pg_blocking_pids(pid)) > 0",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if blocked >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// A comment delete takes its comment and then its notification, so the delete of the `users`
/// row, whose cascade reaches the user's notifications and then the comments on the user's posts,
/// must not take them the other way round: the purge holds the comment first (DESIGN 6.2, the
/// order of sn-social's purge), whatever rows landed after the earlier steps. The delete is
/// parked on a comment the purge needs, then asks for the notification the cascade deletes first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_cascade_takes_comment_before_notification() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "cascadeowner").await;
    let reader = seed(&app, "cascadereader").await;
    let post = post(&app, &owner).await;
    let comment = comment_with(&app, post, &reader, 1).await;
    let note = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO notifications (id, user_id, kind, actor_id, post_id, comment_id) \
         VALUES ($1, $2, 2, $3, $4, $5)",
    )
    .bind(note)
    .bind(owner.id)
    .bind(reader.id)
    .bind(post)
    .bind(comment)
    .execute(&app.db.owner)
    .await
    .unwrap();
    // The comment delete's first statement, its row held until the commit.
    let mut tx = app.db.app.begin().await.unwrap();
    sqlx::query("UPDATE comments SET state = 3 WHERE id = $1")
        .bind(comment)
        .execute(&mut *tx)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let id = owner.id();
    let purge = tokio::spawn(async move { accounts.purge_user(id).await });
    // The purge waits on the comment the delete holds.
    assert!(
        wait_blocked(&app, 1).await,
        "the purge never waited on the comment"
    );
    // Its notification, the second statement of the comment delete.
    let deleted = sqlx::query(
        "DELETE FROM notifications WHERE user_id = $1 AND actor_id = $2 AND kind = 2 \
         AND coalesce(post_id, 0) = $3 AND comment_id = $4",
    )
    .bind(owner.id)
    .bind(reader.id)
    .bind(post)
    .bind(comment)
    .execute(&mut *tx)
    .await;
    let committed = match deleted {
        Ok(_) => tx.commit().await,
        Err(e) => Err(e),
    };
    let purged = purge.await.unwrap();
    assert!(
        committed.is_ok() && purged.is_ok(),
        "deadlock: delete {committed:?}, purge {purged:?}"
    );
}

/// A writer that is no purge (an unlike, a comment delete) takes a like and then the like's
/// notification, so the purge of the liker, which holds the notification through the actor's
/// cascade, must hold the like first: unfixed it holds the notification and waits on the like
/// while the writer holds the like and waits on the notification. The writer holds no purge lock,
/// so the advisory lock cannot hide the order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_takes_likes_before_notifications() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "likeowner").await;
    let liker = seed(&app, "likeliker").await;
    let post = post(&app, &owner).await;
    sqlx::query("INSERT INTO likes (post_id, user_id) VALUES ($1, $2)")
        .bind(post)
        .bind(liker.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let like_note = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
         VALUES ($1, $2, 1, $3, $4)",
    )
    .bind(like_note)
    .bind(owner.id)
    .bind(liker.id)
    .bind(post)
    .execute(&app.db.owner)
    .await
    .unwrap();
    // The writer's first statement, the like, held until its commit.
    let mut writer = app.db.app.begin().await.unwrap();
    sqlx::query("DELETE FROM likes WHERE post_id = $1 AND user_id = $2")
        .bind(post)
        .bind(liker.id)
        .execute(&mut *writer)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let liker_id = liker.id();
    let purge = tokio::spawn(async move { accounts.purge_user(liker_id).await });
    assert!(
        wait_blocked(&app, 1).await,
        "the liker's purge never waited on the like"
    );
    // The writer's second statement, the notification.
    let locked = sqlx::query("SELECT 1 FROM notifications WHERE id = $1 FOR UPDATE")
        .bind(like_note)
        .execute(&mut *writer)
        .await;
    let committed = match locked {
        Ok(_) => writer.commit().await,
        Err(e) => Err(e),
    };
    let purged = purge.await.unwrap();
    assert!(
        committed.is_ok() && purged.is_ok(),
        "deadlock: writer {committed:?}, purge {purged:?}"
    );
}

/// Waits until a backend of this database waits on an advisory lock, as a purge waits on the
/// lock every purge transaction takes first.
async fn wait_advisory(app: &App) -> bool {
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// The purge of a post owner of Social parked in its transaction on a notification a blocker
/// holds, after it deleted the owner's rows: the blocker's transaction and the purge's task.
async fn parked_social_purge(
    app: &App,
    name: &str,
) -> (
    sqlx::Transaction<'static, sqlx::Postgres>,
    tokio::task::JoinHandle<Result<(), sqlx::Error>>,
) {
    let owner = seed(app, name).await;
    let post = post(app, &owner).await;
    let note = app.seeds.next_id().unwrap().as_i64();
    sqlx::query("INSERT INTO notifications (id, user_id, kind, post_id) VALUES ($1, $2, 3, $3)")
        .bind(note)
        .bind(owner.id)
        .bind(post)
        .execute(&app.db.owner)
        .await
        .unwrap();
    let mut hold = app.db.app.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM notifications WHERE id = $1 FOR UPDATE")
        .bind(note)
        .execute(&mut *hold)
        .await
        .unwrap();
    let social = app.social.clone();
    let id = owner.id();
    let parked = tokio::spawn(async move { social.purge_user(id).await });
    assert!(
        wait_blocked(app, 1).await,
        "the purge of Social never waited on the notification"
    );
    (hold, parked)
}

/// Every purge transaction first takes one advisory lock, so a purge never meets another in a
/// cycle over the rows of a user, whatever order each crate takes them in: sn-accounts with
/// sn-social's notes and likes of notes, and sn-graph's follows, blocks and mutes against both.
/// Social's purge is parked in its transaction, then another crate's purge of another user must
/// wait on the lock, and both end well once the blocker lets go.
async fn purge_waits_behind_social(
    name: &str,
    other: impl FnOnce(&App, Id) -> tokio::task::JoinHandle<Result<(), sqlx::Error>>,
) {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let (hold, parked) = parked_social_purge(&app, name).await;
    let victim = seed(&app, &format!("{name}other")).await;
    let second = other(&app, victim.id());
    assert!(
        wait_advisory(&app).await,
        "the second purge never waited on the purge lock"
    );
    hold.commit().await.unwrap();
    let (first, second) = (parked.await.unwrap(), second.await.unwrap());
    assert!(
        first.is_ok() && second.is_ok(),
        "first {first:?}, second {second:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_purge_waits_behind_a_social_purge() {
    purge_waits_behind_social("accsocial", |app, id| {
        let accounts = app.accounts.clone();
        tokio::spawn(async move { accounts.purge_user(id).await })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn graph_purge_waits_behind_a_social_purge() {
    purge_waits_behind_social("graphsocial", |app, id| {
        let graph = app.graph.clone();
        tokio::spawn(async move { graph.purge_user(id).await })
    })
    .await;
}

/// `note.expire` locks the note and then deletes it, which cascades to its likes, without the
/// owner's `users` row. The purge of the owner, whose cascade does the same, must hold the note
/// before the likes: with the likes first, it holds a like and waits on the note while the expire
/// waits on that like.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_purge_takes_a_note_before_its_likes() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let owner = seed(&app, "noteowner").await;
    let liker = seed(&app, "noteliker").await;
    let note = app.seeds.next_id().unwrap().as_i64();
    sqlx::query("INSERT INTO notes (author_id, id, body) VALUES ($1, $2, 'hi')")
        .bind(owner.id)
        .bind(note)
        .execute(&app.db.owner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO note_likes (note_id, liker_id) VALUES ($1, $2)")
        .bind(note)
        .bind(liker.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
    // The expire's lock on the note, held until its delete.
    let mut expire = app.db.app.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM notes WHERE id = $1 FOR UPDATE")
        .bind(note)
        .execute(&mut *expire)
        .await
        .unwrap();
    let accounts = app.accounts.clone();
    let id = owner.id();
    let purge = tokio::spawn(async move { accounts.purge_user(id).await });
    assert!(
        wait_blocked(&app, 1).await,
        "the purge never waited on the note"
    );
    let deleted = sqlx::query("DELETE FROM notes WHERE id = ANY($1)")
        .bind(vec![note])
        .execute(&mut *expire)
        .await;
    let committed = match deleted {
        Ok(_) => expire.commit().await,
        Err(e) => Err(e),
    };
    let purged = purge.await.unwrap();
    assert!(
        committed.is_ok() && purged.is_ok(),
        "deadlock: expire {committed:?}, purge {purged:?}"
    );
}

/// `note.expire` holds a batch of notes and then deletes them, which reaches the likes on them.
/// The purge of Social for a user whose note expires with the note they liked must hold the
/// user's own note before the likes they gave: with the likes first, it holds the like and waits
/// on the note while the expire waits on that like.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn social_purge_takes_the_own_note_before_the_likes_it_gave() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let user = seed(&app, "likenoteuser").await;
    let other = seed(&app, "likenoteother").await;
    let mut notes = Vec::new();
    for owner in [user.id, other.id] {
        let note = app.seeds.next_id().unwrap().as_i64();
        sqlx::query("INSERT INTO notes (author_id, id, body) VALUES ($1, $2, 'hi')")
            .bind(owner)
            .bind(note)
            .execute(&app.db.owner)
            .await
            .unwrap();
        notes.push(note);
    }
    notes.sort_unstable();
    let other_note: i64 = sqlx::query_scalar("SELECT id FROM notes WHERE author_id = $1")
        .bind(other.id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO note_likes (note_id, liker_id) VALUES ($1, $2)")
        .bind(other_note)
        .bind(user.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
    // The expire's batch, both notes locked in id order and held until its delete.
    let mut expire = app.db.app.begin().await.unwrap();
    sqlx::query("SELECT id FROM notes WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(&notes)
        .execute(&mut *expire)
        .await
        .unwrap();
    let social = app.social.clone();
    let id = user.id();
    let purge = tokio::spawn(async move { social.purge_user(id).await });
    assert!(
        wait_blocked(&app, 1).await,
        "the purge never waited on the user's note"
    );
    let deleted = sqlx::query("DELETE FROM notes WHERE id = ANY($1)")
        .bind(&notes)
        .execute(&mut *expire)
        .await;
    let committed = match deleted {
        Ok(_) => expire.commit().await,
        Err(e) => Err(e),
    };
    let purged = purge.await.unwrap();
    assert!(
        committed.is_ok() && purged.is_ok(),
        "deadlock: expire {committed:?}, purge {purged:?}"
    );
}

/// One run of the Social job `kind`, on a task of its own.
fn run_social_job(app: &App, kind: &'static str) -> tokio::task::JoinHandle<()> {
    let social = app.social.clone();
    tokio::spawn(async move {
        let handlers = social.handlers();
        let handler = handlers.iter().find(|h| h.kind() == kind).unwrap();
        let job = sn_jobs::ClaimedJob {
            id: Id::from_i64(1),
            kind: kind.to_owned(),
            payload: json!({}),
            attempt: 1,
            max_attempts: 3,
            lease_token: 1,
            owner_id: None,
        };
        handler.run(&job).await.unwrap();
    })
}

/// `note.expire` deletes a batch of notes, whose cascade reaches the likes on them in heap order,
/// while the purge of a liker locks the likes it gave in ascending note order. The job is parked
/// behind a like a blocker holds, the purge of the liker joins it, and neither may be a victim
/// when the blocker lets go. The notes sit in the heap in the reverse of their ids.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn note_expire_takes_the_likes_of_its_batch_in_the_order_of_the_purge() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let first = seed(&app, "expfirst").await;
    let second = seed(&app, "expsecond").await;
    let liker = seed(&app, "expliker").await;
    let low = app.seeds.next_id().unwrap().as_i64();
    let high = app.seeds.next_id().unwrap().as_i64();
    for (author, note) in [(second.id, high), (first.id, low)] {
        sqlx::query(
            "INSERT INTO notes (author_id, id, body, created_at, expires_at) \
             VALUES ($1, $2, 'hi', now() - interval '2 hours', now() - interval '1 hour')",
        )
        .bind(author)
        .bind(note)
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    for note in [low, high] {
        sqlx::query("INSERT INTO note_likes (note_id, liker_id) VALUES ($1, $2)")
            .bind(note)
            .bind(liker.id)
            .execute(&app.db.owner)
            .await
            .unwrap();
    }
    // The blocker holds the like on the higher note.
    let mut blocker = app.db.app.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM note_likes WHERE note_id = $1 FOR UPDATE")
        .bind(high)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let expire = run_social_job(&app, "note.expire");
    assert!(
        wait_blocked(&app, 1).await,
        "the job never waited on the like"
    );
    let social = app.social.clone();
    let id = liker.id();
    let purge = tokio::spawn(async move { social.purge_user(id).await });
    assert!(
        wait_blocked(&app, 2).await,
        "the purge never waited behind the job"
    );
    blocker.commit().await.unwrap();
    let purged = purge.await.unwrap();
    let expired = expire.await;
    assert!(
        purged.is_ok() && expired.is_ok(),
        "deadlock: purge {purged:?}, expire {expired:?}"
    );
}

/// Which of the two opens the blocker holds.
enum Held {
    Lower,
    Higher,
}

/// The same for the opens of instants: `instants.expire` ends tombstones whose cascade reaches the
/// opens, while the purge of a viewer takes the opens they made. Both take them in ascending
/// instant order; the two tests below put the opening times each way round, as the purge's walk by
/// opening time and the retirement's walk by the heap would each cross the other in one of them.
async fn instant_retirement_meets_a_viewer_purge(
    low_hours_ago: u32,
    high_hours_ago: u32,
    held_instant: Held,
) {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "insauthor").await;
    let viewer = seed(&app, "insviewer").await;
    let low = app.seeds.next_id().unwrap().as_i64();
    let high = app.seeds.next_id().unwrap().as_i64();
    for instant in [high, low] {
        let media = app.seeds.next_id().unwrap().as_i64();
        sqlx::query(
            "INSERT INTO instants (id, author_id, media_id, photo_key, photo_ext, photo_width, \
             photo_height, state) VALUES ($1, $2, $3, '\\x00', 1, 1, 1, 5)",
        )
        .bind(instant)
        .bind(author.id)
        .bind(media)
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    // The open made last goes in first, so a walk of the viewer's opens meets it first whether it
    // goes by the heap or by opening time.
    let mut opens = [(low, low_hours_ago), (high, high_hours_ago)];
    opens.sort_by_key(|&(_, hours_ago)| hours_ago);
    for (instant, hours_ago) in opens {
        sqlx::query(
            "INSERT INTO instant_opens (instant_id, viewer_id, opened_at) \
             VALUES ($1, $2, now() - $3::interval)",
        )
        .bind(instant)
        .bind(viewer.id)
        .bind(format!("{hours_ago} hours"))
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    let mut blocker = app.db.app.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM instant_opens WHERE instant_id = $1 FOR UPDATE")
        .bind(match held_instant {
            Held::Lower => low,
            Held::Higher => high,
        })
        .execute(&mut *blocker)
        .await
        .unwrap();
    let expire = run_social_job(&app, "instants.expire");
    assert!(
        wait_blocked(&app, 1).await,
        "the job never waited on the open"
    );
    let social = app.social.clone();
    let id = viewer.id();
    let purge = tokio::spawn(async move { social.purge_user(id).await });
    assert!(
        wait_blocked(&app, 2).await,
        "the purge never waited behind the job"
    );
    blocker.commit().await.unwrap();
    let purged = purge.await.unwrap();
    let expired = expire.await;
    assert!(
        purged.is_ok() && expired.is_ok(),
        "deadlock: purge {purged:?}, expire {expired:?}"
    );
}

/// The lower instant opened last: the retirement, taking opens in heap order, would cross the
/// purge.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instant_retirement_takes_the_opens_of_its_batch_in_the_order_of_the_purge() {
    instant_retirement_meets_a_viewer_purge(0, 1, Held::Higher).await;
}

/// The higher instant opened last: the purge, walking the viewer's opens by opening time, would
/// cross the retirement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_viewer_purge_takes_its_opens_in_the_order_of_the_retirement() {
    instant_retirement_meets_a_viewer_purge(1, 0, Held::Lower).await;
}
