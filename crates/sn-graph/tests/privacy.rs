#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! Private accounts and follow requests, blocks, mutes, follower removal, the abuse limits, the
//! unread count, and the purge and export of a user's graph rows.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{Value, json};
use sn_core::{EngagementKind, Id, SocialEvent};
use sn_graph::{MessagePermission, NewNotification, NotificationKind};

fn hidden_changed(evs: &[SocialEvent]) -> Vec<i64> {
    let mut v: Vec<i64> = evs
        .iter()
        .filter_map(|e| match e {
            SocialEvent::HiddenChanged { user_id } => Some(user_id.as_i64()),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

/// (user, dense id) of every `HiddenLifted`.
fn hidden_lifted(evs: &[SocialEvent]) -> Vec<(i64, u32)> {
    evs.iter()
        .filter_map(|e| match e {
            SocialEvent::HiddenLifted {
                user_id,
                user_dense,
            } => Some((user_id.as_i64(), *user_dense)),
            _ => None,
        })
        .collect()
}

/// (follower, followee) of every `Unfollowed`, sorted.
fn unfollowed(evs: &[SocialEvent]) -> Vec<(i64, i64)> {
    let mut v: Vec<(i64, i64)> = evs
        .iter()
        .filter_map(|e| match e {
            SocialEvent::Unfollowed {
                follower_id,
                followee_id,
                ..
            } => Some((follower_id.as_i64(), followee_id.as_i64())),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

async fn count(app: &App, sql: &str) -> i64 {
    scalar_i64(app, sql).await
}

async fn follows(app: &App, a: &User, b: &User) -> bool {
    count(
        app,
        &format!(
            "SELECT count(*) FROM follows WHERE follower_id = {} AND followee_id = {}",
            a.id, b.id
        ),
    )
    .await
        == 1
}

async fn requested(app: &App, a: &User, b: &User) -> bool {
    count(
        app,
        &format!(
            "SELECT count(*) FROM follow_requests WHERE requester_id = {} AND target_id = {}",
            a.id, b.id
        ),
    )
    .await
        == 1
}

async fn notifications_of(app: &App, user: &User, actor: &User, kind: NotificationKind) -> i64 {
    count(
        app,
        &format!(
            "SELECT count(*) FROM notifications WHERE user_id = {} AND actor_id = {} AND kind = {}",
            user.id, actor.id, kind as i16
        ),
    )
    .await
}

async fn notify(app: &App, user: &User, actor: &User, kind: NotificationKind, post: Option<i64>) {
    let mut tx = app.db.app.begin().await.unwrap();
    app.graph
        .notify(
            &mut tx,
            NewNotification {
                user_id: user.id(),
                kind,
                actor_id: Some(actor.id()),
                post_id: post.map(Id::from_i64),
                comment_id: None,
                statement_id: None,
                report_id: None,
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn dense(app: &App, user: &User) -> u32 {
    let d: i32 = sqlx::query_scalar("SELECT dense_id FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    u32::try_from(d).unwrap()
}

async fn hidden(app: &App, viewer: &User) -> HashSet<i64> {
    app.graph
        .hidden_set(viewer.id())
        .await
        .unwrap()
        .iter()
        .map(|v| i64::try_from(v).unwrap())
        .collect()
}

async fn put(app: &App, path: &str, who: &User) -> Resp {
    call(&app.router, "PUT", path, who).await
}

async fn post(app: &App, path: &str, who: &User) -> Resp {
    call(&app.router, "POST", path, who).await
}

async fn delete(app: &App, path: &str, who: &User) -> Resp {
    call(&app.router, "DELETE", path, who).await
}

async fn block(app: &App, who: &User, target: &User) -> Resp {
    put(app, &format!("/api/v1/me/blocks/{}", target.id), who).await
}

async fn unblock(app: &App, who: &User, target: &User) -> Resp {
    delete(app, &format!("/api/v1/me/blocks/{}", target.id), who).await
}

async fn mute(app: &App, who: &User, target: &User) -> Resp {
    put(app, &format!("/api/v1/me/mutes/{}", target.id), who).await
}

async fn unmute(app: &App, who: &User, target: &User) -> Resp {
    delete(app, &format!("/api/v1/me/mutes/{}", target.id), who).await
}

async fn approve(app: &App, who: &User, requester: &User) -> Resp {
    post(
        app,
        &format!("/api/v1/me/follow-requests/{}/approve", requester.id),
        who,
    )
    .await
}

async fn deny(app: &App, who: &User, requester: &User) -> Resp {
    delete(
        app,
        &format!("/api/v1/me/follow-requests/{}", requester.id),
        who,
    )
    .await
}

async fn unread(app: &App, who: &User) -> Resp {
    get(app, "/api/v1/notifications/unread-count", who).await
}

fn private() -> Opts {
    Opts {
        private: true,
        ..Opts::default()
    }
}

fn aged(hours: i32) -> Opts {
    Opts {
        age_hours: hours,
        ..Opts::default()
    }
}

// The privacy tests.

/// Following a private user who is not followed yet creates a follow request and answers
/// `requested`; the target is told once, sees the request, and nothing about follows changes.
#[tokio::test]
async fn private_follow_creates_request() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let p = seed_with(&app, "privy", private()).await;
    let before = served_followers(&app.graph, p.id).await;
    let mut rx = app.bus.subscribe();

    let r = follow(&app, &a, &p).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, json!({"following": "requested"}));
    assert!(requested(&app, &a, &p).await);
    assert!(!follows(&app, &a, &p).await);
    assert_eq!(counters(&app, p.id).await, (0, 0, 0));
    assert_eq!(counters(&app, a.id).await, (0, 0, 0));
    assert_eq!(
        notifications_of(&app, &p, &a, NotificationKind::FollowRequest).await,
        1
    );
    // Asking again changes nothing and answers the same.
    let r = follow(&app, &a, &p).await;
    assert_eq!(r.body, json!({"following": "requested"}));
    assert_eq!(
        notifications_of(&app, &p, &a, NotificationKind::FollowRequest).await,
        1
    );
    assert!(
        drain(&mut rx)
            .iter()
            .all(|e| !matches!(e, SocialEvent::Followed { .. })),
        "a request is no follow"
    );
    assert_eq!(served_followers(&app.graph, p.id).await, before);

    let r = get(&app, "/api/v1/users/by-username/privy", &a).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["relationship"]["following"], "requested");
    assert_eq!(r.body["can_view_posts"], false);
    let r = get(&app, "/api/v1/me/follow-requests", &p).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["ana"]);
    assert!(r.body["next_cursor"].is_null());
    // The requester's own list holds nothing: requests are seen by their target only.
    assert!(
        get(&app, "/api/v1/me/follow-requests", &a)
            .await
            .names()
            .is_empty()
    );
    let r = get(&app, &format!("/api/v1/users/{}/followers", p.id), &a).await;
    assert_eq!(r.status, 404, "a request does not open the lists");

    // Unfollowing withdraws the request.
    assert_eq!(unfollow(&app, &a, &p).await.status, 204);
    assert!(!requested(&app, &a, &p).await);
    assert!(
        get(&app, "/api/v1/me/follow-requests", &p)
            .await
            .names()
            .is_empty()
    );

    // A request to a user who has since turned public becomes a follow and the request goes.
    assert_eq!(follow(&app, &a, &p).await.body["following"], "requested");
    exec(
        &app,
        &format!("UPDATE users SET is_private = false WHERE id = {}", p.id),
    )
    .await;
    let r = follow(&app, &a, &p).await;
    assert_eq!(r.body, json!({"following": "following"}));
    assert!(follows(&app, &a, &p).await);
    assert!(!requested(&app, &a, &p).await);
}

/// The target approves a request: the follow exists, both counters move, the requester is told,
/// the feed hears `Followed`, the cached bitmap gains the follower, and the request is gone.
/// Denying removes a request and writes no follow.
#[tokio::test]
async fn approve_request() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let p = seed_with(&app, "privy", private()).await;
    assert_eq!(follow(&app, &a, &p).await.body["following"], "requested");
    assert_eq!(follow(&app, &b, &p).await.body["following"], "requested");
    let r = get(&app, "/api/v1/me/follow-requests?limit=1", &p).await;
    assert_eq!(r.names().len(), 1);
    let cursor = r.body["next_cursor"].as_str().unwrap().to_owned();
    let r2 = get(
        &app,
        &format!("/api/v1/me/follow-requests?limit=1&cursor={cursor}"),
        &p,
    )
    .await;
    assert_eq!(r2.status, 200, "{}", r2.body);
    let mut both = r.names();
    both.extend(r2.names());
    both.sort();
    assert_eq!(both, vec!["ana", "bea"]);
    assert_eq!(
        get(&app, "/api/v1/me/follow-requests?cursor=nonsense", &p)
            .await
            .status,
        400
    );

    assert!(served_followers(&app.graph, p.id).await.is_empty());
    let mut rx = app.bus.subscribe();
    let r = approve(&app, &p, &a).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert!(follows(&app, &a, &p).await);
    assert!(!requested(&app, &a, &p).await);
    assert_eq!(counters(&app, p.id).await.1, 1);
    assert_eq!(counters(&app, a.id).await.2, 1);
    assert_eq!(
        notifications_of(&app, &a, &p, NotificationKind::FollowApproved).await,
        1
    );
    let evs = drain(&mut rx);
    assert!(
        evs.iter().any(
            |e| matches!(e, SocialEvent::Followed { follower_id, followee_id, .. }
            if *follower_id == a.id() && *followee_id == p.id())
        ),
        "{evs:?}"
    );
    assert!(
        evs.iter().any(|e| matches!(e, SocialEvent::Engaged {
            viewer_id, post_id: None, author_id, kind: EngagementKind::Follow, ..
        } if *viewer_id == a.id() && *author_id == p.id())),
        "an approval is a follow to the event log, as a direct follow is: {evs:?}"
    );
    assert_eq!(
        served_followers(&app.graph, p.id).await,
        table_followers(&app.db.owner, p.id).await
    );
    assert_eq!(
        served_followers(&app.graph, p.id).await,
        vec![dense(&app, &a).await]
    );
    let r = get(&app, "/api/v1/users/by-username/privy", &a).await;
    assert_eq!(r.body["relationship"]["following"], "following");
    assert_eq!(r.body["can_view_posts"], true);
    assert_eq!(follow(&app, &a, &p).await.body["following"], "following");

    // No request left: 404, the answer for a missing user.
    let r = approve(&app, &p, &a).await;
    assert_eq!((r.status, r.code()), (404, "not_found"));
    let r = post(&app, "/api/v1/me/follow-requests/42/approve", &p).await;
    assert_eq!((r.status, r.code()), (404, "not_found"));

    // Deny: the request goes, nothing else moves; again is still 204.
    assert_eq!(deny(&app, &p, &b).await.status, 204);
    assert!(!requested(&app, &b, &p).await);
    assert!(!follows(&app, &b, &p).await);
    assert_eq!(counters(&app, p.id).await.1, 1);
    assert_eq!(deny(&app, &p, &b).await.status, 204);
    assert_eq!(
        delete(&app, "/api/v1/me/follow-requests/x", &p)
            .await
            .status,
        204
    );

    // A requester who is suspended meanwhile cannot be approved.
    let c = seed(&app, "cid").await;
    assert_eq!(follow(&app, &c, &p).await.body["following"], "requested");
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", c.id),
    )
    .await;
    assert_eq!(approve(&app, &p, &c).await.status, 404);
    assert!(!follows(&app, &c, &p).await);
}

/// A block deletes follows both ways and requests both ways, the blocked user's notifications to
/// the blocker, keeps every counter and cached bitmap right, invalidates both hidden sets after
/// its commit and tells the feed. Unblocking restores no follow.
#[tokio::test]
async fn block_removes_follows_both_ways() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let c = seed(&app, "cid").await;
    let pa = seed_with(&app, "privya", private()).await;
    let pb = seed_with(&app, "privyb", private()).await;
    assert_eq!(follow(&app, &a, &b).await.status, 200);
    assert_eq!(follow(&app, &b, &a).await.status, 200);
    assert_eq!(follow(&app, &c, &a).await.status, 200);
    assert_eq!(follow(&app, &c, &b).await.status, 200);
    // Requests both ways between two private users.
    assert_eq!(follow(&app, &pa, &pb).await.body["following"], "requested");
    assert_eq!(follow(&app, &pb, &pa).await.body["following"], "requested");
    notify(&app, &a, &b, NotificationKind::Like, Some(77)).await;
    notify(&app, &b, &a, NotificationKind::Like, Some(78)).await;
    assert_eq!(
        notifications_of(&app, &a, &b, NotificationKind::Follow).await,
        1
    );
    // Caches loaded before the block.
    assert_eq!(served_followers(&app.graph, a.id).await.len(), 2);
    assert_eq!(served_followers(&app.graph, b.id).await.len(), 2);
    assert!(hidden(&app, &a).await.is_empty());
    assert!(hidden(&app, &b).await.is_empty());

    let mut rx = app.bus.subscribe();
    let r = block(&app, &a, &b).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert!(!follows(&app, &a, &b).await);
    assert!(!follows(&app, &b, &a).await);
    assert!(follows(&app, &c, &a).await && follows(&app, &c, &b).await);
    assert_eq!(counters(&app, a.id).await, (0, 1, 0));
    assert_eq!(counters(&app, b.id).await, (0, 1, 0));
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM notifications WHERE user_id = {} AND actor_id = {}",
                a.id, b.id
            )
        )
        .await,
        0,
        "the blocked user's notifications to the blocker go"
    );
    let evs = drain(&mut rx);
    assert_eq!(hidden_changed(&evs), {
        let mut v = vec![a.id, b.id];
        v.sort_unstable();
        v
    });
    assert_eq!(unfollowed(&evs), {
        let mut v = vec![(a.id, b.id), (b.id, a.id)];
        v.sort_unstable();
        v
    });
    for u in [&a, &b] {
        assert_eq!(
            served_followers(&app.graph, u.id).await,
            table_followers(&app.db.owner, u.id).await
        );
    }
    assert_eq!(
        counter(&app.metrics, "sn_graph_bitmap_rebuilds_total"),
        2,
        "the cached bitmaps were updated in place"
    );
    assert_eq!(hidden(&app, &a).await, HashSet::from([b.id]));
    assert_eq!(hidden(&app, &b).await, HashSet::from([a.id]));
    assert!(follow(&app, &a, &b).await.status == 404);
    assert!(follow(&app, &b, &a).await.status == 404);

    // A second block changes nothing and says nothing.
    assert_eq!(block(&app, &a, &b).await.status, 204);
    assert!(drain(&mut rx).is_empty());
    let r = get(&app, "/api/v1/me/blocks", &a).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["bea"]);
    assert!(get(&app, "/api/v1/me/blocks", &b).await.names().is_empty());

    // Requests both ways go with a block.
    assert_eq!(block(&app, &pb, &pa).await.status, 204);
    assert!(!requested(&app, &pa, &pb).await && !requested(&app, &pb, &pa).await);

    // Unblocking: both hidden sets change, no follow comes back, following again works.
    drain(&mut rx);
    assert_eq!(unblock(&app, &a, &b).await.status, 204);
    let evs = drain(&mut rx);
    assert_eq!(hidden_changed(&evs).len(), 2);
    assert!(
        hidden_lifted(&evs).is_empty(),
        "an unblock restores no follow, so no post comes back"
    );
    assert!(unfollowed(&evs).is_empty());
    assert!(hidden(&app, &a).await.is_empty());
    assert!(hidden(&app, &b).await.is_empty());
    assert!(!follows(&app, &a, &b).await && !follows(&app, &b, &a).await);
    assert_eq!(follow(&app, &b, &a).await.status, 200);
    assert_eq!(unblock(&app, &a, &b).await.status, 204);
    assert!(
        drain(&mut rx)
            .iter()
            .all(|e| !matches!(e, SocialEvent::HiddenChanged { .. }))
    );

    // Self, unknown, malformed and suspended targets.
    let r = block(&app, &a, &a).await;
    assert_eq!((r.status, r.code()), (422, "validation_failed"));
    let r = put(&app, "/api/v1/me/blocks/42", &a).await;
    assert_eq!((r.status, r.code()), (404, "not_found"));
    assert_eq!(put(&app, "/api/v1/me/blocks/x", &a).await.status, 404);
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", c.id),
    )
    .await;
    assert_eq!(block(&app, &a, &c).await.status, 404);
    assert_eq!(unblock(&app, &a, &c).await.status, 204);
}

