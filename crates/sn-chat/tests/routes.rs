#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Input rules, the list route, what a non member sees, the rate rule, the purge and the export
//! of chat, and the lock order against the device writes.

mod common;

use common::*;
use serde_json::{Value, json};

async fn user_with(app: &App, name: &str, n: usize) -> (User, Vec<i64>) {
    let user = seed(app, name).await;
    let mut devices = Vec::new();
    for i in 0..n {
        devices.push(active_device(app, &user, &format!("{name}-{i}")).await);
    }
    (user, devices)
}

async fn act(app: &App, who: &User, conversation: i64, action: &str) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/{action}"),
        json!({}),
    )
    .await
}

fn body(device: i64, members: &[&User], group: &str, is_direct: bool) -> Value {
    json!({
        "device_id": device.to_string(),
        "member_user_ids": members.iter().map(|m| m.id.to_string()).collect::<Vec<_>>(),
        "group_id": group,
        "is_direct": is_direct,
    })
}

#[tokio::test]
async fn create_input_is_checked_before_anything_is_written() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    let post_create = |v: Value| post(&app, &ana, "/conversations", v);
    let ok_group = group_id();
    let short = base64_of(15);
    let long = base64_of(65);
    let cases: Vec<(&str, Value, u16)> = vec![
        (
            "group id too short",
            body(a[0], &[&bob], &short, false),
            422,
        ),
        ("group id too long", body(a[0], &[&bob], &long, false), 422),
        (
            "group id not base64",
            body(a[0], &[&bob], "!!!", false),
            422,
        ),
        ("no members", body(a[0], &[], &ok_group, false), 422),
        (
            "a direct conversation names two",
            body(a[0], &[&bob, &cara], &ok_group, true),
            422,
        ),
        (
            "the caller invites themselves",
            body(a[0], &[&ana], &ok_group, false),
            422,
        ),
        (
            "a member twice",
            body(a[0], &[&bob, &bob], &ok_group, false),
            422,
        ),
        (
            "another user's device",
            body(b[0], &[&bob], &ok_group, false),
            404,
        ),
        ("an unknown device", body(7, &[&bob], &ok_group, false), 404),
    ];
    for (what, v, status) in cases {
        let r = post_create(v).await;
        assert_eq!(r.status, status, "{what}: {}", r.body);
    }
    assert_eq!(scalar(&app, "SELECT count(*) FROM conversations").await, 0);

    // A field the route does not know, a body that is not an object, a missing session.
    let mut extra = body(a[0], &[&bob], &ok_group, false);
    extra["admin"] = json!(true);
    assert_eq!(post_create(extra).await.status, 400);
    assert_eq!(post_create(json!([1])).await.status, 400);
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/conversations",
            Some(&body(a[0], &[&bob], &ok_group, false)),
            None,
        ),
    )
    .await;
    assert_eq!(r.status, 401);

    // A revoked device may not create, and a group id is used once.
    let spare = active_device(&app, &ana, "spare").await;
    assert_eq!(revoke(&app, &ana, spare).await.status, 204);
    assert_eq!(
        post_create(body(spare, &[&bob], &ok_group, false))
            .await
            .status,
        404
    );
    assert_eq!(
        post_create(body(a[0], &[&bob], &ok_group, false))
            .await
            .status,
        201
    );
    let r = post_create(body(a[0], &[&cara], &ok_group, false)).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(scalar(&app, "SELECT count(*) FROM conversations").await, 1);
}

fn base64_of(n: usize) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(vec![0x5Au8; n])
}

