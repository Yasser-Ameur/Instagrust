#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The tests of conversations, membership and the one add rule (ADR-55), with
//! the real devices routes and the native sn-mls client making every identity and certificate.

mod common;

use common::*;
use serde_json::{Value, json};

/// A user and `n` active devices.
async fn user_with(app: &App, name: &str, n: usize) -> (User, Vec<i64>) {
    let user = seed(app, name).await;
    let mut devices = Vec::new();
    for i in 0..n {
        devices.push(active_device(app, &user, &format!("{name}-{i}")).await);
    }
    (user, devices)
}

/// (device, claimed_by, readd) of the pending adds of a conversation, by device.
async fn adds(app: &App, conversation: i64) -> Vec<(i64, Option<i64>, bool)> {
    sqlx::query_as(
        "SELECT device_id, claimed_by, readd FROM pending_device_adds \
         WHERE conversation_id = $1 ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

/// (device, reason) of the pending removals of a conversation, by device.
async fn removals(app: &App, conversation: i64) -> Vec<(i64, i16)> {
    sqlx::query_as(
        "SELECT device_id, reason FROM pending_removals WHERE conversation_id = $1 \
         ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

async fn conversation_devices(app: &App, conversation: i64) -> Vec<(i64, i64)> {
    sqlx::query_as(
        "SELECT device_id, added_at_seq FROM conversation_devices WHERE conversation_id = $1 \
         ORDER BY device_id",
    )
    .bind(conversation)
    .fetch_all(&app.db.owner)
    .await
    .unwrap()
}

async fn get(app: &App, who: &User, conversation: i64) -> Resp {
    call(
        app,
        "GET",
        &format!("/conversations/{conversation}"),
        None,
        who,
    )
    .await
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

async fn add_members(
    app: &App,
    who: &User,
    conversation: i64,
    device: i64,
    users: &[&User],
) -> Resp {
    let ids: Vec<String> = users.iter().map(|u| u.id.to_string()).collect();
    post(
        app,
        who,
        &format!("/conversations/{conversation}/members"),
        json!({ "device_id": device.to_string(), "user_ids": ids }),
    )
    .await
}

async fn reopen(app: &App, who: &User, conversation: i64, device: i64) -> Resp {
    post(
        app,
        who,
        &format!("/conversations/{conversation}/reopen"),
        json!({ "device_id": device.to_string(), "group_id": group_id() }),
    )
    .await
}

fn state_of(view: &Value, user: &User) -> String {
    view["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user"]["id"] == json!(user.id.to_string()))
        .map(|m| m["state"].as_str().unwrap().to_owned())
        .unwrap_or_default()
}

/// One direct conversation per pair, however many create at once and from whichever side, and
/// the 409 carries the conversation so a client that left can reopen it.
#[tokio::test]
async fn direct_conversation_unique() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    assert_eq!(r.body["is_direct"], true);
    assert_eq!(r.body["admin_user_id"], Value::Null);
    assert_eq!(r.body["epoch"], 0);
    assert_eq!(r.body["last_seq"], 0);
    assert_eq!(r.body["my_state"], "accepted");
    assert_eq!(r.body["pending_removals"], json!([]));
    assert_eq!(r.body["members"].as_array().unwrap().len(), 2);

    let again = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(again.code(), "conflict");
    assert_eq!(
        again.body["error"]["extra"]["conversation"]["id"],
        json!(id)
    );
    let from_bob = create(&app, &bob, b[0], &[&ana], true).await;
    assert_eq!(from_bob.status, 409, "{}", from_bob.body);
    assert_eq!(
        from_bob.body["error"]["extra"]["conversation"]["id"],
        json!(id)
    );

    // A pair that creates from both sides at once ends with one conversation.
    let (cara, c) = user_with(&app, "cara", 1).await;
    let (dan, d) = user_with(&app, "dan", 1).await;
    mutual(&app, &cara, &dan).await;
    let (to_dan, to_cara) = ([&dan], [&cara]);
    let results = tokio::join!(
        create(&app, &cara, c[0], &to_dan, true),
        create(&app, &dan, d[0], &to_cara, true),
        create(&app, &cara, c[0], &to_dan, true),
        create(&app, &dan, d[0], &to_cara, true),
        create(&app, &cara, c[0], &to_dan, true),
        create(&app, &dan, d[0], &to_cara, true),
    );
    let statuses = [
        results.0.status,
        results.1.status,
        results.2.status,
        results.3.status,
        results.4.status,
        results.5.status,
    ];
    assert_eq!(
        statuses.iter().filter(|s| **s == 201).count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == 409).count(),
        5,
        "{statuses:?}"
    );
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM conversations c WHERE is_direct AND EXISTS \
                 (SELECT 1 FROM conversation_members m WHERE m.conversation_id = c.id \
                  AND m.user_id = {}) AND EXISTS (SELECT 1 FROM conversation_members m \
                  WHERE m.conversation_id = c.id AND m.user_id = {})",
                cara.id, dan.id
            )
        )
        .await,
        1
    );

    // After a leave the same answer comes back, and it names the leaver's own state.
    let conversation: i64 = id.parse().unwrap();
    assert_eq!(act(&app, &ana, conversation, "leave").await.status, 204);
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["conversation_id"], json!(id));
    assert_eq!(r.body["error"]["extra"]["my_state"], "left");
}