/// Between a blocker and a blocked user every read and write of this crate answers as for a
/// missing user, in both directions, with the same body; what each made before is hidden from
/// the other's inbox and its count.
#[tokio::test]
async fn blocked_sees_404_everywhere() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "blockr").await;
    let b = seed(&app, "blockd").await;
    let fan = seed(&app, "fanzz").await;
    for f in [&fan, &b] {
        follow(&app, f, &a).await;
    }
    follow(&app, &a, &b).await;
    notify(&app, &b, &a, NotificationKind::Like, Some(5)).await;
    notify(&app, &a, &fan, NotificationKind::Like, Some(6)).await;
    // The like and the follow of the blocker.
    assert_eq!(unread(&app, &b).await.body, json!({"count": 2}));
    let missing = get(&app, "/api/v1/users/by-username/nobodyhere", &b).await;
    assert_eq!(missing.status, 404);
    let missing_follow = put_follow(&app.router, &b, 42).await;

    assert_eq!(block(&app, &a, &b).await.status, 204);
    for (viewer, other) in [(&a, &b), (&b, &a)] {
        let r = get(
            &app,
            &format!("/api/v1/users/by-username/{}", other.name),
            viewer,
        )
        .await;
        assert_eq!((r.status, &r.body), (404, &missing.body), "profile");
        for list in ["followers", "following"] {
            let r = get(&app, &format!("/api/v1/users/{}/{list}", other.id), viewer).await;
            assert_eq!((r.status, &r.body), (404, &missing.body), "{list}");
        }
        let r = follow(&app, viewer, other).await;
        assert_eq!((r.status, &r.body), (404, &missing_follow.body), "follow");
        let r = mute(&app, viewer, other).await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "mute");
        let r = get(
            &app,
            &format!("/api/v1/search/users?q={}", &other.name[..5]),
            viewer,
        )
        .await;
        assert!(!r.names().contains(&other.name), "search");
        let r = get(&app, "/api/v1/suggestions/popular-users", viewer).await;
        assert!(!r.names().contains(&other.name), "suggestions");
        assert!(
            app.graph
                .visible_authors(Some(viewer.id()), &[other.id()])
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            app.graph
                .may_message(viewer.id(), other.id())
                .await
                .unwrap(),
            MessagePermission::Denied
        );
        assert!(
            get(&app, "/api/v1/me/mutes", viewer)
                .await
                .names()
                .is_empty()
        );
    }
    // The blocked user cannot block back: that would tell a blocker apart from a missing user.
    let r = block(&app, &b, &a).await;
    assert_eq!(
        (r.status, &r.body),
        (404, &missing_body_of_block(&app, &b).await)
    );
    // The blocker's notification to the blocked user is out of the inbox and its count.
    let r = get(&app, "/api/v1/notifications", &b).await;
    assert!(r.body["items"].as_array().unwrap().is_empty(), "{}", r.body);
    assert_eq!(unread(&app, &b).await.body, json!({"count": 0}));
    // The fan still sees the blocker.
    let r = get(&app, "/api/v1/users/by-username/blockr", &fan).await;
    assert_eq!(r.status, 200);
}