/// What a user who is not in a conversation sees is what a missing conversation gives.
#[tokio::test]
async fn non_member_sees_a_missing_conversation() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (eve, e) = user_with(&app, "eve", 1).await;
    mutual(&app, &ana, &bob).await;
    let id = created(&app, &ana, a[0], &[&bob], false).await;
    let missing = 4_000_000_000_i64;
    for (method, path, payload) in [
        ("GET", "", None),
        ("POST", "/accept", Some(json!({}))),
        ("POST", "/decline", Some(json!({}))),
        ("POST", "/leave", Some(json!({}))),
        (
            "POST",
            "/members",
            Some(json!({"device_id": e[0].to_string(), "user_ids": [bob.id.to_string()]})),
        ),
        (
            "POST",
            "/reopen",
            Some(json!({"device_id": e[0].to_string(), "group_id": group_id()})),
        ),
    ] {
        let theirs = call(
            &app,
            method,
            &format!("/conversations/{id}{path}"),
            payload.clone(),
            &eve,
        )
        .await;
        let unknown = call(
            &app,
            method,
            &format!("/conversations/{missing}{path}"),
            payload,
            &eve,
        )
        .await;
        assert_eq!(theirs.status, 404, "{method} {path}: {}", theirs.body);
        assert_eq!(theirs.body, unknown.body, "{method} {path}");
    }
    for path in ["/conversations/abc", "/conversations/-5"] {
        assert_eq!(call(&app, "GET", path, None, &eve).await.status, 404);
    }
    assert_eq!(
        call(&app, "GET", "/conversations", None, &eve).await.body["items"],
        json!([])
    );
}

#[tokio::test]
async fn list_pages_newest_first() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let mut made = Vec::new();
    for _ in 0..5 {
        made.push(created(&app, &ana, a[0], &[&bob], false).await);
    }
    made.reverse();
    let mut seen = Vec::new();
    let mut path = "/conversations?limit=2".to_owned();
    loop {
        let r = call(&app, "GET", &path, None, &ana).await;
        assert_eq!(r.status, 200, "{}", r.body);
        for item in r.body["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().parse::<i64>().unwrap());
        }
        match r.body["next_cursor"].as_str() {
            Some(cursor) => path = format!("/conversations?limit=2&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(seen, made);
    for bad in ["cursor=abc", "limit=x", "cursor=-1"] {
        let r = call(&app, "GET", &format!("/conversations?{bad}"), None, &ana).await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
    // A conversation left is gone from the list.
    assert_eq!(act(&app, &bob, made[0], "leave").await.status, 204);
    let r = call(&app, "GET", "/conversations?limit=50", None, &bob).await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 4);
}

/// The configured `conversation_create` rule (30 an hour after a burst of 10) answers 429 with
/// the usual body, for creates and reopens, and spends nothing for a refused body.
#[tokio::test]
async fn conversation_create_is_rate_limited() {
    let _slot = db_slot().await;
    let app = app_with_rules(
        sn_db::db_or_skip!(),
        &configured_rule_only(sn_core::RateAction::ConversationCreate),
    );
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    // A refused body spends nothing.
    for _ in 0..12 {
        let r = post(
            &app,
            &ana,
            "/conversations",
            body(a[0], &[], &group_id(), false),
        )
        .await;
        assert_eq!(r.status, 422);
    }
    for _ in 0..10 {
        assert_eq!(create(&app, &ana, a[0], &[&bob], false).await.status, 201);
    }
    let r = create(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    assert!(r.headers.contains_key("retry-after"));
    assert_eq!(scalar(&app, "SELECT count(*) FROM conversations").await, 10);
}

#[tokio::test]
async fn purge_and_export() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    // Alive with bob after the purge; alone with cara who left; a group ana administers.
    let with_bob = created(&app, &ana, a[0], &[&bob], true).await;
    let with_cara = created(&app, &ana, a[0], &[&cara], true).await;
    assert_eq!(act(&app, &cara, with_cara, "leave").await.status, 204);
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    join_device(&app, with_bob, a[1], 2).await;
    join_device(&app, with_bob, b[0], 2).await;
    join_device(&app, group, b[0], 2).await;

    let export = app.chat.export_user(ana.id()).await.unwrap();
    let listed = export["conversations"].as_array().unwrap();
    assert_eq!(listed.len(), 3, "{export}");
    let text = export.to_string();
    for forbidden in ["group_id", "body", "mls", "ciphertext", "seed"] {
        assert!(!text.contains(forbidden), "{forbidden} in {text}");
    }
    let one = listed
        .iter()
        .find(|c| c["id"] == json!(with_bob.to_string()))
        .unwrap();
    assert_eq!(one["is_direct"], true);
    assert_eq!(one["state"], "accepted");
    assert_eq!(one["members"].as_array().unwrap().len(), 2);
    // Another user's export never names a conversation they are not in.
    let theirs = app.chat.export_user(cara.id()).await.unwrap();
    let mut ids: Vec<&str> = theirs["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    let mut want = vec![with_cara.to_string(), group.to_string()];
    want.sort_unstable();
    assert_eq!(ids, want, "only the conversations the user is in");

    app.chat.purge_user(ana.id()).await.unwrap();
    assert_eq!(member_state(&app, with_bob, &ana).await, None);
    assert_eq!(member_state(&app, group, &ana).await, None);
    assert_eq!(member_state(&app, with_bob, &bob).await, Some(1));
    // The conversation nobody is in any more is gone, the others stay for those still in them.
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM conversations WHERE id = {with_cara}")
        )
        .await,
        0
    );
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT count(*) FROM conversations WHERE id IN ({with_bob}, {group})")
        )
        .await,
        2
    );
    // Her devices that were leaves become pending removals, her adds are gone, and the group's
    // admin is the earliest joined member left.
    let removals: Vec<(i64, i64, i16)> = sqlx::query_as(
        "SELECT conversation_id, device_id, reason FROM pending_removals ORDER BY 1, 2",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert!(removals.contains(&(with_bob, a[0], 2)), "{removals:?}");
    assert!(removals.contains(&(with_bob, a[1], 2)), "{removals:?}");
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM pending_device_adds WHERE device_id IN ({}, {})",
                a[0], a[1]
            )
        )
        .await,
        0
    );
    let admin: Option<i64> =
        sqlx::query_scalar("SELECT admin_user_id FROM conversations WHERE id = $1")
            .bind(group)
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(admin, Some(bob.id));
    // Again, and for a user who never existed: nothing to do.
    app.chat.purge_user(ana.id()).await.unwrap();
    app.chat
        .purge_user(sn_core::Id::from_i64(99))
        .await
        .unwrap();
}