/// A direct conversation keeps its id, takes a new group id, restarts at epoch 0 and keeps
/// counting seq; while both sides are accepted a reopen answers 409.
#[tokio::test]
async fn direct_reopen_same_id() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let old_group = r.body["group_id"].as_str().unwrap().to_owned();

    let r = reopen(&app, &ana, id, a[0]).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.code(), "conflict");

    // The group ran for a while: epoch 3, seq 7 next, a device of bob's joined.
    exec(
        &app,
        &format!("UPDATE conversations SET epoch = 3, next_seq = 7 WHERE id = {id}"),
    )
    .await;
    join_device(&app, id, b[0], 2).await;
    assert_eq!(act(&app, &ana, id, "leave").await.status, 204);
    assert_eq!(removals(&app, id).await, vec![(a[0], 2)]);

    let r = reopen(&app, &ana, id, a[1]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["id"], json!(id.to_string()));
    assert_ne!(r.body["group_id"], json!(old_group));
    assert_eq!(r.body["epoch"], 0);
    assert_eq!(r.body["last_seq"], 6, "seq keeps growing");
    assert_eq!(r.body["my_state"], "accepted");
    assert_eq!(state_of(&r.body, &bob), "accepted");
    // Only the reopening device is a leaf; every other device of both users is a pre-claimed
    // pending add; the old removals and the old roster are gone.
    assert_eq!(conversation_devices(&app, id).await, vec![(a[1], 7)]);
    assert_eq!(
        adds(&app, id).await,
        vec![(a[0], Some(a[1]), false), (b[0], Some(a[1]), false)]
    );
    assert_eq!(removals(&app, id).await, vec![]);
    assert_eq!(
        scalar(
            &app,
            &format!("SELECT next_seq FROM conversations WHERE id = {id}")
        )
        .await,
        7
    );
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM conversations").await,
        1,
        "nothing was created twice"
    );

    // Either side reopens: bob leaves, then bob reopens, and ana is set by may_message.
    assert_eq!(act(&app, &bob, id, "leave").await.status, 204);
    let r = reopen(&app, &bob, id, b[0]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(state_of(&r.body, &ana), "accepted");
    assert_eq!(act(&app, &bob, id, "leave").await.status, 204);

    // A group is reopened by its admin only (group_commit.rs), and a
    // stranger to the conversation finds nothing.
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &cara).await;
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    assert_eq!(act(&app, &bob, group, "accept").await.status, 204);
    assert_eq!(reopen(&app, &bob, group, b[0]).await.status, 404);
    assert_eq!(reopen(&app, &ana, group, a[0]).await.status, 200);
    let (eve, e) = user_with(&app, "eve", 1).await;
    assert_eq!(reopen(&app, &eve, id, e[0]).await.status, 404);
}