async fn missing_body_of_block(app: &App, who: &User) -> Value {
    put(app, "/api/v1/me/blocks/42", who).await.body
}

/// A mute hides the muted user's posts from the muter's feeds through the hidden set and changes
/// nothing else: profile, lists, search, notifications, follows and message permission stay.
#[tokio::test]
async fn mute_only_hides_from_feeds() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    let a = seed(&app, "author").await;
    follow(&app, &v, &a).await;
    follow(&app, &a, &v).await;
    notify(&app, &v, &a, NotificationKind::Like, Some(9)).await;
    let before_profile = get(&app, "/api/v1/users/by-username/author", &v).await;
    assert!(hidden(&app, &v).await.is_empty());
    let mut rx = app.bus.subscribe();

    let r = mute(&app, &v, &a).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let evs = drain(&mut rx);
    assert_eq!(hidden_changed(&evs), vec![v.id]);
    assert!(hidden_lifted(&evs).is_empty(), "a mute brings no post back");
    assert_eq!(hidden(&app, &v).await, HashSet::from([a.id]));
    assert!(hidden(&app, &a).await.is_empty(), "a mute is one way");
    let r = get(&app, "/api/v1/users/by-username/author", &v).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body["relationship"]["muting"], true);
    assert_eq!(r.body["user"], before_profile.body["user"]);
    assert_eq!(
        r.body["follower_count"],
        before_profile.body["follower_count"]
    );
    assert_eq!(
        get(&app, &format!("/api/v1/users/{}/followers", a.id), &v)
            .await
            .names(),
        vec!["viewer"]
    );
    assert!(
        get(&app, "/api/v1/search/users?q=auth", &v)
            .await
            .names()
            .contains(&"author".to_owned())
    );
    // The follow and the like of the muted user.
    assert_eq!(
        get(&app, "/api/v1/notifications", &v).await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(follows(&app, &v, &a).await && follows(&app, &a, &v).await);
    assert_eq!(
        app.graph
            .visible_authors(Some(v.id()), &[a.id()])
            .await
            .unwrap(),
        HashSet::from([a.id()])
    );
    assert_eq!(
        app.graph.may_message(v.id(), a.id()).await.unwrap(),
        MessagePermission::Accepted
    );
    let r = get(&app, "/api/v1/me/mutes", &v).await;
    assert_eq!(r.names(), vec!["author"]);
    // Muting again is quiet.
    assert_eq!(mute(&app, &v, &a).await.status, 204);
    assert!(hidden_changed(&drain(&mut rx)).is_empty());

    assert_eq!(unmute(&app, &v, &a).await.status, 204);
    let evs = drain(&mut rx);
    assert_eq!(hidden_changed(&evs), vec![v.id]);
    let dense = count(
        &app,
        &format!("SELECT dense_id::bigint FROM users WHERE id = {}", v.id),
    )
    .await;
    assert_eq!(
        hidden_lifted(&evs),
        vec![(v.id, u32::try_from(dense).unwrap())],
        "an unmute lifts the viewer's hidden set, with the dense id"
    );
    assert!(hidden(&app, &v).await.is_empty());
    assert!(get(&app, "/api/v1/me/mutes", &v).await.names().is_empty());
    assert_eq!(unmute(&app, &v, &a).await.status, 204);
    assert!(hidden_changed(&drain(&mut rx)).is_empty());

    let r = mute(&app, &v, &v).await;
    assert_eq!((r.status, r.code()), (422, "validation_failed"));
    assert_eq!(put(&app, "/api/v1/me/mutes/42", &v).await.status, 404);
}

