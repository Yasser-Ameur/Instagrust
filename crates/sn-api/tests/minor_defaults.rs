#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! `minor_defaults` (THREAT-MODEL section 9): a 16 or 17 year old is private, has their activity
//! hidden, is refused the ranked modes, cannot be reached by a request from a user they do not
//! follow, and cannot be put in a group with a member they do not follow. Every case goes through
//! the mounted routes, from sign up.

mod common;
mod hard;

use common::*;
use hard::*;
use serde_json::{Value, json};

async fn me(env: &Env, p: &Person) -> Value {
    let resp = call(env.app(), "GET", "/api/v1/me", Some(&p.sid), None).await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    resp.json()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minor_starts_private_with_activity_hidden_and_the_plain_modes() {
    let Some(env) = Env::new("minor_defaults").await else {
        return;
    };
    let kid = person_born(env.app(), "kid", &minor_month()).await;
    let adult = person(env.app(), "adult").await;

    let kid_me = me(&env, &kid).await;
    assert_eq!(kid_me["is_minor"], true, "{kid_me}");
    let settings = &kid_me["settings"];
    assert_eq!(settings["is_private"], true, "{kid_me}");
    assert_eq!(settings["show_activity"], false, "{kid_me}");
    assert_eq!(settings["feed_mode_default"], "chronological", "{kid_me}");
    assert_eq!(settings["reels_mode_default"], "popular", "{kid_me}");
    assert_eq!(kid_me["user"]["is_private"], true, "{kid_me}");

    // An adult starts the other way round.
    let adult_me = me(&env, &adult).await;
    let settings = &adult_me["settings"];
    assert_eq!(adult_me["is_minor"], false);
    assert_eq!(settings["is_private"], false, "{adult_me}");
    assert_eq!(settings["show_activity"], true, "{adult_me}");
    assert_eq!(settings["feed_mode_default"], "ranked", "{adult_me}");
    assert_eq!(settings["reels_mode_default"], "ranked", "{adult_me}");

    // Private: a request to follow waits, and a stranger sees neither the lists nor the posts.
    let follow = call(
        env.app(),
        "PUT",
        &format!("/api/v1/users/{}/follow", kid.id),
        Some(&adult.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(follow.status, 200, "{}", follow.text());
    assert_eq!(follow.json()["following"], "requested");
    for tail in ["followers", "following", "stories", "posts?kind=grid"] {
        let resp = call(
            env.app(),
            "GET",
            &format!("/api/v1/users/{}/{tail}", kid.id),
            Some(&adult.sid),
            None,
        )
        .await;
        assert_eq!(resp.status, 404, "{tail}: {}", resp.text());
    }
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minor_is_refused_the_ranked_modes() {
    let Some(env) = Env::new("minor_ranked").await else {
        return;
    };
    let app = env.app();
    let kid = person_born(app, "kid", &minor_month()).await;
    let adult = person(app, "adult").await;
    // Changing a setting to ranked.
    for (field, value) in [
        ("feed_mode_default", "ranked"),
        ("reels_mode_default", "ranked"),
    ] {
        let resp = call(
            app,
            "PATCH",
            "/api/v1/me",
            Some(&kid.sid),
            Some(json!({"settings": {field: value}})),
        )
        .await;
        assert_eq!(resp.status, 422, "{field}: {}", resp.text());
    }
    // Asking for a ranked page.
    for path in [
        "/api/v1/feed/home?mode=ranked",
        "/api/v1/feed/reels?mode=ranked",
    ] {
        let resp = call(app, "GET", path, Some(&kid.sid), None).await;
        assert_eq!(resp.status, 422, "{path}: {}", resp.text());
    }
    // The plain modes work, and are what a request without a mode gets.
    for path in [
        "/api/v1/feed/home?mode=chronological",
        "/api/v1/feed/reels?mode=popular",
        "/api/v1/feed/home",
        "/api/v1/feed/reels",
    ] {
        let resp = call(app, "GET", path, Some(&kid.sid), None).await;
        assert_eq!(resp.status, 200, "{path}: {}", resp.text());
    }
    let page = call(app, "GET", "/api/v1/feed/home", Some(&kid.sid), None).await;
    assert_eq!(page.json()["mode"], "chronological");
    // The same asks are fine for an adult, so the refusal is the minor rule.
    let resp = call(
        app,
        "GET",
        "/api/v1/feed/home?mode=ranked",
        Some(&adult.sid),
        None,
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    env.finish().await;
}

/// A minor can be messaged only by users they follow: the key package claim and the conversation
/// create answer 404 for everyone else, and open once the minor follows the sender.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minor_is_unreachable_by_users_they_do_not_follow() {
    let Some(env) = Env::new("minor_reach").await else {
        return;
    };
    let app = env.app();
    let kid = person_born(app, "kid", &minor_month()).await;
    let kid_device = device(app, &kid, "phone").await;
    stock(app, &kid, &kid_device).await;
    let ada = person(app, "ada").await;
    let ada_device = device(app, &ada, "laptop").await;
    // Ada has followed the kid; the kid has not followed Ada. Following the kid does not help.
    env.follow(&ada, &kid).await;
    env.age_account(&ada).await;
    let claim = |sid: String| async move {
        call(
            app,
            "POST",
            &format!("/api/v1/users/{}/key-packages/claim", kid.id),
            Some(&sid),
            Some(json!({})),
        )
        .await
    };
    let denied = claim(ada.sid.clone()).await;
    assert_eq!(denied.status, 404, "{}", denied.text());
    let (ada_sid, ada_dev) = (ada_device.sid.clone(), ada_device.id);
    let create = |group: u8| {
        let sid = ada_sid.clone();
        async move {
            call(
                app,
                "POST",
                "/api/v1/conversations",
                Some(&sid),
                Some(json!({
                    "device_id": ada_dev.to_string(),
                    "member_user_ids": [kid.id.to_string()],
                    "group_id": b64(&[group; 16]),
                    "is_direct": true,
                })),
            )
            .await
        }
    };
    let denied_create = create(1).await;
    assert_eq!(denied_create.status, 404, "{}", denied_create.text());
    assert_eq!(
        env.scalar("SELECT count(*) FROM conversations").await,
        0,
        "a refused conversation leaves no row"
    );
    // The kid follows Ada: now Ada may reach them.
    env.follow(&kid, &ada).await;
    let opened = claim(ada.sid.clone()).await;
    assert_eq!(opened.status, 200, "{}", opened.text());
    let created = create(2).await;
    assert_eq!(created.status, 201, "{}", created.text());
    env.finish().await;
}

/// A minor can be in a group only with members they follow, whether they are in the group from
/// the start, or a member is added later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minor_cannot_be_grouped_with_a_member_they_do_not_follow() {
    let Some(env) = Env::new("minor_group").await else {
        return;
    };
    let app = env.app();
    let kid = person_born(app, "kid", &minor_month()).await;
    let ada = person(app, "ada").await;
    let ada_device = device(app, &ada, "laptop").await;
    let bea = person(app, "bea").await;
    let cy = person(app, "cyd").await;
    for p in [&kid, &ada, &bea, &cy] {
        env.age_account(p).await;
    }
    // Ada and Bea follow each other, and the kid follows Ada only.
    env.follow(&ada, &bea).await;
    env.follow(&bea, &ada).await;
    env.follow(&kid, &ada).await;
    env.follow(&ada, &kid).await;
    let group = |members: Vec<i64>, id: u8| {
        let (sid, device) = (ada_device.sid.clone(), ada_device.id);
        async move {
            call(
                app,
                "POST",
                "/api/v1/conversations",
                Some(&sid),
                Some(json!({
                    "device_id": device.to_string(),
                    "member_user_ids": members.iter().map(ToString::to_string).collect::<Vec<_>>(),
                    "group_id": b64(&[id; 16]),
                    "is_direct": false,
                })),
            )
            .await
        }
    };
    // Kid and Bea in one group: the kid does not follow Bea.
    let refused = group(vec![kid.id, bea.id], 1).await;
    assert_eq!(refused.status, 403, "{}", refused.text());
    assert_eq!(env.scalar("SELECT count(*) FROM conversations").await, 0);
    // Once the kid follows Bea, it is allowed.
    env.follow(&kid, &bea).await;
    let allowed = group(vec![kid.id, bea.id], 2).await;
    assert_eq!(allowed.status, 201, "{}", allowed.text());
    let conversation = allowed.json()["id"].as_str().unwrap().to_owned();
    // Adding Cy, whom the kid does not follow, to a group that holds the kid is refused.
    let add = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/members"),
        Some(&ada_device.sid),
        Some(json!({
            "device_id": ada_device.id.to_string(),
            "user_ids": [cy.id.to_string()],
        })),
    )
    .await;
    assert_eq!(add.status, 403, "{}", add.text());
    let members: i64 = env
        .scalar(&format!(
            "SELECT count(*) FROM conversation_members WHERE conversation_id = {conversation}"
        ))
        .await;
    assert_eq!(members, 3, "the refused add wrote no member row");
    // A group the kid starts with someone they do not follow is refused too.
    let kid_device = device(app, &kid, "phone").await;
    let by_kid = call(
        app,
        "POST",
        "/api/v1/conversations",
        Some(&kid_device.sid),
        Some(json!({
            "device_id": kid_device.id.to_string(),
            "member_user_ids": [cy.id.to_string(), ada.id.to_string()],
            "group_id": b64(&[3u8; 16]),
            "is_direct": false,
        })),
    )
    .await;
    assert_eq!(by_kid.status, 403, "{}", by_kid.text());
    env.finish().await;
}