/// Create, add members and reopen each create pending adds claimed by the caller's device for
/// 10 minutes, for every active device of every member and the caller's other devices.
#[tokio::test]
async fn preclaimed_pending_adds() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 2).await;
    let (bob, b) = user_with(&app, "bob", 2).await;
    let (cara, c) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;

    let conversation = created(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(
        adds(&app, conversation).await,
        vec![
            (a[1], Some(a[0]), false),
            (b[0], Some(a[0]), false),
            (b[1], Some(a[0]), false)
        ]
    );
    let window = |c: i64| {
        format!(
            "SELECT count(*) FROM pending_device_adds WHERE conversation_id = {c} \
             AND claimed_until > now() + interval '9 minutes' \
             AND claimed_until <= now() + interval '10 minutes'"
        )
    };
    assert_eq!(scalar(&app, &window(conversation)).await, 3);
    assert_eq!(
        conversation_devices(&app, conversation).await,
        vec![(a[0], 1)],
        "the creator's device is a leaf from seq 1"
    );

    // Members: cara's device is pre-claimed by the device the caller names; a device that is
    // not a leaf of the conversation, or not the caller's, is not allowed to hold the claim.
    assert_eq!(
        add_members(&app, &ana, conversation, a[1], &[&cara])
            .await
            .status,
        404,
        "a[1] is not yet in the conversation"
    );
    assert_eq!(
        add_members(&app, &ana, conversation, b[0], &[&cara])
            .await
            .status,
        404,
        "another user's device"
    );
    assert_eq!(
        add_members(&app, &ana, conversation, a[0], &[&cara])
            .await
            .status,
        204
    );
    let all = adds(&app, conversation).await;
    assert!(all.contains(&(c[0], Some(a[0]), false)), "{all:?}");
    assert_eq!(scalar(&app, &window(conversation)).await, 4);

    // Reopen: a direct conversation between dan and eve, closed by eve's leave.
    let (dan, d) = user_with(&app, "dan", 2).await;
    let (eve, e) = user_with(&app, "eve", 2).await;
    mutual(&app, &dan, &eve).await;
    let direct = created(&app, &dan, d[0], &[&eve], true).await;
    assert_eq!(act(&app, &eve, direct, "leave").await.status, 204);
    let r = reopen(&app, &dan, direct, d[1]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        adds(&app, direct).await,
        vec![
            (d[0], Some(d[1]), false),
            (e[0], Some(d[1]), false),
            (e[1], Some(d[1]), false)
        ]
    );
    assert_eq!(scalar(&app, &window(direct)).await, 3);
}

#[tokio::test]
async fn mutual_follow_accepted() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cara).await;
    let direct = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(direct.status, 201, "{}", direct.body);
    assert_eq!(state_of(&direct.body, &bob), "accepted");
    assert_eq!(state_of(&direct.body, &ana), "accepted");
    let listed = call(&app, "GET", "/conversations", None, &bob).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(listed.body["items"][0]["my_state"], "accepted");

    // A group follows may_message for each added user: cara follows back, so she is accepted;
    // a user ana follows who does not follow ana is a request.
    let (dan, _) = user_with(&app, "dan", 1).await;
    follow(&app, &ana, &dan).await;
    let r = create(&app, &ana, a[0], &[&bob, &cara, &dan], false).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["admin_user_id"], json!(ana.id.to_string()));
    assert_eq!(state_of(&r.body, &bob), "accepted");
    assert_eq!(state_of(&r.body, &cara), "accepted");
    assert_eq!(state_of(&r.body, &dan), "requested");
}