/// A user younger than 24 hours follows under `follow_new_user` (50 an hour, burst 15) instead
/// of `follow` (100 an hour, burst 30), at the boundary of 24 hours.
#[tokio::test]
async fn new_user_follow_half_rate() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules());
    let target = seed(&app, "target").await;
    for (name, hours, burst, retry) in [
        ("fresh", 1, 15, "72"),
        ("almostday", 23, 15, "72"),
        ("pastaday", 25, 30, "36"),
    ] {
        let u = seed_with(&app, name, aged(hours)).await;
        for i in 0..burst {
            let r = follow(&app, &u, &target).await;
            assert_eq!(r.status, 200, "{name} follow {i}: {}", r.body);
        }
        let r = follow(&app, &u, &target).await;
        assert_eq!(r.status, 429, "{name}: {}", r.body);
        assert_eq!(r.code(), "rate_limited");
        assert_eq!(
            r.headers.get("retry-after").unwrap().to_str().unwrap(),
            retry,
            "{name}"
        );
    }
    assert_eq!(
        counter(
            &app.metrics,
            "sn_rate_limited_total{action=\"follow_new_user\"}"
        ),
        2
    );
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"follow\"}"),
        1
    );
}

/// A user younger than 24 hours may message only mutual followers: every other pair is Denied.
#[tokio::test]
async fn new_user_no_message_requests() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let other = seed(&app, "other").await;
    let friend = seed(&app, "friend").await;
    for (name, hours, want) in [
        ("fresh", 1, MessagePermission::Denied),
        ("almostday", 23, MessagePermission::Denied),
        ("pastaday", 25, MessagePermission::Request),
    ] {
        let u = seed_with(&app, name, aged(hours)).await;
        assert_eq!(
            app.graph.may_message(u.id(), other.id()).await.unwrap(),
            want,
            "{name}"
        );
        follow(&app, &u, &friend).await;
        follow(&app, &friend, &u).await;
        assert_eq!(
            app.graph.may_message(u.id(), friend.id()).await.unwrap(),
            MessagePermission::Accepted,
            "{name} and a mutual follower"
        );
        // The other way round the fresh user is only the recipient.
        assert_eq!(
            app.graph.may_message(other.id(), u.id()).await.unwrap(),
            MessagePermission::Request
        );
    }
}

/// At most 7,500 followees and pending outgoing requests together, and at most 1,000 pending
/// outgoing requests: past either a follow answers 409 with the limit named, and changes
/// nothing. Two follows racing at the boundary admit exactly one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn max_followees() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    // 8,000 public users to follow, and 1,000 private ones to ask.
    bulk_users(&app, 1_000_000, 8_000, "pub").await;
    bulk_users(&app, 2_000_000, 1_001, "prv").await;
    exec(
        &app,
        "UPDATE users SET is_private = true WHERE id BETWEEN 2000000 AND 2001000",
    )
    .await;
    let target = |id: i64| User {
        id,
        sid: String::new(),
        name: String::new(),
    };

    // Followees.
    let u = seed(&app, "follower").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {}, g FROM generate_series(1000000, 1007498) g",
            u.id
        ),
    )
    .await;
    let r = follow(&app, &u, &target(1_007_499)).await;
    assert_eq!(r.status, 200, "the 7,500th: {}", r.body);
    let r = follow(&app, &u, &target(1_007_500)).await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "{}", r.body);
    assert_eq!(r.body["error"]["extra"], json!({"limit": "followees"}));
    assert!(!follows(&app, &u, &target(1_007_500)).await);
    let r = follow(&app, &u, &target(2_000_000)).await;
    assert_eq!(r.body["error"]["extra"], json!({"limit": "followees"}));
    assert!(!requested(&app, &u, &target(2_000_000)).await);
    // A follow that exists already still answers `following`.
    assert_eq!(follow(&app, &u, &target(1_000_000)).await.status, 200);
    assert_eq!(unfollow(&app, &u, &target(1_000_000)).await.status, 204);
    assert_eq!(follow(&app, &u, &target(1_007_500)).await.status, 200);

    // Requests.
    let w = seed(&app, "asker").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follow_requests (requester_id, target_id) \
             SELECT {}, g FROM generate_series(2000000, 2000998) g",
            w.id
        ),
    )
    .await;
    let r = follow(&app, &w, &target(2_000_999)).await;
    assert_eq!(r.body, json!({"following": "requested"}), "the 1,000th");
    let r = follow(&app, &w, &target(2_001_000)).await;
    assert_eq!((r.status, r.code()), (409, "conflict"));
    assert_eq!(
        r.body["error"]["extra"],
        json!({"limit": "follow_requests"})
    );
    // Asking again for a pending request still answers `requested`.
    assert_eq!(
        follow(&app, &w, &target(2_000_000)).await.body["following"],
        "requested"
    );
    // A public follow is not held back by the requests alone.
    assert_eq!(follow(&app, &w, &target(1_000_000)).await.status, 200);

    // Followees and requests count together.
    let z = seed(&app, "mixed").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {0}, g FROM generate_series(1000000, 1006999) g; \
             INSERT INTO follow_requests (requester_id, target_id) \
             SELECT {0}, g FROM generate_series(2000000, 2000498) g",
            z.id
        ),
    )
    .await;
    assert_eq!(follow(&app, &z, &target(1_007_000)).await.status, 200);
    let r = follow(&app, &z, &target(2_000_499)).await;
    assert_eq!(r.body["error"]["extra"], json!({"limit": "followees"}));

    // Two follows at once at the boundary: one wins.
    let y = seed(&app, "racer").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {}, g FROM generate_series(1000000, 1007498) g",
            y.id
        ),
    )
    .await;
    let mut tasks = Vec::new();
    for t in [1_007_600, 1_007_601, 1_007_602, 1_007_603] {
        let (router, yy) = (app.router.clone(), y.clone());
        tasks.push(tokio::spawn(async move {
            put_follow(&router, &yy, t).await.status
        }));
    }
    let mut statuses = Vec::new();
    for t in tasks {
        statuses.push(t.await.unwrap());
    }
    statuses.sort_unstable();
    assert_eq!(statuses, vec![200, 409, 409, 409]);
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM follows WHERE follower_id = {}", y.id)
        )
        .await,
        7_500
    );
}