/// Membership writes, device writes and the purge run together without a deadlock: users rows
/// first, in ascending order, then the conversation rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn membership_and_device_writes_never_deadlock() {
    let _slot = db_slot().await;
    let app = std::sync::Arc::new(app(sn_db::db_or_skip!()));
    let mut users = Vec::new();
    for i in 0..4 {
        let (u, d) = user_with(&app, &format!("usr{i}"), 2).await;
        users.push((u, d));
    }
    for i in 0..4 {
        for j in i + 1..4 {
            mutual(&app, &users[i].0, &users[j].0).await;
        }
    }
    app.changes.lock().unwrap().clear();
    let before = deadlocks(&app).await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let users = std::sync::Arc::new(users);
    let mut tasks = Vec::new();
    // Creators: groups and directs among the four, adds, leaves, accepts.
    for me in 0..4usize {
        let (app, stop, users) = (app.clone(), stop.clone(), users.clone());
        tasks.push(tokio::spawn(async move {
            let mut server_errors = 0;
            let mut round = 0usize;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                round += 1;
                let (who, devices) = &users[me];
                let other = &users[(me + 1 + round % 3) % 4].0;
                let third = &users[(me + 1 + (round + 1) % 3) % 4].0;
                let r = create(&app, who, devices[0], &[other, third], false).await;
                server_errors += usize::from(r.status >= 500);
                if r.status == 201 {
                    let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
                    for action in ["accept", "leave"] {
                        let r = act(&app, other, id, action).await;
                        server_errors += usize::from(r.status >= 500);
                    }
                    let r = act(&app, who, id, "decline").await;
                    server_errors += usize::from(r.status >= 500);
                }
                let r = create(&app, who, devices[0], &[other], true).await;
                server_errors += usize::from(r.status >= 500);
                if r.status == 409 {
                    let extra = &r.body["error"]["extra"];
                    let id: i64 = extra["conversation"]["id"]
                        .as_str()
                        .or_else(|| extra["conversation_id"].as_str())
                        .unwrap()
                        .parse()
                        .unwrap();
                    let r = act(&app, who, id, "leave").await;
                    server_errors += usize::from(r.status >= 500);
                    let r = post(
                        &app,
                        who,
                        &format!("/conversations/{id}/reopen"),
                        json!({"device_id": devices[0].to_string(), "group_id": group_id()}),
                    )
                    .await;
                    server_errors += usize::from(r.status >= 500);
                }
            }
            server_errors
        }));
    }
    // Device writers: register and certify, revoke, and chat reacting to each.
    {
        let (app, stop, users) = (app.clone(), stop.clone(), users.clone());
        tasks.push(tokio::spawn(async move {
            let mut server_errors = 0;
            // A revocation makes the identity rotate before the next certification, so the
            // devices are certified first and revoked one by one while the storm runs.
            let mut pool = Vec::new();
            for who in 0..4usize {
                for k in 0..4 {
                    let fresh = active_device(&app, &users[who].0, &format!("fresh{who}{k}")).await;
                    pool.push((who, fresh));
                }
            }
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let Some((who, fresh)) = pool.pop() else {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    continue;
                };
                let who = &users[who].0;
                let r = revoke(&app, who, fresh).await;
                // An add that names a device which verifies no more, for the reconcile to drop.
                let _ = sqlx::query(
                    "INSERT INTO pending_device_adds (conversation_id, device_id) \
                     SELECT id, $1 FROM conversations ORDER BY id DESC LIMIT 3 \
                     ON CONFLICT DO NOTHING",
                )
                .bind(fresh)
                .execute(&app.db.owner)
                .await;
                server_errors += usize::from(r.status >= 500);
                let changes: Vec<_> = std::mem::take(&mut *app.changes.lock().unwrap());
                for change in changes {
                    if app.chat.on_device_change(change).await.is_err() {
                        server_errors += 1;
                    }
                }
                app.run_job("chat.reconcile").await;
            }
            server_errors
        }));
    }
    // Whenever it is looked at, a group with an accepted member has an accepted admin.
    {
        let (app, stop) = (app.clone(), stop.clone());
        tasks.push(tokio::spawn(async move {
            let mut broken = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                broken += usize::try_from(admin_violations(&app).await).unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            broken
        }));
    }
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut total = 0;
    for t in tasks {
        total += t.await.unwrap();
    }
    assert_eq!(
        total, 0,
        "no 5xx, no failed reaction, no group without its admin"
    );
    assert_eq!(deadlocks(&app).await, before, "no deadlock");
    assert!(scalar(&app, "SELECT count(*) FROM conversations").await > 0);
}

/// The export names the other members of a conversation only where the exporter is requested or
/// accepted, as the app does (404 for the rest): after a leave or a decline the list holds only
/// the exporter's own row and state.
#[tokio::test]
async fn an_export_lists_other_members_only_where_the_user_is_in() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    let left = created(&app, &ana, a[0], &[&cara], true).await;
    assert_eq!(act(&app, &cara, left, "leave").await.status, 204);
    let inside = created(&app, &ana, a[0], &[&bob, &cara], false).await;

    let export = app.chat.export_user(cara.id()).await.unwrap();
    let listed = export["conversations"].as_array().unwrap();
    let find = |id: i64| {
        listed
            .iter()
            .find(|c| c["id"] == json!(id.to_string()))
            .unwrap()
    };
    let members = |id: i64| find(id)["members"].as_array().unwrap().clone();
    assert_eq!(find(left)["state"], "left");
    assert_eq!(
        members(left),
        vec![json!({"user_id": cara.id.to_string(), "state": "left"})],
        "a conversation the user left names nobody else"
    );
    assert_eq!(
        members(inside).len(),
        3,
        "a conversation the user is in lists everyone"
    );
}