/// A stranger's first message starts a request: the target is `requested` until they accept,
/// and a block or a new restricted account is refused as a missing user.
#[tokio::test]
async fn stranger_is_request() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let r = create(&app, &ana, a[0], &[&bob], true).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(state_of(&r.body, &bob), "requested");
    assert_eq!(r.body["my_state"], "accepted");
    // The requester's devices are not told they need to be added twice: bob's devices get the
    // pending adds like any member's, which is how the Welcome reaches them.
    assert_eq!(adds(&app, id).await.len(), 1);

    let listed = call(&app, "GET", "/conversations", None, &bob).await;
    assert_eq!(listed.body["items"][0]["my_state"], "requested");
    assert_eq!(get(&app, &bob, id).await.status, 200);
    assert_eq!(act(&app, &bob, id, "accept").await.status, 204);
    assert_eq!(member_state(&app, id, &bob).await, Some(1));
    // Accepting again changes nothing.
    assert_eq!(act(&app, &bob, id, "accept").await.status, 204);
    assert_eq!(member_state(&app, id, &bob).await, Some(1));

    // A block either way is a missing user, and nothing is written.
    let (cara, _) = user_with(&app, "cara", 1).await;
    block(&app, &cara, &ana).await;
    let before = scalar(&app, "SELECT count(*) FROM conversations").await;
    let r = create(&app, &ana, a[0], &[&cara], true).await;
    assert_eq!(r.status, 404, "{}", r.body);
    let unknown = create(&app, &ana, a[0], &[&seed(&app, "ghost").await], true).await;
    assert_eq!(unknown.status, 201, "a real stranger is a request");
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM conversations").await,
        before + 1
    );
    // An account that does not exist answers like a block.
    let missing = post(
        &app,
        &ana,
        "/conversations",
        json!({"device_id": a[0].to_string(), "member_user_ids": ["9"], "group_id": group_id(), "is_direct": true}),
    )
    .await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_eq!(
        missing.body, r.body,
        "a block and a missing user look the same"
    );

    // A restricted or day old sender reaches only a user they follow mutually.
    let (young, y) = user_with(&app, "young", 1).await;
    exec(
        &app,
        &format!(
            "UPDATE users SET created_at = now() WHERE id = {}",
            young.id
        ),
    )
    .await;
    let (dan, _) = user_with(&app, "dan", 1).await;
    assert_eq!(create(&app, &young, y[0], &[&dan], true).await.status, 404);
    mutual(&app, &young, &dan).await;
    assert_eq!(create(&app, &young, y[0], &[&dan], true).await.status, 201);
}

/// A minor is in a group only if they follow every other member, and nobody is added to a
/// group holding a minor who does not follow them (DESIGN 4.10.8).
#[tokio::test]
async fn minor_group_rules() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    let mia = seed_minor(&app, "mia").await;
    let m = active_device(&app, &mia, "mia-0").await;

    // A minor who does not follow the adder cannot be messaged at all.
    let r = create(&app, &ana, a[0], &[&mia, &bob], false).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // She follows ana but not bob: the group would hold a member she does not follow.
    follow(&app, &mia, &ana).await;
    let r = create(&app, &ana, a[0], &[&mia, &bob], false).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "forbidden");
    assert_eq!(scalar(&app, "SELECT count(*) FROM conversations").await, 0);
    follow(&app, &mia, &bob).await;
    let r = create(&app, &ana, a[0], &[&mia, &bob], false).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let group: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(state_of(&r.body, &mia), "requested");

    // Adding an adult to the group needs the minor to follow them.
    assert_eq!(
        add_members(&app, &ana, group, a[0], &[&cara]).await.status,
        403
    );
    assert_eq!(member_state(&app, group, &cara).await, None);
    follow(&app, &mia, &cara).await;
    assert_eq!(
        add_members(&app, &ana, group, a[0], &[&cara]).await.status,
        204
    );

    // The minor as creator follows everyone she invites, or the group is refused.
    let (dan, _) = user_with(&app, "dan", 1).await;
    let r = create(&app, &mia, m, &[&ana, &dan], false).await;
    assert_eq!(r.status, 403, "{}", r.body);
    follow(&app, &mia, &dan).await;
    assert_eq!(
        create(&app, &mia, m, &[&ana, &dan], false).await.status,
        201
    );

    // A direct conversation follows may_message alone: a minor who follows the sender gets a
    // request, one who does not is a missing user.
    let (eve, e) = user_with(&app, "eve", 1).await;
    assert_eq!(create(&app, &eve, e[0], &[&mia], true).await.status, 404);
    follow(&app, &mia, &eve).await;
    assert_eq!(create(&app, &eve, e[0], &[&mia], true).await.status, 201);
}