/// `purge_user` removes every graph row of the user in one transaction (follows both ways,
/// requests both ways, blocks and mutes either way, the notifications to and by the user, the
/// counter row), keeps everyone else's counters and caches right, leaves the users row to
/// sn-accounts, and a second run changes nothing.
#[tokio::test]
async fn purge_user_idempotent() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let x = seed(&app, "purged").await;
    let a = seed(&app, "followee").await;
    let b = seed(&app, "follower").await;
    let p = seed_with(&app, "privtarget", private()).await;
    let q = seed(&app, "asker").await;
    let c = seed(&app, "blockedby").await;
    let d = seed(&app, "blocking").await;
    let e = seed(&app, "mutedby").await;
    let f = seed(&app, "muting").await;
    let bystander = seed(&app, "bystander").await;
    follow(&app, &x, &a).await;
    follow(&app, &bystander, &a).await;
    follow(&app, &b, &x).await;
    exec(
        &app,
        &format!("UPDATE users SET is_private = true WHERE id = {}", x.id),
    )
    .await;
    follow(&app, &x, &p).await;
    follow(&app, &q, &x).await;
    block(&app, &x, &c).await;
    block(&app, &d, &x).await;
    mute(&app, &x, &e).await;
    mute(&app, &f, &x).await;
    notify(&app, &x, &bystander, NotificationKind::Like, Some(1)).await;
    notify(&app, &bystander, &x, NotificationKind::Comment, Some(2)).await;
    notify(&app, &bystander, &a, NotificationKind::Like, Some(3)).await;
    assert_eq!(counters(&app, a.id).await.1, 2);
    assert_eq!(counters(&app, b.id).await.2, 1);
    // Caches loaded before the purge.
    assert_eq!(served_followers(&app.graph, a.id).await.len(), 2);
    assert_eq!(served_followers(&app.graph, x.id).await.len(), 1);
    for u in [&x, &d, &f, &c, &e] {
        hidden(&app, u).await;
    }
    let mut rx = app.bus.subscribe();

    app.graph.purge_user(x.id()).await.unwrap();
    let rows = |table: &str, cols: &[&str]| {
        let cond: Vec<String> = cols.iter().map(|c| format!("{c} = {}", x.id)).collect();
        format!("SELECT count(*) FROM {table} WHERE {}", cond.join(" OR "))
    };
    for (table, cols) in [
        ("follows", &["follower_id", "followee_id"][..]),
        ("follow_requests", &["requester_id", "target_id"][..]),
        ("blocks", &["blocker_id", "blocked_id"][..]),
        ("mutes", &["muter_id", "muted_id"][..]),
        ("notifications", &["user_id", "actor_id"][..]),
        ("user_counters", &["user_id"][..]),
    ] {
        assert_eq!(count(&app, &rows(table, cols)).await, 0, "{table}");
    }
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM users WHERE id = {}", x.id)
        )
        .await,
        1,
        "the users row is sn-accounts' to delete"
    );
    assert_eq!(counters(&app, a.id).await.1, 1);
    assert_eq!(counters(&app, b.id).await.2, 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM notifications").await,
        2,
        "the bystander's follow of the followee and its like stay"
    );
    assert_eq!(
        served_followers(&app.graph, a.id).await,
        table_followers(&app.db.owner, a.id).await
    );
    assert!(served_followers(&app.graph, x.id).await.is_empty());
    assert!(!hidden(&app, &d).await.contains(&x.id));
    assert!(!hidden(&app, &f).await.contains(&x.id));
    assert!(hidden(&app, &x).await.is_empty());
    let evs = drain(&mut rx);
    assert_eq!(unfollowed(&evs), vec![(x.id, a.id)]);

    let snapshot = count(&app, "SELECT count(*) FROM follows").await;
    app.graph.purge_user(x.id()).await.unwrap();
    assert_eq!(count(&app, "SELECT count(*) FROM follows").await, snapshot);
    assert!(drain(&mut rx).is_empty());
    app.graph.purge_user(Id::from_i64(42)).await.unwrap();
}

// Tests of this revision beyond the list.

/// A user removes a follower: the follow and both counters go, the bitmap is updated, the feed
/// hears `Unfollowed`; removing someone who does not follow answers 204 too. A request from
/// that user stays: declining it is its own route.
#[tokio::test]
async fn remove_follower() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    follow(&app, &b, &a).await;
    assert_eq!(served_followers(&app.graph, a.id).await.len(), 1);
    let mut rx = app.bus.subscribe();
    let r = delete(&app, &format!("/api/v1/me/followers/{}", b.id), &a).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert!(!follows(&app, &b, &a).await);
    assert_eq!(counters(&app, a.id).await, (0, 0, 0));
    assert_eq!(counters(&app, b.id).await, (0, 0, 0));
    assert_eq!(unfollowed(&drain(&mut rx)), vec![(b.id, a.id)]);
    assert!(served_followers(&app.graph, a.id).await.is_empty());
    assert_eq!(counter(&app.metrics, "sn_graph_bitmap_rebuilds_total"), 1);
    assert_eq!(
        delete(&app, &format!("/api/v1/me/followers/{}", b.id), &a)
            .await
            .status,
        204
    );
    assert!(drain(&mut rx).is_empty());
    assert_eq!(delete(&app, "/api/v1/me/followers/x", &a).await.status, 204);

    let p = seed_with(&app, "privy", private()).await;
    follow(&app, &b, &p).await;
    assert!(requested(&app, &b, &p).await);
    let r = delete(&app, &format!("/api/v1/me/followers/{}", b.id), &p).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert!(
        requested(&app, &b, &p).await,
        "removing a follower leaves that user's request waiting"
    );
}

/// The unread count is capped at 100 and counts only what the inbox shows.
#[tokio::test]
async fn unread_count_capped_and_hides_what_the_inbox_hides() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "inbox").await;
    let a = seed(&app, "actor").await;
    let gone = seed(&app, "goneactor").await;
    assert_eq!(unread(&app, &u).await.body, json!({"count": 0}));
    for post in 1..=105 {
        notify(&app, &u, &a, NotificationKind::Comment, Some(post)).await;
    }
    assert_eq!(unread(&app, &u).await.body, json!({"count": 100}));
    let newest: i64 = scalar_i64(
        &app,
        &format!("SELECT max(id) FROM notifications WHERE user_id = {}", u.id),
    )
    .await;
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!({"up_to_id": newest.to_string()})),
            Some(&u.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 204);
    assert_eq!(unread(&app, &u).await.body, json!({"count": 0}));
    notify(&app, &u, &gone, NotificationKind::Like, Some(7)).await;
    notify(&app, &u, &a, NotificationKind::Like, Some(8)).await;
    assert_eq!(unread(&app, &u).await.body, json!({"count": 2}));
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", gone.id),
    )
    .await;
    assert_eq!(unread(&app, &u).await.body, json!({"count": 1}));
    let r = send(
        &app.router,
        request("GET", "/api/v1/notifications/unread-count", None, None),
    )
    .await;
    assert_eq!(r.status, 401);
}