#[tokio::test]
async fn group_64_max() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let mut others = Vec::new();
    for i in 0..64 {
        others.push(seed(&app, &format!("usr{i}")).await);
    }
    let refs: Vec<&User> = others.iter().collect();
    // 64 invited plus the creator is 65.
    let r = create(&app, &ana, a[0], &refs, false).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(scalar(&app, "SELECT count(*) FROM conversations").await, 0);
    // 63 invited plus the creator is 64, and the 64th fits.
    let r = create(&app, &ana, a[0], &refs[..63], false).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let group: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r.body["members"].as_array().unwrap().len(), 64);
    // Past 64 members, requested ones counted, the add is a conflict and changes nothing.
    let r = add_members(&app, &ana, group, a[0], &[refs[63]]).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    assert_eq!(member_state(&app, group, refs[63]).await, None);
    // A member who left frees a place.
    assert_eq!(act(&app, refs[0], group, "leave").await.status, 204);
    assert_eq!(
        add_members(&app, &ana, group, a[0], &[refs[63]])
            .await
            .status,
        204
    );
}

#[tokio::test]
async fn admin_only_remove() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, c) = user_with(&app, "cara", 2).await;
    let (eve, _) = user_with(&app, "eve", 1).await;
    for u in [&bob, &cara, &eve] {
        mutual(&app, &ana, u).await;
    }
    let group = created(&app, &ana, a[0], &[&bob, &cara], false).await;
    join_device(&app, group, b[0], 2).await;
    join_device(&app, group, c[0], 2).await;
    join_device(&app, group, c[1], 2).await;
    let path = |u: &User| format!("/conversations/{group}/members/{}/remove", u.id);

    // A member who is not the admin is refused; the admin may not remove themselves; a user who
    // is not in the conversation is not found; a stranger to it finds nothing.
    let r = post(&app, &bob, &path(&cara), json!({})).await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.code(), "forbidden");
    assert_eq!(post(&app, &ana, &path(&ana), json!({})).await.status, 422);
    assert_eq!(post(&app, &ana, &path(&eve), json!({})).await.status, 404);
    assert_eq!(post(&app, &eve, &path(&cara), json!({})).await.status, 404);
    assert_eq!(member_state(&app, group, &cara).await, Some(1));
    assert_eq!(removals(&app, group).await, vec![]);

    let r = post(&app, &ana, &path(&cara), json!({})).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(member_state(&app, group, &cara).await, Some(4));
    assert_eq!(removals(&app, group).await, vec![(c[0], 3), (c[1], 3)]);
    // Her pending adds are gone, she no longer sees the conversation, and a second removal of
    // the same member is not found.
    assert!(
        adds(&app, group)
            .await
            .iter()
            .all(|(d, _, _)| *d != c[0] && *d != c[1])
    );
    assert_eq!(get(&app, &cara, group).await.status, 404);
    assert_eq!(post(&app, &ana, &path(&cara), json!({})).await.status, 404);
    // A direct conversation has no admin.
    let direct = created(&app, &ana, a[0], &[&eve], true).await;
    assert_eq!(
        post(
            &app,
            &ana,
            &format!("/conversations/{direct}/members/{}/remove", eve.id),
            json!({})
        )
        .await
        .status,
        422
    );
}

/// When the admin leaves or is purged, the earliest joined member still accepted takes over.
#[tokio::test]
async fn admin_succession() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    let (dan, _) = user_with(&app, "dan", 1).await;
    for u in [&bob, &cara, &dan] {
        mutual(&app, &ana, u).await;
    }
    let group = created(&app, &ana, a[0], &[&bob, &cara, &dan], false).await;
    // Bob joined first but is only a request; cara is the earliest accepted.
    exec(
        &app,
        &format!(
            "UPDATE conversation_members SET joined_at = now() - interval '3 hours', state = 0 \
               WHERE conversation_id = {group} AND user_id = {}; \
             UPDATE conversation_members SET joined_at = now() - interval '2 hours' \
               WHERE conversation_id = {group} AND user_id = {}; \
             UPDATE conversation_members SET joined_at = now() - interval '1 hours' \
               WHERE conversation_id = {group} AND user_id = {}",
            bob.id, cara.id, dan.id
        ),
    )
    .await;
    assert_eq!(act(&app, &ana, group, "leave").await.status, 204);
    let admin = |g: i64| {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT admin_user_id FROM conversations WHERE id = $1",
        )
        .bind(g)
    };
    assert_eq!(
        admin(group).fetch_one(&app.db.owner).await.unwrap(),
        Some(cara.id)
    );
    let view = get(&app, &cara, group).await;
    assert_eq!(view.body["admin_user_id"], json!(cara.id.to_string()));

    // The purge of the admin hands over the same way.
    app.chat.purge_user(cara.id()).await.unwrap();
    assert_eq!(
        admin(group).fetch_one(&app.db.owner).await.unwrap(),
        Some(dan.id)
    );
    // With nobody accepted left the conversation has no admin.
    assert_eq!(act(&app, &dan, group, "leave").await.status, 204);
    assert_eq!(admin(group).fetch_one(&app.db.owner).await.unwrap(), None);
}

/// A declined conversation leaves the decliner's devices as pending removals, and the sender is
/// told nothing: they see a member who left, never one who declined.
#[tokio::test]
async fn decline_creates_pending_removals() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 2).await;
    let id = created(&app, &ana, a[0], &[&bob], true).await;
    join_device(&app, id, b[0], 2).await;
    assert_eq!(
        adds(&app, id).await.len(),
        1,
        "bob's second device is a pending add"
    );

    assert_eq!(act(&app, &bob, id, "decline").await.status, 204);
    assert_eq!(member_state(&app, id, &bob).await, Some(3));
    assert_eq!(removals(&app, id).await, vec![(b[0], 4)]);
    assert_eq!(
        adds(&app, id).await,
        vec![],
        "no add survives for a declined device"
    );
    assert_eq!(get(&app, &bob, id).await.status, 404);
    assert_eq!(
        call(&app, "GET", "/conversations", None, &bob).await.body["items"],
        json!([])
    );
    // Declining again, or accepting after it, finds nothing.
    assert_eq!(act(&app, &bob, id, "decline").await.status, 404);
    assert_eq!(act(&app, &bob, id, "accept").await.status, 404);
    // The sender's view says the member left.
    let view = get(&app, &ana, id).await;
    assert_eq!(state_of(&view.body, &bob), "left");
    assert_eq!(view.body["pending_removals"], json!([b[0].to_string()]));
}

#[tokio::test]
async fn leave_creates_pending_removals() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, b[0], 2).await;
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
    assert_eq!(member_state(&app, group, &bob).await, Some(2));
    assert_eq!(removals(&app, group).await, vec![(b[0], 2)]);
    assert_eq!(act(&app, &bob, group, "leave").await.status, 404);
    let view = get(&app, &ana, group).await;
    assert_eq!(state_of(&view.body, &bob), "left");
}

/// Adding back a member who left, before the removal of their device was committed, marks the
/// new pending add as a re-add: the old leaf is still in the tree.
#[tokio::test]
async fn readd_after_leave_marks_the_add() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    join_device(&app, group, b[0], 2).await;
    assert_eq!(act(&app, &bob, group, "leave").await.status, 204);
    exec(&app, "DELETE FROM pending_device_adds").await;
    let r = add_members(&app, &ana, group, a[0], &[&bob]).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, Some(1));
    assert_eq!(adds(&app, group).await, vec![(b[0], Some(a[0]), true)]);
}