/// The lists of blocks and mutes page by user id, and a muted user who is then in a block with
/// the muter leaves the mute list.
#[tokio::test]
async fn block_and_mute_lists_page() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "owner").await;
    let mut others = Vec::new();
    for i in 0..5 {
        let o = seed(&app, &format!("other{i}")).await;
        assert_eq!(block(&app, &u, &o).await.status, 204);
        others.push(o);
    }
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            Some(c) => format!("/api/v1/me/blocks?limit=2&cursor={c}"),
            None => "/api/v1/me/blocks?limit=2".to_owned(),
        };
        let r = get(&app, &path, &u).await;
        assert_eq!(r.status, 200, "{}", r.body);
        seen.extend(r.names());
        match r.body["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    let mut want: Vec<(i64, String)> = others.iter().map(|o| (o.id, o.name.clone())).collect();
    want.sort();
    assert_eq!(seen, want.into_iter().map(|w| w.1).collect::<Vec<_>>());

    let m = seed(&app, "mutedone").await;
    assert_eq!(mute(&app, &u, &m).await.status, 204);
    assert_eq!(
        get(&app, "/api/v1/me/mutes", &u).await.names(),
        vec!["mutedone"]
    );
    assert_eq!(block(&app, &m, &u).await.status, 204);
    assert!(get(&app, "/api/v1/me/mutes", &u).await.names().is_empty());
    assert_eq!(
        get(&app, "/api/v1/me/mutes?cursor=bad", &u).await.status,
        400
    );
}

/// A hidden set load that read before a block and stores after it never caches the old set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hidden_set_load_racing_a_block_is_never_cached_stale() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph.set_seam(Some(hold_at(
        "hidden_loaded",
        reached.clone(),
        release.clone(),
    )));
    let (graph, aid) = (app.graph.clone(), a.id());
    let load = tokio::spawn(async move { graph.hidden_set(aid).await.unwrap() });
    reached.notified().await;
    app.graph.set_seam(None);
    assert_eq!(block(&app, &b, &a).await.status, 204);
    release.notify_one();
    assert!(
        load.await.unwrap().is_empty(),
        "the load read before the block"
    );
    assert_eq!(hidden(&app, &a).await, HashSet::from([b.id]));
}

/// The export holds the user's own graph rows and nothing another user made about them: no block
/// or mute of the user by others, and no notification the inbox hides.
#[tokio::test]
async fn export_user_shape() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let x = seed(&app, "exporter").await;
    let a = seed(&app, "followee").await;
    let b = seed(&app, "fan").await;
    let p = seed_with(&app, "privtarget", private()).await;
    let blocked = seed(&app, "blockedone").await;
    let blocker = seed(&app, "blockerone").await;
    let muted = seed(&app, "mutedone").await;
    let muter = seed(&app, "muterone").await;
    follow(&app, &x, &a).await;
    follow(&app, &b, &x).await;
    follow(&app, &x, &p).await;
    block(&app, &x, &blocked).await;
    mute(&app, &x, &muted).await;
    mute(&app, &muter, &x).await;
    notify(&app, &x, &b, NotificationKind::Like, Some(11)).await;
    notify(&app, &x, &blocker, NotificationKind::Like, Some(12)).await;
    block(&app, &blocker, &x).await;
    let ex = app.graph.export_user(x.id()).await.unwrap();
    let ids = |key: &str| -> Vec<String> {
        ex[key]
            .as_array()
            .unwrap_or_else(|| panic!("{key} missing: {ex}"))
            .iter()
            .map(|v| v["user_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids("following"), vec![a.id.to_string()]);
    assert_eq!(ids("followers"), vec![b.id.to_string()]);
    assert_eq!(ids("follow_requests_sent"), vec![p.id.to_string()]);
    assert!(ids("follow_requests_received").is_empty());
    assert_eq!(ids("blocks"), vec![blocked.id.to_string()]);
    assert_eq!(ids("mutes"), vec![muted.id.to_string()]);
    // The fan's follow and like; the blocker's like is hidden as in the inbox.
    let notes = ex["notifications"].as_array().unwrap();
    let kinds: Vec<&str> = notes.iter().map(|n| n["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["follow", "like"], "{ex}");
    let fan = b.id.to_string();
    assert!(notes.iter().all(|n| n["actor_id"] == fan.as_str()));
    assert_eq!(ex["counts"]["following_count"], 1);
    assert_eq!(ex["counts"]["follower_count"], 1);
    let text = ex.to_string();
    for other in [&blocker, &muter] {
        assert!(
            !text.contains(&other.id.to_string()),
            "{} in the export: {text}",
            other.name
        );
    }
    // An unknown user exports empty lists.
    let empty = app.graph.export_user(Id::from_i64(42)).await.unwrap();
    assert_eq!(empty["following"], json!([]));
}

/// Holds an approval of `requester` by `target` after its checks, runs `meanwhile`, then lets it
/// finish; answers the approval's status.
async fn approve_held<F, Fut>(app: &App, target: &User, requester: &User, meanwhile: F) -> u16
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph.set_seam(Some(hold_at(
        "approve_checked",
        reached.clone(),
        release.clone(),
    )));
    let (router, t, r) = (app.router.clone(), target.clone(), requester.clone());
    let held = tokio::spawn(async move {
        call(
            &router,
            "POST",
            &format!("/api/v1/me/follow-requests/{}/approve", r.id),
            &t,
        )
        .await
        .status
    });
    reached.notified().await;
    meanwhile().await;
    app.graph.set_seam(None);
    release.notify_one();
    held.await.unwrap()
}

/// A request withdrawn before the approval, or while it runs, is never approved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawn_request_is_never_approved() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    assert_eq!(unfollow(&app, &r, &p).await.status, 204);
    assert_eq!(approve(&app, &p, &r).await.status, 404);
    assert!(!follows(&app, &r, &p).await);

    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    let status = approve_held(&app, &p, &r, || async {
        assert_eq!(unfollow(&app, &r, &p).await.status, 204);
    })
    .await;
    assert_eq!(status, 404);
    assert!(
        !follows(&app, &r, &p).await,
        "a withdrawn request became a follow"
    );
    assert_eq!(counters(&app, p.id).await.1, 0);
}

/// A deny that lands while an approval of the same request runs leaves no follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deny_racing_approve_leaves_no_follow() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    let status = approve_held(&app, &p, &r, || async {
        assert_eq!(deny(&app, &p, &r).await.status, 204);
    })
    .await;
    assert_eq!(status, 404);
    assert!(
        !follows(&app, &r, &p).await,
        "a denied request became a follow"
    );
}

/// An interleaving: at 7,499 followees and one request, an approval checks the
/// request, the requester withdraws it and follows someone else (7,500), then the approval
/// writes. It must answer 404 and leave 7,500 followees.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_racing_withdraw_and_follow_stays_under_the_cap() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    bulk_users(&app, 1_000_000, 7_500, "pub").await;
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {}, g FROM generate_series(1000000, 1007498) g",
            r.id
        ),
    )
    .await;
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    let status = approve_held(&app, &p, &r, || async {
        assert_eq!(unfollow(&app, &r, &p).await.status, 204);
        assert_eq!(put_follow(&app.router, &r, 1_007_499).await.status, 200);
    })
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM follows WHERE follower_id = {}", r.id)
        )
        .await,
        7_500
    );
}

/// A requester at the cap whose pending target turned public follows it: the request becomes
/// the follow, which leaves the sum of followees and requests where it was.
#[tokio::test]
async fn request_converts_at_the_cap() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    bulk_users(&app, 1_000_000, 7_499, "pub").await;
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
             SELECT {}, g FROM generate_series(1000000, 1007498) g",
            r.id
        ),
    )
    .await;
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    exec(
        &app,
        &format!("UPDATE users SET is_private = false WHERE id = {}", p.id),
    )
    .await;
    let resp = follow(&app, &r, &p).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(resp.body, json!({"following": "following"}));
    assert!(follows(&app, &r, &p).await && !requested(&app, &r, &p).await);
}

/// Marking notifications read locks them in ascending id order, the order of a block and the
/// purge. A transaction that locks the lower of two notifications, then the higher, while a
/// mark read of both waits, must not deadlock with it. The higher id is inserted first, so a
/// plan in table order or in the index's descending order would reach it first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mark_read_locks_in_ascending_order() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "inbox").await;
    let a = seed(&app, "actora").await;
    let b = seed(&app, "actorb").await;
    exec(
        &app,
        &format!(
            "INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
             VALUES (2000, {0}, 1, {1}, 1); \
             INSERT INTO notifications (id, user_id, kind, actor_id, post_id) \
             VALUES (1000, {0}, 1, {2}, 2)",
            u.id, b.id, a.id
        ),
    )
    .await;
    let before = deadlocks(&app).await;
    let mut tx = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM notifications WHERE id = 1000 FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let (router, uu) = (app.router.clone(), u.clone());
    let mark = tokio::spawn(async move {
        send(
            &router,
            request(
                "POST",
                "/api/v1/notifications/read",
                Some(&json!({"up_to_id": "5000"})),
                Some(&uu.sid),
            ),
        )
        .await
        .status
    });
    // Wait until the mark read waits on a row lock in this test's database.
    let name = app.db.name.clone();
    let mut waited = false;
    for _ in 0..200 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE NOT l.granted AND a.datname = $1",
        )
        .bind(&name)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if n > 0 {
            waited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        waited,
        "the mark read never waited: finished {}",
        mark.is_finished()
    );
    let second = sqlx::query("SELECT 1 FROM notifications WHERE id = 2000 FOR UPDATE")
        .execute(&mut *tx)
        .await;
    assert!(second.is_ok(), "{second:?}");
    tx.commit().await.unwrap();
    assert_eq!(mark.await.unwrap(), 204);
    assert_eq!(
        count(&app, "SELECT count(*) FROM notifications WHERE NOT read").await,
        0
    );
    assert_eq!(deadlocks(&app).await, before);
}

/// Every seam point a write reaches, in order.
fn record_seams(points: Arc<std::sync::Mutex<Vec<&'static str>>>) -> sn_graph::Seam {
    Arc::new(move |p| {
        points.lock().unwrap().push(p);
        Box::pin(async { false })
    })
}

/// A block and a mute of a missing user and of a user who blocks the caller take one path: the
/// same unlocked read, then 404, with no guard, transaction or lock, so the answer and the work
/// behind it are the same (review finding H3: the blocked-by path locked both users rows and
/// ran a second statement).
#[tokio::test]
async fn refused_targets_take_one_path() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    assert_eq!(block(&app, &b, &a).await.status, 204);
    let missing = User {
        id: b.id + 1_000_000,
        sid: b.sid.clone(),
        name: "nobody".to_owned(),
    };
    for route in ["blocks", "mutes"] {
        let mut paths = Vec::new();
        for target in [&b, &missing] {
            let points = Arc::new(std::sync::Mutex::new(Vec::new()));
            app.graph.set_seam(Some(record_seams(points.clone())));
            let r = put(&app, &format!("/api/v1/me/{route}/{}", target.id), &a).await;
            app.graph.set_seam(None);
            assert_eq!(r.status, 404, "{route} {}: {}", target.name, r.body);
            paths.push(points.lock().unwrap().clone());
        }
        assert_eq!(paths[0], vec!["target_refused"], "{route}");
        assert_eq!(paths[0], paths[1], "{route}");
    }
}

/// A block, an unblock, a mute and an unmute spend the `block` rule (burst 60), apart from the
/// `follow` rule: after 30 follows spend the follow budget a block still answers 204. A target
/// who blocks the caller, a missing id and an unparsable id spend alike, one each.
#[tokio::test]
async fn blocks_and_mutes_rate_limited() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let c = seed(&app, "cyd").await;
    assert_eq!(block(&app, &c, &a).await.status, 204);
    for i in 0..30 {
        let r = follow(&app, &a, &b).await;
        assert_eq!(r.status, 200, "follow {i}: {}", r.body);
    }
    assert_eq!(
        follow(&app, &a, &b).await.status,
        429,
        "the follow budget is spent"
    );
    for (i, (method, route)) in [
        ("PUT", "blocks"),
        ("DELETE", "blocks"),
        ("PUT", "mutes"),
        ("DELETE", "mutes"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = call(
            &app.router,
            method,
            &format!("/api/v1/me/{route}/{}", b.id),
            &a,
        )
        .await;
        assert_eq!(
            r.status, 204,
            "{method} {route} after 30 follows ({i}): {}",
            r.body
        );
    }
    let targets = [
        c.id.to_string(),
        (b.id + 1_000_000).to_string(),
        "x".to_owned(),
    ];
    // 56 more refusals, a third of each kind, then the 61st request of each kind is refused.
    for i in 0..56 {
        let r = put(&app, &format!("/api/v1/me/blocks/{}", targets[i % 3]), &a).await;
        assert_eq!(r.status, 404, "refusal {i}: {}", r.body);
    }
    for t in &targets {
        let r = put(&app, &format!("/api/v1/me/blocks/{t}"), &a).await;
        assert_eq!(r.status, 429, "{t}");
        assert!(r.headers.get("retry-after").is_some());
    }
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"block\"}"),
        3
    );
}

/// The time of a block refused for a missing target and for one that blocks the caller, 1,000
/// of each interleaved, in process. Run by hand: `cargo test -p sn-graph --test privacy
/// measure_refused_blocks -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, run by hand"]
async fn measure_refused_blocks() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    assert_eq!(block(&app, &b, &a).await.status, 204);
    let missing = format!("/api/v1/me/blocks/{}", b.id + 1_000_000);
    let blocker = format!("/api/v1/me/blocks/{}", b.id);
    let (mut gone, mut blocked) = (Vec::new(), Vec::new());
    for i in 0..1_200 {
        for (path, out) in [(&missing, &mut gone), (&blocker, &mut blocked)] {
            let started = std::time::Instant::now();
            assert_eq!(put(&app, path, &a).await.status, 404);
            if i >= 200 {
                out.push(started.elapsed());
            }
        }
    }
    let mid = |v: &mut Vec<Duration>| {
        v.sort_unstable();
        (v[v.len() / 2], v[v.len() * 99 / 100])
    };
    println!(
        "refused block, p50 and p99: missing {:?}, blocked by the target {:?}",
        mid(&mut gone),
        mid(&mut blocked)
    );
}