/// The purge of one member leaves a direct conversation to the other under a key that names no
/// user: the conversation id then 8 zero bytes. Its old pair is free, and a new chat between the
/// survivor and another user is a conversation of its own that the old one does not answer for.
#[tokio::test]
async fn a_direct_conversation_survives_a_purge_under_a_key_naming_nobody() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    let (cara, _) = user_with(&app, "cara", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &bob, &cara).await;
    let old = created(&app, &ana, a[0], &[&bob], true).await;
    app.chat.purge_user(ana.id()).await.unwrap();
    let key: Vec<u8> = sqlx::query_scalar("SELECT direct_key FROM conversations WHERE id = $1")
        .bind(old)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    let mut expected = old.to_be_bytes().to_vec();
    expected.extend_from_slice(&[0; 8]);
    assert_eq!(key, expected);
    assert!(
        !key.windows(8).any(|w| w == ana.id.to_be_bytes()),
        "the key still holds ana's id"
    );
    // Bob keeps the conversation; a chat with Cara is another one.
    assert_eq!(get(&app, &bob, old).await.status, 200);
    let fresh = created(&app, &bob, b[0], &[&cara], true).await;
    assert_ne!(fresh, old);
}

/// DECISIONS Revision 66 (amended in part 2): a user pending deletion is hidden at once (PRD R49)
/// from the member lists and briefs other users see, in the list, the detail, the answer of an
/// add (the object a socket is pushed) and a direct conversation, and visible again after a
/// restore. Their devices stay in the groups, so a restore is a plain undo.
#[tokio::test]
async fn a_member_pending_deletion_is_hidden_from_the_others_until_restored() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (dan, d) = user_with(&app, "dan", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &dan).await;
    let group = created(&app, &ana, a[0], &[&bob, &dan], false).await;
    let direct = created(&app, &ana, a[0], &[&dan], true).await;
    join_device(&app, group, d[0], 2).await;
    let ids = |body: &Value| -> Vec<String> {
        body["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["user"]["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let everyone = vec![ana.id.to_string(), bob.id.to_string(), dan.id.to_string()];
    assert_eq!(ids(&get(&app, &bob, group).await.body).len(), 3);

    exec(
        &app,
        &format!(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = {}",
            dan.id
        ),
    )
    .await;
    let hidden = |body: &Value| {
        let text = body.to_string();
        assert!(!text.contains(&dan.id.to_string()), "dan's id in {text}");
        assert!(
            !text.contains(r#""username":"dan""#),
            "dan's brief in {text}"
        );
    };
    // The detail, for another member and for the creator.
    let seen = get(&app, &bob, group).await;
    assert_eq!(seen.status, 200);
    assert_eq!(ids(&seen.body), [ana.id.to_string(), bob.id.to_string()]);
    hidden(&seen.body);
    // The direct conversation shows the viewer alone.
    let seen = get(&app, &ana, direct).await;
    assert_eq!(ids(&seen.body), [ana.id.to_string()]);
    hidden(&seen.body);
    // The list.
    let listed = call(&app, "GET", "/conversations", None, &bob).await;
    assert_eq!(listed.status, 200);
    hidden(&listed.body);
    // The leaf of the pending user is still there: hiding is not a removal.
    assert_eq!(
        scalar(
            &app,
            &format!(
                "SELECT count(*) FROM conversation_devices WHERE device_id = {}",
                d[0]
            )
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&app, "SELECT count(*) FROM pending_removals").await,
        0
    );

    // A reopen by the admin answers with the object that is pushed to the other members'
    // sockets as their `conversation` frame: it holds no more than the list does.
    let reopened = reopen(&app, &ana, group, a[0]).await;
    assert_eq!(reopened.status, 200, "{}", reopened.body);
    hidden(&reopened.body);
    // The restore: visible again.
    exec(
        &app,
        &format!(
            "UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = {}",
            dan.id
        ),
    )
    .await;
    let mut got = ids(&get(&app, &bob, group).await.body);
    got.sort_unstable();
    let mut want = everyone.clone();
    want.sort_unstable();
    assert_eq!(got, want);
    assert_eq!(ids(&get(&app, &ana, direct).await.body).len(), 2);
}

/// A member pending deletion is named by no other field either: not as the admin of a
/// conversation, and not in the pending adds the others' devices list or are told about. The
/// open add of their new device is not made again by the reconcile while they are pending, and
/// comes back after a restore.
#[tokio::test]
async fn a_pending_admin_is_named_in_no_admin_field_and_no_pending_add() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, b) = user_with(&app, "bob", 1).await;
    mutual(&app, &ana, &bob).await;
    let group = created(&app, &ana, a[0], &[&bob], false).await;
    assert_eq!(act(&app, &bob, group, "accept").await.status, 204);
    join_device(&app, group, a[0], 1).await;
    join_device(&app, group, b[0], 2).await;
    app.deliver().await;
    exec(&app, "DELETE FROM pending_device_adds").await;
    let fresh = active_device(&app, &ana, "ana-new").await;
    app.deliver().await;
    assert_eq!(adds(&app, group).await, [(fresh, None, false)]);
    let ana_id = ana.id.to_string();
    let seen = get(&app, &bob, group).await;
    assert_eq!(seen.body["admin_user_id"], ana_id.as_str());
    assert_eq!(
        listed(&app, &bob, b[0])
            .await
            .body
            .to_string()
            .matches(&ana_id)
            .count(),
        1
    );

    exec(
        &app,
        &format!(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = {}",
            ana.id
        ),
    )
    .await;
    let seen = get(&app, &bob, group).await;
    assert!(
        !seen.body.to_string().contains(&ana_id),
        "ana is the admin field of {}",
        seen.body
    );
    let list = listed(&app, &bob, b[0]).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        !list.body.to_string().contains(&ana_id),
        "ana's add is listed: {}",
        list.body
    );
    exec(&app, "DELETE FROM pending_device_adds").await;
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app, group).await, [], "the reconcile made an add");

    exec(
        &app,
        &format!(
            "UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = {}",
            ana.id
        ),
    )
    .await;
    app.run_job("chat.reconcile").await;
    assert_eq!(adds(&app, group).await, [(fresh, None, false)]);
    let seen = get(&app, &bob, group).await;
    assert_eq!(seen.body["admin_user_id"], ana_id.as_str());
    assert_eq!(
        listed(&app, &bob, b[0])
            .await
            .body
            .to_string()
            .matches(&ana_id)
            .count(),
        1
    );
}