/// Waits until a statement in this test's database waits on a lock; false after 2 s.
async fn someone_waits(app: &App) -> bool {
    for _ in 0..200 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE NOT l.granted AND a.datname = $1",
        )
        .bind(&app.db.name)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if n > 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Runs `method path` as `who` while the write held at `point` waits, then releases it; the
/// held write's status and the other call's status.
async fn race_held(
    app: &App,
    point: &'static str,
    held: (&User, &'static str, String),
    then: (&User, &'static str, String),
) -> (u16, u16) {
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph
        .set_seam(Some(hold_at(point, reached.clone(), release.clone())));
    let (router, who, method, path) = (app.router.clone(), held.0.clone(), held.1, held.2);
    let first = tokio::spawn(async move { call(&router, method, &path, &who).await.status });
    reached.notified().await;
    app.graph.set_seam(None);
    let (router, who, method, path) = (app.router.clone(), then.0.clone(), then.1, then.2);
    let second = tokio::spawn(async move { call(&router, method, &path, &who).await.status });
    assert!(
        someone_waits(app).await,
        "the second write did not wait for the first"
    );
    release.notify_one();
    (first.await.unwrap(), second.await.unwrap())
}

/// A withdrawal serialises with an approval on the requester's lock 7008, in both orders. An
/// approval that consumed the request first commits its follow, and the withdrawal waiting
/// behind it removes that follow (counters and `Unfollowed`); a withdrawal first leaves the
/// approval nothing to consume (404). Either way the requester who withdrew follows nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawal_racing_approval_leaves_no_follow() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    let approve_path = format!("/api/v1/me/follow-requests/{}/approve", r.id);
    let withdraw_path = format!("/api/v1/users/{}/follow", p.id);

    // The approval first: held after it consumed the request, before its commit.
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    let mut rx = app.bus.subscribe();
    let (approved, withdrawn) = race_held(
        &app,
        "approve_consumed",
        (&p, "POST", approve_path.clone()),
        (&r, "DELETE", withdraw_path.clone()),
    )
    .await;
    assert_eq!((approved, withdrawn), (204, 204));
    assert!(
        !follows(&app, &r, &p).await,
        "the requester who withdrew follows"
    );
    assert!(!requested(&app, &r, &p).await);
    assert_eq!(counters(&app, p.id).await.1, 0);
    assert_eq!(counters(&app, r.id).await.2, 0);
    assert_eq!(unfollowed(&drain(&mut rx)), vec![(r.id, p.id)]);

    // The withdrawal first: held after it took the lock, before its delete.
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    let (withdrawn, approved) = race_held(
        &app,
        "unfollow_cap_locked",
        (&r, "DELETE", withdraw_path),
        (&p, "POST", approve_path),
    )
    .await;
    assert_eq!((withdrawn, approved), (204, 404));
    assert!(!follows(&app, &r, &p).await && !requested(&app, &r, &p).await);
}

/// A follow and a request of one pair never coexist. A follow call that read neither before an
/// approval committed rereads the follow under lock 7008 and answers as an already following
/// call does: 200 `following`, no request row, no event, no counter change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn follow_racing_approval_answers_following() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let r = seed(&app, "requester").await;
    let p = seed_with(&app, "privy", private()).await;
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph
        .set_seam(Some(hold_at("target", reached.clone(), release.clone())));
    let (router, rr, pid) = (app.router.clone(), r.clone(), p.id);
    let held = tokio::spawn(async move { put_follow(&router, &rr, pid).await });
    reached.notified().await;
    app.graph.set_seam(None);
    // Meanwhile another follow call asks and the target approves.
    assert_eq!(follow(&app, &r, &p).await.body["following"], "requested");
    assert_eq!(approve(&app, &p, &r).await.status, 204);
    let before = (counters(&app, r.id).await, counters(&app, p.id).await);
    let mut rx = app.bus.subscribe();
    release.notify_one();
    let resp = held.await.unwrap();
    let again = follow(&app, &r, &p).await;
    assert_eq!(
        (resp.status, &resp.body),
        (again.status, &again.body),
        "the raced call answers as an already following call"
    );
    assert_eq!(resp.body["following"], "following");
    assert!(follows(&app, &r, &p).await);
    assert!(
        !requested(&app, &r, &p).await,
        "a request beside the follow"
    );
    assert!(drain(&mut rx).is_empty());
    assert_eq!(
        (counters(&app, r.id).await, counters(&app, p.id).await),
        before
    );
}

/// Holds `user`'s row as a deletion request does, runs `ask` against it, and marks the row
/// pending deletion under the hold, so the request meets the row only after the state changed.
async fn asked_while_going_pending<T>(
    app: &App,
    user: &User,
    ask: impl std::future::Future<Output = T>,
) -> T {
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let flip = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sqlx::query(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = $1",
        )
        .bind(user.id)
        .execute(&mut *holder)
        .await
        .unwrap();
        holder.commit().await.unwrap();
    };
    let (out, ()) = tokio::join!(ask, flip);
    out
}

/// A follow, an approval, a block or a mute by a request that passed the session layer before
/// the deletion request committed writes nothing: the actor's state is read under the lock on
/// the actor's row.
#[tokio::test]
async fn a_graph_write_in_flight_when_the_account_goes_pending_writes_nothing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let pat = seed_with(&app, "pat", private()).await;
    let cyd = seed(&app, "cyd").await;
    let reset =
        |u: i64| format!("UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = {u}");

    let r = asked_while_going_pending(&app, &ana, follow(&app, &ana, &bob)).await;
    assert_eq!(r.status, 404, "follow: {}", r.body);
    assert!(
        !follows(&app, &ana, &bob).await,
        "a pending account followed"
    );
    exec(&app, &reset(ana.id)).await;
    let r = asked_while_going_pending(&app, &ana, follow(&app, &ana, &pat)).await;
    assert_eq!(r.status, 404, "request: {}", r.body);
    assert!(
        !requested(&app, &ana, &pat).await,
        "a pending account asked"
    );
    exec(&app, &reset(ana.id)).await;

    let r = asked_while_going_pending(&app, &ana, block(&app, &ana, &bob)).await;
    assert_eq!(r.status, 404, "block: {}", r.body);
    exec(&app, &reset(ana.id)).await;
    let r = asked_while_going_pending(&app, &ana, mute(&app, &ana, &bob)).await;
    assert_eq!(r.status, 404, "mute: {}", r.body);
    let blocks = count(
        &app,
        &format!(
            "SELECT (SELECT count(*) FROM blocks WHERE blocker_id = {a}) \
                  + (SELECT count(*) FROM mutes WHERE muter_id = {a})",
            a = ana.id
        ),
    )
    .await;
    assert_eq!(blocks, 0, "a pending account blocked or muted");
    exec(&app, &reset(ana.id)).await;

    // The private account approves a request while it goes pending.
    assert_eq!(follow(&app, &cyd, &pat).await.status, 200);
    assert!(requested(&app, &cyd, &pat).await);
    let r = asked_while_going_pending(&app, &pat, approve(&app, &pat, &cyd)).await;
    assert_eq!(r.status, 404, "approve: {}", r.body);
    assert!(
        !follows(&app, &cyd, &pat).await,
        "a pending account approved"
    );
}