/// `GET /devices/{device}/pending-adds` as the user's session bound to that device.
async fn listed(app: &App, who: &User, device: i64) -> Resp {
    let session = session_for(app, who, device);
    call(
        app,
        "GET",
        &format!("/devices/{device}/pending-adds"),
        None,
        &session,
    )
    .await
}

/// A membership write by a request that passed the session layer before the deletion request
/// committed changes nothing: accepting, leaving and removing a member read the actor's state
/// under the actor's row lock.
#[tokio::test]
async fn a_membership_write_in_flight_when_the_account_goes_pending_changes_nothing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let reset = |u: &User| {
        format!(
            "UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = {}",
            u.id
        )
    };
    let (ana, a) = user_with(&app, "ana", 1).await;
    let (bob, _) = user_with(&app, "bob", 1).await;
    let (cyd, _) = user_with(&app, "cyd", 1).await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cyd).await;
    let group = created(&app, &ana, a[0], &[&bob, &cyd], false).await;
    assert_eq!(act(&app, &cyd, group, "accept").await.status, 204);
    // Bob is still requested: he accepts while he goes pending.
    let before = member_state(&app, group, &bob).await;
    let r = asked_while_going_pending(&app, &bob, act(&app, &bob, group, "accept")).await;
    assert_eq!(r.status, 404, "accept: {}", r.body);
    assert_eq!(member_state(&app, group, &bob).await, before);
    exec(&app, &reset(&bob)).await;
    // Cyd, an accepted member, leaves while she goes pending.
    let before = member_state(&app, group, &cyd).await;
    let r = asked_while_going_pending(&app, &cyd, act(&app, &cyd, group, "leave")).await;
    assert_eq!(r.status, 404, "leave: {}", r.body);
    assert_eq!(member_state(&app, group, &cyd).await, before);
    exec(&app, &reset(&cyd)).await;
    // The admin removes Cyd while the admin goes pending.
    let r = asked_while_going_pending(&app, &ana, remove(&app, &ana, group, &cyd)).await;
    assert_eq!(r.status, 404, "remove: {}", r.body);
    assert_eq!(member_state(&app, group, &cyd).await, before);
}
