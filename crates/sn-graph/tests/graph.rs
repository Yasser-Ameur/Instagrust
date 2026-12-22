#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

mod common;

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use sn_core::{EngagementKind, Id, SocialEvent};
use sn_graph::{MessagePermission, NewNotification, NotificationKind};

fn ids(users: &[&User]) -> Vec<Id> {
    users.iter().map(|u| u.id()).collect()
}

fn set(users: &[&User]) -> HashSet<Id> {
    users.iter().map(|u| u.id()).collect()
}

async fn follows_row(app: &App, a: &User, b: &User) -> bool {
    scalar_i64(
        app,
        &format!(
            "SELECT count(*) FROM follows WHERE follower_id = {} AND followee_id = {}",
            a.id, b.id
        ),
    )
    .await
        == 1
}

async fn notification_count(app: &App, user: &User) -> i64 {
    scalar_i64(
        app,
        &format!(
            "SELECT count(*) FROM notifications WHERE user_id = {}",
            user.id
        ),
    )
    .await
}

// The graph tests.

#[tokio::test]
async fn follow_unfollow() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;

    let r = follow(&app, &a, &b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, json!({"following": "following"}));
    assert!(follows_row(&app, &a, &b).await);
    // Following again changes nothing and answers the same.
    let r = follow(&app, &a, &b).await;
    assert_eq!(r.body, json!({"following": "following"}));
    assert_eq!(counters(&app, b.id).await.1, 1);

    let r = get(&app, &format!("/api/v1/users/{}/followers", b.id), &a).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["ana"]);
    assert!(r.body["next_cursor"].is_null());
    let r = get(&app, &format!("/api/v1/users/{}/following", a.id), &b).await;
    assert_eq!(r.names(), vec!["bea"]);
    assert_eq!(app.graph.followee_ids(a.id()).await.unwrap(), vec![b.id()]);

    let r = unfollow(&app, &a, &b).await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert!(!follows_row(&app, &a, &b).await);
    assert_eq!(counters(&app, b.id).await, (0, 0, 0));
    assert_eq!(counters(&app, a.id).await, (0, 0, 0));
    let r = get(&app, &format!("/api/v1/users/{}/followers", b.id), &a).await;
    assert!(r.names().is_empty());
    // Unfollowing someone not followed, or an unknown id, is still 204.
    assert_eq!(unfollow(&app, &a, &b).await.status, 204);
    assert_eq!(delete_follow(&app.router, &a, 42).await.status, 204);
    assert_eq!(delete_follow(&app.router, &a, -1).await.status, 204);
}

#[tokio::test]
async fn follow_self_422() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let r = follow(&app, &a, &a).await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM follows").await, 0);
    // Without a session the route answers 401 before anything else.
    let r = send(
        &app.router,
        request(
            "PUT",
            &format!("/api/v1/users/{}/follow", a.id),
            Some(&json!({})),
            None,
        ),
    )
    .await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn follow_notification() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    follow(&app, &a, &b).await;

    let r = get(&app, "/api/v1/notifications", &b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", r.body);
    assert_eq!(items[0]["kind"], "follow");
    assert_eq!(items[0]["actor"]["username"], "ana");
    assert_eq!(items[0]["read"], false);
    assert!(items[0]["post_id"].is_null());
    assert!(items[0]["created_at"].as_str().unwrap().ends_with('Z'));
    // The follower is told nothing.
    assert!(
        get(&app, "/api/v1/notifications", &a).await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Follow, unfollow and follow again do not notify twice.
    for _ in 0..5 {
        unfollow(&app, &a, &b).await;
        follow(&app, &a, &b).await;
    }
    assert_eq!(notification_count(&app, &b).await, 1);

    // Marking read up to the newest id.
    let id = items[0]["id"].as_str().unwrap().to_owned();
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!({"up_to_id": id})),
            Some(&b.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let r = get(&app, "/api/v1/notifications", &b).await;
    assert_eq!(r.body["items"][0]["read"], true);
}

#[tokio::test]
async fn profile_counts() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "Bea.B").await;
    let c = seed(&app, "cid").await;
    follow(&app, &a, &b).await;
    follow(&app, &c, &b).await;
    follow(&app, &b, &a).await;
    let mut conn = app.db.app.acquire().await.unwrap();
    app.graph
        .adjust_post_count(&mut conn, b.id(), 2)
        .await
        .unwrap();
    app.graph
        .adjust_post_count(&mut conn, b.id(), -1)
        .await
        .unwrap();
    drop(conn);

    // Case insensitive name lookup.
    let r = get(&app, "/api/v1/users/by-username/bea.b", &a).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["user"]["username"], "Bea.B");
    assert_eq!(r.body["user"]["id"], b.id.to_string());
    assert_eq!(r.body["post_count"], 1);
    assert_eq!(r.body["follower_count"], 2);
    assert_eq!(r.body["following_count"], 1);
    assert_eq!(r.body["bio"], "");
    assert_eq!(r.body["can_view_posts"], true);
    assert_eq!(
        r.body["relationship"],
        json!({"following": "following", "followed_by": true, "muting": false})
    );

    let r = get(&app, "/api/v1/users/by-username/Bea.B", &b).await;
    assert!(r.body["relationship"].is_null(), "{}", r.body);
    assert_eq!(r.body["following_count"], 1);

    // A private user's profile is readable; their posts are not until followed.
    let p = seed_with(
        &app,
        "pia",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let r = get(&app, "/api/v1/users/by-username/pia", &a).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["can_view_posts"], false);
    assert_eq!(r.body["user"]["is_private"], true);
    assert_eq!(r.body["relationship"]["following"], "none");
    let r = get(&app, "/api/v1/users/by-username/pia", &p).await;
    assert_eq!(r.body["can_view_posts"], true);

    let counts = app
        .graph
        .follower_counts(&ids(&[&a, &b, &p]))
        .await
        .unwrap();
    assert_eq!(counts.get(&a.id()), Some(&1));
    assert_eq!(counts.get(&b.id()), Some(&2));
    assert_eq!(counts.get(&p.id()), Some(&0));
}

#[tokio::test]
async fn search_prefix_case_insensitive() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    for name in ["Alice", "alina", "ALBERT", "bob", "a_b", "abc", "al.x"] {
        seed(&app, name).await;
    }
    let q = |q: &str| format!("/api/v1/search/users?q={q}");

    let r = get(&app, &q("al"), &v).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["al.x", "ALBERT", "Alice", "alina"]);
    assert_eq!(get(&app, &q("AL"), &v).await.names(), r.names());
    assert_eq!(
        get(&app, &q("aLi"), &v).await.names(),
        vec!["Alice", "alina"]
    );
    // `_` and `%` are characters, never wildcards.
    assert_eq!(get(&app, &q("a_"), &v).await.names(), vec!["a_b"]);
    assert!(get(&app, &q("a%25"), &v).await.names().is_empty());
    assert!(get(&app, &q("zz"), &v).await.names().is_empty());
    // Percent encoded letters decode.
    assert_eq!(
        get(&app, &q("%41LI"), &v).await.names(),
        vec!["Alice", "alina"]
    );

    for bad in [q(""), "/api/v1/search/users".to_owned(), q(&"a".repeat(31))] {
        let r = get(&app, &bad, &v).await;
        assert_eq!(r.status, 422, "{bad}: {}", r.body);
    }
    assert_eq!(get(&app, &q(&"a".repeat(30)), &v).await.status, 200);

    // At most 20 results.
    for i in 0..25 {
        seed(&app, &format!("zed{i:02}")).await;
    }
    let r = get(&app, &q("z"), &v).await;
    assert_eq!(r.names().len(), 20);
    assert_eq!(r.names()[0], "zed00");
}

#[tokio::test]
async fn may_message_table() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let g = &app.graph;
    let adult = |n: &'static str| seed(&app, n);
    let o = Opts::default();

    // Mutual followers: Accepted, even when the sender is young or restricted.
    let a = adult("aa1").await;
    let b = adult("bb1").await;
    follow_row(&app, &a, &b).await;
    follow_row(&app, &b, &a).await;
    assert_eq!(
        g.may_message(a.id(), b.id()).await.unwrap(),
        MessagePermission::Accepted
    );
    let young = seed_with(&app, "young", Opts { age_hours: 1, ..o }).await;
    let restricted = seed_with(
        &app,
        "restr",
        Opts {
            restricted: true,
            ..o
        },
    )
    .await;
    for s in [&young, &restricted] {
        follow_row(&app, s, &b).await;
        follow_row(&app, &b, s).await;
        assert_eq!(
            g.may_message(s.id(), b.id()).await.unwrap(),
            MessagePermission::Accepted
        );
    }

    // Either user blocks the other: Denied, mutual or not.
    let c = adult("cc1").await;
    let d = adult("dd1").await;
    follow_row(&app, &c, &d).await;
    follow_row(&app, &d, &c).await;
    block(&app, &c, &d).await;
    assert_eq!(
        g.may_message(c.id(), d.id()).await.unwrap(),
        MessagePermission::Denied
    );
    assert_eq!(
        g.may_message(d.id(), c.id()).await.unwrap(),
        MessagePermission::Denied
    );

    // `to` is a minor who does not follow `from`: Denied, even when `from` follows the minor.
    let m = seed_with(
        &app,
        "minor",
        Opts {
            minor: true,
            private: true,
            ..o
        },
    )
    .await;
    let e = adult("ee1").await;
    assert_eq!(
        g.may_message(e.id(), m.id()).await.unwrap(),
        MessagePermission::Denied
    );
    follow_row(&app, &e, &m).await;
    assert_eq!(
        g.may_message(e.id(), m.id()).await.unwrap(),
        MessagePermission::Denied
    );
    // The minor follows `from`, who follows back: Accepted.
    follow_row(&app, &m, &e).await;
    assert_eq!(
        g.may_message(e.id(), m.id()).await.unwrap(),
        MessagePermission::Accepted
    );
    // The minor follows `from` alone: Request.
    let f = adult("ff1").await;
    follow_row(&app, &m, &f).await;
    assert_eq!(
        g.may_message(f.id(), m.id()).await.unwrap(),
        MessagePermission::Request
    );
    // A minor writing to an adult follows the general rules.
    assert_eq!(
        g.may_message(m.id(), f.id()).await.unwrap(),
        MessagePermission::Request
    );

    // Not mutual and `from` younger than 24 hours or restricted: Denied.
    let h = adult("hh1").await;
    assert_eq!(
        g.may_message(young.id(), h.id()).await.unwrap(),
        MessagePermission::Denied
    );
    assert_eq!(
        g.may_message(restricted.id(), h.id()).await.unwrap(),
        MessagePermission::Denied
    );
    follow_row(&app, &h, &young).await;
    assert_eq!(
        g.may_message(young.id(), h.id()).await.unwrap(),
        MessagePermission::Denied
    );

    // Every other case: Request (strangers, or one follows the other).
    let i = adult("ii1").await;
    let j = adult("jj1").await;
    assert_eq!(
        g.may_message(i.id(), j.id()).await.unwrap(),
        MessagePermission::Request
    );
    follow_row(&app, &i, &j).await;
    assert_eq!(
        g.may_message(i.id(), j.id()).await.unwrap(),
        MessagePermission::Request
    );
    assert_eq!(
        g.may_message(j.id(), i.id()).await.unwrap(),
        MessagePermission::Request
    );

    // An unknown, suspended or pending deletion user, and oneself, are Denied.
    let s = seed_with(&app, "susp", Opts { state: 1, ..o }).await;
    let p = seed_with(&app, "pend", Opts { state: 2, ..o }).await;
    for x in [s.id(), p.id(), Id::from_i64(7)] {
        assert_eq!(
            g.may_message(i.id(), x).await.unwrap(),
            MessagePermission::Denied
        );
        assert_eq!(
            g.may_message(x, i.id()).await.unwrap(),
            MessagePermission::Denied
        );
    }
    assert_eq!(
        g.may_message(i.id(), i.id()).await.unwrap(),
        MessagePermission::Denied
    );
}

#[tokio::test]
async fn follows_all() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let m = seed_with(
        &app,
        "minor",
        Opts {
            minor: true,
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let a = seed(&app, "aa1").await;
    let b = seed(&app, "bb1").await;
    let c = seed(&app, "cc1").await;
    follow_row(&app, &m, &a).await;
    follow_row(&app, &m, &b).await;
    let g = &app.graph;
    assert!(g.follows_all(m.id(), &[]).await.unwrap());
    assert!(g.follows_all(m.id(), &ids(&[&a])).await.unwrap());
    assert!(g.follows_all(m.id(), &ids(&[&a, &b])).await.unwrap());
    assert!(g.follows_all(m.id(), &ids(&[&a, &b, &a])).await.unwrap());
    assert!(!g.follows_all(m.id(), &ids(&[&a, &b, &c])).await.unwrap());
    assert!(!g.follows_all(m.id(), &[Id::from_i64(5)]).await.unwrap());
    // The user is never counted among the others.
    assert!(g.follows_all(m.id(), &ids(&[&m, &a])).await.unwrap());
    assert!(!g.follows_all(a.id(), &ids(&[&m])).await.unwrap());
}

/// The visibility rule of THREAT-MODEL section 6 (post grid row): the viewer themself, or not
/// hidden (a block in either direction) and (public or followed). A mute does not hide, a
/// suspended or pending deletion author is never visible, and a signed out viewer sees public
/// authors only.
#[tokio::test]
async fn visible_authors_rules() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let o = Opts::default();
    let v = seed(&app, "viewer").await;
    let public = seed(&app, "public").await;
    let private = seed_with(&app, "private", Opts { private: true, ..o }).await;
    let private_followed = seed_with(&app, "privf", Opts { private: true, ..o }).await;
    let public_followed = seed(&app, "pubf").await;
    let blocked = seed(&app, "blocked").await; // the viewer blocks them
    let blocker = seed(&app, "blocker").await; // they block the viewer
    let blocked_followed = seed_with(&app, "blockf", Opts { private: true, ..o }).await;
    let muted = seed(&app, "muted").await;
    let suspended = seed_with(&app, "susp", Opts { state: 1, ..o }).await;
    let pending = seed_with(&app, "pend", Opts { state: 2, ..o }).await;
    let requested = seed_with(&app, "requested", Opts { private: true, ..o }).await;
    follow_row(&app, &v, &private_followed).await;
    follow_row(&app, &v, &public_followed).await;
    follow_row(&app, &v, &blocked_followed).await;
    follow_row(&app, &v, &suspended).await;
    block(&app, &v, &blocked).await;
    block(&app, &blocker, &v).await;
    block(&app, &blocked_followed, &v).await;
    mute(&app, &v, &muted).await;
    sqlx::query("INSERT INTO follow_requests (requester_id, target_id) VALUES ($1, $2)")
        .bind(v.id)
        .bind(requested.id)
        .execute(&app.db.owner)
        .await
        .unwrap();

    let all = [
        &v,
        &public,
        &private,
        &private_followed,
        &public_followed,
        &blocked,
        &blocker,
        &blocked_followed,
        &muted,
        &suspended,
        &pending,
        &requested,
    ];
    let mut authors = ids(&all);
    authors.push(Id::from_i64(123_456)); // unknown
    let got = app
        .graph
        .visible_authors(Some(v.id()), &authors)
        .await
        .unwrap();
    assert_eq!(
        got,
        set(&[&v, &public, &private_followed, &public_followed, &muted])
    );
    let got = app.graph.visible_authors(None, &authors).await.unwrap();
    assert_eq!(
        got,
        set(&[&v, &public, &public_followed, &blocked, &blocker, &muted])
    );
    // Seen from the blocked side, the block hides too.
    let got = app
        .graph
        .visible_authors(Some(blocked.id()), &ids(&[&v, &public]))
        .await
        .unwrap();
    assert_eq!(got, set(&[&public]));
    assert!(
        app.graph
            .visible_authors(Some(v.id()), &[])
            .await
            .unwrap()
            .is_empty()
    );

    // The hidden set: blocks both ways and mutes, nothing else.
    let hidden = app.graph.hidden_set(v.id()).await.unwrap();
    let hidden: HashSet<i64> = hidden.iter().map(|x| i64::try_from(x).unwrap()).collect();
    let want: HashSet<i64> = [&blocked, &blocker, &blocked_followed, &muted]
        .iter()
        .map(|u| u.id)
        .collect();
    assert_eq!(hidden, want);
    let r = app
        .graph
        .relationship(v.id(), requested.id())
        .await
        .unwrap();
    assert!(r.a_requested_b && !r.a_follows_b);
    let r = app.graph.relationship(v.id(), blocked.id()).await.unwrap();
    assert!(r.a_blocks_b && !r.b_blocks_a);
    let r = app
        .graph
        .relationship(blocked_followed.id(), v.id())
        .await
        .unwrap();
    assert!(r.a_blocks_b && r.b_follows_a);
    let r = app.graph.relationship(v.id(), muted.id()).await.unwrap();
    assert!(r.a_mutes_b);
}

#[tokio::test]
async fn events_emitted_after_commit() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let c = seed(&app, "cid").await;
    let mut rx = app.bus.subscribe();

    // A listener that, the moment it receives Followed, reads the row through another
    // connection: it is there, so the publication came after the commit.
    let owner = app.db.owner.clone();
    let mut listen = app.bus.subscribe();
    let watcher = tokio::spawn(async move {
        loop {
            match listen.recv().await.unwrap() {
                SocialEvent::Followed {
                    follower_id,
                    followee_id,
                    ..
                } => {
                    let n: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM follows WHERE follower_id = $1 AND followee_id = $2",
                    )
                    .bind(follower_id.as_i64())
                    .bind(followee_id.as_i64())
                    .fetch_one(&owner)
                    .await
                    .unwrap();
                    return n;
                }
                _ => continue,
            }
        }
    });
    assert_eq!(follow(&app, &a, &b).await.status, 200);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), watcher)
            .await
            .unwrap()
            .unwrap(),
        1
    );
    let evs = drain(&mut rx);
    let followed = evs
        .iter()
        .filter(|e| matches!(e, SocialEvent::Followed { .. }))
        .count();
    assert_eq!(followed, 1, "{evs:?}");
    let dense: Vec<i32> =
        sqlx::query_scalar("SELECT dense_id FROM users WHERE id = ANY($1) ORDER BY id")
            .bind(vec![a.id, b.id])
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    match &evs[0] {
        SocialEvent::Followed {
            follower_id,
            follower_dense,
            followee_id,
            followee_dense,
        } => {
            assert_eq!(*follower_id, a.id());
            assert_eq!(*followee_id, b.id());
            assert_eq!(i64::from(*follower_dense), i64::from(dense[0]));
            assert_eq!(i64::from(*followee_dense), i64::from(dense[1]));
        }
        other => panic!("first event {other:?}"),
    }

    // A follow whose transaction fails emits nothing and leaves nothing behind: the
    // notification insert is made to fail for this one target.
    exec(
        &app,
        &format!(
            "CREATE FUNCTION fail_note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF NEW.user_id = {} THEN RAISE EXCEPTION 'refused by the test'; END IF; \
             RETURN NEW; END $$; \
             CREATE TRIGGER fail_note BEFORE INSERT ON notifications FOR EACH ROW \
             EXECUTE FUNCTION fail_note();",
            c.id
        ),
    )
    .await;
    let r = follow(&app, &a, &c).await;
    assert_eq!(r.status, 500, "{}", r.body);
    assert!(!follows_row(&app, &a, &c).await);
    assert_eq!(counters(&app, c.id).await, (0, 0, 0));
    assert_eq!(counters(&app, a.id).await, (0, 0, 1));
    assert!(drain(&mut rx).is_empty());
    // No connection was left inside a transaction.
    let open: i64 = scalar_i64(
        &app,
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
         AND state LIKE 'idle in transaction%'",
    )
    .await;
    assert_eq!(open, 0);

    // An unfollow publishes Unfollowed after its commit; one that deletes nothing, nothing.
    assert_eq!(unfollow(&app, &a, &b).await.status, 204);
    let evs = drain(&mut rx);
    assert!(
        matches!(evs.as_slice(), [SocialEvent::Unfollowed { follower_id, followee_id, .. }]
            if *follower_id == a.id() && *followee_id == b.id()),
        "{evs:?}"
    );
    assert_eq!(unfollow(&app, &a, &b).await.status, 204);
    assert!(drain(&mut rx).is_empty());
}

#[tokio::test]
async fn follow_and_profile_open_engaged() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let mut rx = app.bus.subscribe();

    follow(&app, &a, &b).await;
    let engaged: Vec<_> = drain(&mut rx)
        .into_iter()
        .filter(|e| matches!(e, SocialEvent::Engaged { .. }))
        .collect();
    assert!(
        matches!(engaged.as_slice(), [SocialEvent::Engaged { viewer_id, post_id: None, author_id,
            kind: EngagementKind::Follow, request_id: None }]
            if *viewer_id == a.id() && *author_id == b.id()),
        "{engaged:?}"
    );
    // A follow that was already there emits nothing.
    follow(&app, &a, &b).await;
    assert!(drain(&mut rx).is_empty());

    assert_eq!(
        get(&app, "/api/v1/users/by-username/bea", &a).await.status,
        200
    );
    let evs = drain(&mut rx);
    assert!(
        matches!(evs.as_slice(), [SocialEvent::Engaged { viewer_id, post_id: None, author_id,
            kind: EngagementKind::ProfileOpen, request_id: None }]
            if *viewer_id == a.id() && *author_id == b.id()),
        "{evs:?}"
    );
    // The user's own profile, and a profile that answers 404, emit nothing.
    assert_eq!(
        get(&app, "/api/v1/users/by-username/ana", &a).await.status,
        200
    );
    assert_eq!(
        get(&app, "/api/v1/users/by-username/nobody", &a)
            .await
            .status,
        404
    );
    assert!(drain(&mut rx).is_empty());
}

#[tokio::test]
async fn notifications_prune() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "ana").await;
    let actor = seed(&app, "bea").await;
    // 25,000 notifications past the 180 day retention, so the job needs several batches, and
    // two inside it.
    exec(
        &app,
        &format!(
            "INSERT INTO notifications (id, user_id, kind, actor_id, created_at) \
             SELECT g, {}, 3, {}, now() - interval '181 days' FROM generate_series(1, 25000) g",
            u.id, actor.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO notifications (id, user_id, kind, actor_id, created_at) VALUES \
             (30001, {u}, 3, {a}, now() - interval '179 days'), (30002, {u}, 3, {a}, now())",
            u = u.id,
            a = actor.id
        ),
    )
    .await;
    let handlers = app.graph.handlers();
    assert_eq!(handlers.len(), 1);
    let h = &handlers[0];
    assert_eq!(h.kind(), "notifications.prune");
    assert_eq!(h.concurrency(), 1);
    assert_eq!(h.lease(), Duration::from_secs(600));
    assert_eq!(h.per_owner(), i64::MAX);
    let job = sn_jobs::ClaimedJob {
        id: Id::from_i64(1),
        kind: "notifications.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 1,
        owner_id: None,
    };
    h.run(&job).await.unwrap();
    let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM notifications ORDER BY id")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(left, vec![30001, 30002]);
    // Running again is safe.
    h.run(&job).await.unwrap();
    assert_eq!(notification_count(&app, &u).await, 2);
}

// Adversarial tests the lessons of earlier tracks imply.

/// 16 clients follow and unfollow between the same pair at once: the counters end equal to the
/// rows, never negative, with no deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_follow_unfollow_same_pair_exact_counts() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let (_, _, _, router) = build(pool, &open_rules());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    let before = deadlocks(&app).await;
    let mut tasks = Vec::new();
    for i in 0..16 {
        let (router, a, b) = (router.clone(), a.clone(), b.clone());
        tasks.push(tokio::spawn(async move {
            // Half the clients write A to B and half B to A, so the two directions take the
            // same two counter rows at once; each alternates follow and unfollow.
            for round in 0..60 {
                let (who, target) = if i % 2 == 0 { (&b, &a) } else { (&a, &b) };
                let r = if (round + i / 2) % 2 == 0 {
                    put_follow(&router, who, target.id).await
                } else {
                    delete_follow(&router, who, target.id).await
                };
                assert!(
                    r.status == 200 || r.status == 204,
                    "{} {}",
                    r.status,
                    r.body
                );
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    for (x, y) in [(&a, &b), (&b, &a)] {
        let rows = i64::from(follows_row(&app, x, y).await);
        assert_eq!(
            counters(&app, x.id).await.2,
            rows,
            "following of {}",
            x.name
        );
        assert_eq!(
            counters(&app, y.id).await.1,
            rows,
            "followers of {}",
            y.name
        );
    }
    assert_eq!(deadlocks(&app).await, before);
}

/// 1,000 users follow one target at once: exact counts and no deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thousand_followers_exact_counts_no_deadlock() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let (_, graph, _, router) = build(pool, &open_rules());
    let target = seed(&app, "star").await;
    let mut users = Vec::new();
    for i in 0..1000 {
        users.push(seed(&app, &format!("fan{i:04}")).await);
    }
    let before = deadlocks(&app).await;
    let mut tasks = Vec::new();
    for u in users.clone() {
        let router = router.clone();
        let target = target.id;
        tasks.push(tokio::spawn(async move {
            let r = put_follow(&router, &u, target).await;
            assert_eq!(r.status, 200, "{}", r.body);
            // Half of them also unfollow and follow again, so decrements interleave too.
            if u.id % 2 == 0 {
                let r = delete_follow(&router, &u, target).await;
                assert_eq!(r.status, 204);
                let r = put_follow(&router, &u, target).await;
                assert_eq!(r.status, 200);
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(counters(&app, target.id).await.1, 1000);
    let rows = scalar_i64(
        &app,
        &format!(
            "SELECT count(*) FROM follows WHERE followee_id = {}",
            target.id
        ),
    )
    .await;
    assert_eq!(rows, 1000);
    for u in users.iter().take(50) {
        assert_eq!(counters(&app, u.id).await.2, 1);
    }
    assert_eq!(deadlocks(&app).await, before);
    assert_eq!(notification_count(&app, &target).await, 1000);
    assert_eq!(
        graph.followers_dense(target.id()).await.unwrap().len(),
        1000
    );
}

/// A block in either direction removes the other user from profiles, follows, lists, search,
/// suggestions and notifications, and the 404s look exactly like a missing user's.
#[tokio::test]
async fn hidden_users_absent_everywhere() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    let hub = seed(&app, "hub").await;
    let x = seed(&app, "xblocked").await; // the viewer blocks x
    let y = seed(&app, "yblocker").await; // y blocks the viewer
    let m = seed(&app, "zmuted").await; // muted: still everywhere
    for u in [&v, &x, &y, &m] {
        follow(&app, u, &hub).await;
        follow(&app, &hub, u).await;
    }
    follow(&app, &x, &v).await;
    follow(&app, &y, &v).await;
    block(&app, &v, &x).await;
    block(&app, &y, &v).await;
    mute(&app, &v, &m).await;
    let missing = get(&app, "/api/v1/users/by-username/nobody", &v).await;
    assert_eq!(missing.status, 404);

    for (who, other) in [(&v, &x), (&v, &y), (&x, &v), (&y, &v)] {
        let r = get(
            &app,
            &format!("/api/v1/users/by-username/{}", other.name),
            who,
        )
        .await;
        assert_eq!(
            (r.status, &r.body),
            (404, &missing.body),
            "{} -> {}",
            who.name,
            other.name
        );
        let r = follow(&app, who, other).await;
        assert_eq!((r.status, &r.body), (404, &missing.body));
        for list in ["followers", "following"] {
            let r = get(&app, &format!("/api/v1/users/{}/{list}", other.id), who).await;
            assert_eq!((r.status, &r.body), (404, &missing.body));
            let r = get(&app, &format!("/api/v1/users/{}/{list}", hub.id), who).await;
            assert!(
                !r.names().contains(&other.name),
                "{list} of hub for {}",
                who.name
            );
        }
        let r = get(
            &app,
            &format!("/api/v1/search/users?q={}", &other.name[..1]),
            who,
        )
        .await;
        assert!(!r.names().contains(&other.name));
        let r = get(&app, "/api/v1/suggestions/popular-users", who).await;
        assert!(!r.names().contains(&other.name), "{}", r.body);
        let r = get(&app, "/api/v1/notifications", who).await;
        let actors: Vec<_> = r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["actor"]["username"].clone())
            .collect();
        assert!(!actors.contains(&json!(other.name)), "{}", r.body);
    }
    // The muted user is not hidden by these surfaces.
    assert_eq!(
        get(&app, "/api/v1/users/by-username/zmuted", &v)
            .await
            .status,
        200
    );
    let r = get(&app, &format!("/api/v1/users/{}/followers", hub.id), &v).await;
    assert!(r.names().contains(&"zmuted".to_owned()));
    assert_eq!(
        get(&app, "/api/v1/search/users?q=z", &v).await.names(),
        vec!["zmuted"]
    );
    // A notification from a blocked actor is not created at all.
    let mut conn = app.db.app.acquire().await.unwrap();
    let n = app
        .graph
        .notify(
            &mut conn,
            NewNotification {
                user_id: v.id(),
                kind: NotificationKind::Like,
                actor_id: Some(x.id()),
                post_id: Some(Id::from_i64(99)),
                comment_id: None,
                statement_id: None,
                report_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(n, None);
}

/// An unknown, suspended and pending deletion target answer a follow exactly alike, and so do
/// their lists and a private user's where the rule of THREAT-MODEL section 6 hides them. A
/// private target answers `requested` (tests/privacy.rs).
#[tokio::test]
async fn unknown_suspended_private_answer_alike() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let o = Opts::default();
    let v = seed(&app, "viewer").await;
    let s = seed_with(&app, "susp", Opts { state: 1, ..o }).await;
    let p = seed_with(&app, "pend", Opts { state: 2, ..o }).await;
    let private = seed_with(&app, "priv", Opts { private: true, ..o }).await;
    let unknown = put_follow(&app.router, &v, 4242).await;
    assert_eq!(unknown.status, 404);
    for bad in ["abc", "0012", "-5", "99999999999999999999"] {
        let r = send(
            &app.router,
            request(
                "PUT",
                &format!("/api/v1/users/{bad}/follow"),
                Some(&json!({})),
                Some(&v.sid),
            ),
        )
        .await;
        assert_eq!((r.status, &r.body), (404, &unknown.body), "{bad}");
    }
    for t in [&s, &p] {
        let r = follow(&app, &v, t).await;
        assert_eq!((r.status, &r.body), (404, &unknown.body), "{}", t.name);
    }
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM follows").await, 0);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM notifications").await,
        0
    );

    let missing = get(&app, "/api/v1/users/4242/followers", &v).await;
    assert_eq!(missing.status, 404);
    for t in [&s, &p, &private] {
        for list in ["followers", "following"] {
            let r = get(&app, &format!("/api/v1/users/{}/{list}", t.id), &v).await;
            assert_eq!(
                (r.status, &r.body),
                (404, &missing.body),
                "{list} of {}",
                t.name
            );
        }
    }
    // A private user's lists open to the user and to followers.
    assert_eq!(
        get(
            &app,
            &format!("/api/v1/users/{}/followers", private.id),
            &private
        )
        .await
        .status,
        200
    );
    follow_row(&app, &v, &private).await;
    assert_eq!(
        get(&app, &format!("/api/v1/users/{}/followers", private.id), &v)
            .await
            .status,
        200
    );

    let profile_missing = get(&app, "/api/v1/users/by-username/nobody", &v).await;
    for name in ["susp", "pend", "bad%20name", "x"] {
        let r = get(&app, &format!("/api/v1/users/by-username/{name}"), &v).await;
        assert_eq!((r.status, &r.body), (404, &profile_missing.body), "{name}");
    }
    // Suspended and pending deletion users are absent from search.
    assert!(
        get(&app, "/api/v1/search/users?q=s", &v)
            .await
            .names()
            .is_empty()
    );
    assert!(
        get(&app, "/api/v1/search/users?q=pe", &v)
            .await
            .names()
            .is_empty()
    );
}

#[tokio::test]
async fn cursor_pagination_keyset() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let mut fans = Vec::new();
    for i in 0..45 {
        let f = seed(&app, &format!("fan{i:02}")).await;
        follow_row(&app, &f, &star).await;
        follow_row(&app, &star, &f).await;
        fans.push(f.name.clone());
    }
    for list in ["followers", "following"] {
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let path = match &cursor {
                Some(c) => format!("/api/v1/users/{}/{list}?limit=20&cursor={c}", star.id),
                None => format!("/api/v1/users/{}/{list}?limit=20", star.id),
            };
            let r = get(&app, &path, &star).await;
            assert_eq!(r.status, 200, "{}", r.body);
            seen.extend(r.names());
            pages += 1;
            match r.body["next_cursor"].as_str() {
                Some(c) => cursor = Some(c.to_owned()),
                None => break,
            }
        }
        assert_eq!(pages, 3, "{list}");
        // Seeded ids increase, so id order is the seeding order.
        assert_eq!(seen, fans, "{list}");
    }
    let base = format!("/api/v1/users/{}/followers", star.id);
    assert_eq!(
        get(&app, &format!("{base}?limit=500"), &star)
            .await
            .names()
            .len(),
        45
    );
    assert_eq!(get(&app, &base, &star).await.names().len(), 20);
    assert_eq!(
        get(&app, &format!("{base}?limit=0"), &star)
            .await
            .names()
            .len(),
        1
    );
    for bad in [
        "cursor=abc",
        "cursor=-3",
        "cursor=",
        "limit=x",
        "cursor=1_2",
    ] {
        let r = get(&app, &format!("{base}?{bad}"), &star).await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
    let r = get(&app, "/api/v1/notifications?cursor=zz", &star).await;
    assert_eq!(r.status, 400);

    // Notifications page newest first by keyset too.
    for f in fans.iter().take(25) {
        let fan = seed(&app, &format!("n{f}")).await;
        follow(&app, &fan, &star).await;
    }
    let first = get(&app, "/api/v1/notifications?limit=20", &star).await;
    assert_eq!(first.body["items"].as_array().unwrap().len(), 20);
    let c = first.body["next_cursor"].as_str().unwrap();
    let second = get(&app, &format!("/api/v1/notifications?cursor={c}"), &star).await;
    let items = second.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 5, "{}", second.body);
    assert!(second.body["next_cursor"].is_null());
    let last_first: i64 = first.body["items"][19]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let first_second: i64 = items[0]["id"].as_str().unwrap().parse().unwrap();
    assert!(first_second < last_first);
}

#[tokio::test]
async fn follow_and_search_rate_limited() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules());
    let v = seed(&app, "viewer").await;
    // search: 600 per hour, burst 60.
    for i in 0..60 {
        let r = get(&app, "/api/v1/search/users?q=a", &v).await;
        assert_eq!(r.status, 200, "request {i}");
    }
    let r = get(&app, "/api/v1/search/users?q=a", &v).await;
    assert_eq!(r.status, 429);
    assert!(r.headers.get("retry-after").is_some());
    // follow: 100 per hour, burst 30.
    let mut targets = Vec::new();
    for i in 0..31 {
        targets.push(seed(&app, &format!("t{i:02}")).await);
    }
    for t in targets.iter().take(30) {
        assert_eq!(follow(&app, &v, t).await.status, 200);
    }
    let r = follow(&app, &v, &targets[30]).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(!follows_row(&app, &v, &targets[30]).await);
    // Validation comes before the rate check: a malformed query spends nothing and answers 422.
    assert_eq!(get(&app, "/api/v1/search/users?q=", &v).await.status, 422);
}

/// The follower bitmap stays equal to the database after a follow, an unfollow, a rebuild in a
/// fresh service and rebuilds racing with writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn followers_dense_consistent() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 12, false).await;
    let app = app(db);
    let star = seed(&app, "star").await;
    let mut fans = Vec::new();
    for i in 0..40 {
        fans.push(seed(&app, &format!("fan{i:02}")).await);
    }
    let dense_of = |app: &App, users: Vec<i64>| {
        let pool = app.db.owner.clone();
        async move {
            let rows: Vec<i32> = sqlx::query_scalar(
                "SELECT dense_id FROM users WHERE id = ANY($1) ORDER BY dense_id",
            )
            .bind(users)
            .fetch_all(&pool)
            .await
            .unwrap();
            rows.into_iter()
                .map(|d| u32::try_from(d).unwrap())
                .collect::<Vec<u32>>()
        }
    };
    let truth = |app: &App| {
        let pool = app.db.owner.clone();
        let star = star.id;
        async move {
            let rows: Vec<i32> = sqlx::query_scalar(
                "SELECT u.dense_id FROM follows f JOIN users u ON u.id = f.follower_id \
                 WHERE f.followee_id = $1 ORDER BY 1",
            )
            .bind(star)
            .fetch_all(&pool)
            .await
            .unwrap();
            rows.into_iter()
                .map(|d| u32::try_from(d).unwrap())
                .collect::<Vec<u32>>()
        }
    };
    let g = &app.graph;
    assert!(g.followers_dense(star.id()).await.unwrap().is_empty());
    follow(&app, &fans[0], &star).await;
    assert_eq!(
        g.followers_dense(star.id())
            .await
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        dense_of(&app, vec![fans[0].id]).await
    );
    follow(&app, &fans[1], &star).await;
    unfollow(&app, &fans[0], &star).await;
    assert_eq!(
        g.followers_dense(star.id())
            .await
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        dense_of(&app, vec![fans[1].id]).await
    );

    // Writes and rebuilds at once, through a second service on its own pool.
    let (_, other, _, router) = build(pool, &open_rules());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut readers = Vec::new();
    for _ in 0..4 {
        let (other, stop, star) = (other.clone(), stop.clone(), star.id());
        readers.push(tokio::spawn(async move {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                other.followers_dense(star).await.unwrap();
                tokio::task::yield_now().await;
            }
        }));
    }
    let mut writers = Vec::new();
    for f in fans.clone() {
        let (router, star) = (router.clone(), star.id);
        writers.push(tokio::spawn(async move {
            for round in 0..6 {
                if (f.id + round) % 2 == 0 {
                    put_follow(&router, &f, star).await;
                } else {
                    delete_follow(&router, &f, star).await;
                }
            }
        }));
    }
    for w in writers {
        w.await.unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for r in readers {
        r.await.unwrap();
    }
    let want = truth(&app).await;
    assert_eq!(
        other
            .followers_dense(star.id())
            .await
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        want
    );
    // A fresh service, as after a restart, rebuilds the same set.
    let (_, fresh, _, _) = build(app.db.app.clone(), &open_rules());
    assert_eq!(
        fresh
            .followers_dense(star.id())
            .await
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        want
    );
    assert_eq!(
        other.follower_counts(&[star.id()]).await.unwrap()[&star.id()],
        u64::try_from(want.len()).unwrap()
    );
}

#[tokio::test]
async fn popular_users_suggestions() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    let mut fans = Vec::new();
    for i in 0..10 {
        fans.push(seed(&app, &format!("fan{i}")).await);
    }
    // pop<k> has k followers; the private one has the most of all.
    let private = seed_with(
        &app,
        "secret",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    for f in &fans {
        follow_row(&app, f, &private).await;
    }
    exec(
        &app,
        &format!(
            "INSERT INTO user_counters (user_id, follower_count) VALUES ({}, 10)",
            private.id
        ),
    )
    .await;
    for k in 1..=7usize {
        let p = seed(&app, &format!("pop{k}")).await;
        for f in fans.iter().take(k) {
            follow(&app, f, &p).await;
        }
    }
    let blocked = seed(&app, "pop9").await;
    for f in fans.iter().take(9) {
        follow(&app, f, &blocked).await;
    }
    block(&app, &blocked, &v).await;
    let r = get(&app, "/api/v1/suggestions/popular-users", &v).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["pop7", "pop6", "pop5", "pop4", "pop3"]);
}

#[tokio::test]
async fn notify_dedup_and_self() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "ana").await;
    let a = seed(&app, "bea").await;
    let note = |kind, actor: Option<Id>, post: Option<i64>| NewNotification {
        user_id: u.id(),
        kind,
        actor_id: actor,
        post_id: post.map(Id::from_i64),
        comment_id: None,
        statement_id: None,
        report_id: None,
    };
    let mut conn = app.db.app.acquire().await.unwrap();
    let g = &app.graph;
    // A user cannot notify themselves.
    let n = g
        .notify(
            &mut conn,
            note(NotificationKind::Like, Some(u.id()), Some(1)),
        )
        .await
        .unwrap();
    assert_eq!(n, None);
    // Likes of one post by one actor collapse into the first notification for 24 hours.
    let first = g
        .notify(
            &mut conn,
            note(NotificationKind::Like, Some(a.id()), Some(1)),
        )
        .await
        .unwrap();
    let first = first.unwrap();
    assert!(first.as_i64() > 0);
    let again = g
        .notify(
            &mut conn,
            note(NotificationKind::Like, Some(a.id()), Some(1)),
        )
        .await
        .unwrap();
    assert_eq!(again, Some(first));
    let other_post = g
        .notify(
            &mut conn,
            note(NotificationKind::Like, Some(a.id()), Some(2)),
        )
        .await
        .unwrap();
    assert_ne!(other_post, Some(first));
    // Comments are never collapsed; notifications without an actor are stored.
    let c1 = g
        .notify(
            &mut conn,
            note(NotificationKind::Comment, Some(a.id()), Some(1)),
        )
        .await
        .unwrap();
    let c2 = g
        .notify(
            &mut conn,
            note(NotificationKind::Comment, Some(a.id()), Some(1)),
        )
        .await
        .unwrap();
    let c1 = c1.unwrap();
    assert_ne!(Some(c1), c2);
    let s = g
        .notify(&mut conn, note(NotificationKind::Statement, None, None))
        .await
        .unwrap();
    assert!(s.unwrap().as_i64() > 0);
    drop(conn);
    assert_eq!(notification_count(&app, &u).await, 5);
    let r = get(&app, "/api/v1/notifications", &u).await;
    let kinds: Vec<_> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["kind"].clone())
        .collect();
    assert_eq!(
        kinds,
        vec![
            json!("statement"),
            json!("comment"),
            json!("comment"),
            json!("like"),
            json!("like")
        ]
    );
    assert!(r.body["items"][0]["actor"].is_null());
    // read marks only the user's own notifications up to the id given.
    let other = seed(&app, "cid").await;
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!({"up_to_id": c1.to_string()})),
            Some(&other.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 204);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM notifications WHERE read").await,
        0
    );
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!({"up_to_id": c1.to_string()})),
            Some(&u.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 204);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM notifications WHERE read").await,
        3
    );
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!({"up_to": 1})),
            Some(&u.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 400);
}

// Concurrency with blocks, commit ordering, suggestions, read limits, counters and the bitmap cache.

/// A follow of a private user that already exists, including one made while the user was
/// public, answers `following` like any repeated follow; a private user not followed answers
/// `requested`.
#[tokio::test]
async fn follow_private_already_followed_is_idempotent() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    let o = Opts::default();
    let private = seed_with(&app, "privy", Opts { private: true, ..o }).await;
    let later = seed(&app, "latergoing").await;
    let stranger = seed_with(&app, "closed", Opts { private: true, ..o }).await;
    follow_row(&app, &v, &private).await;
    assert_eq!(follow(&app, &v, &later).await.status, 200);
    exec(
        &app,
        &format!("UPDATE users SET is_private = true WHERE id = {}", later.id),
    )
    .await;
    let notes = scalar_i64(&app, "SELECT count(*) FROM notifications").await;
    let mut rx = app.bus.subscribe();
    for t in [&private, &later] {
        let r = follow(&app, &v, t).await;
        assert_eq!(r.status, 200, "{}: {}", t.name, r.body);
        assert_eq!(r.body, json!({"following": "following"}));
    }
    assert!(drain(&mut rx).is_empty());
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM notifications").await,
        notes
    );
    assert_eq!(counters(&app, later.id).await.1, 1);
    let r = follow(&app, &v, &stranger).await;
    assert_eq!(r.body, json!({"following": "requested"}));
}

/// A block that commits while a follow of the same pair runs never leaves the follow behind,
/// in either order. The block is simulated as the block route writes it: both users rows locked
/// `FOR UPDATE` in ascending id order, then the block row and the deletion of follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn follow_racing_block_leaves_no_follow() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let v = seed(&app, "viewer").await;
    let a = seed(&app, "aaron").await;
    let b = seed(&app, "bertha").await;
    let block_sql = |blocker: &User, blocked: &User| {
        let (lo, hi) = (blocker.id.min(blocked.id), blocker.id.max(blocked.id));
        (
            format!("SELECT 1 FROM users WHERE id IN ({lo}, {hi}) ORDER BY id FOR UPDATE"),
            format!(
                "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {}); \
                 DELETE FROM follows WHERE (follower_id = {lo} AND followee_id = {hi}) \
                 OR (follower_id = {hi} AND followee_id = {lo})",
                blocker.id, blocked.id
            ),
        )
    };

    // The block locks first and commits while the follow waits.
    let (lock, write) = block_sql(&a, &v);
    let mut blocker = app.db.owner.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(lock))
        .execute(&mut *blocker)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(write))
        .execute(&mut *blocker)
        .await
        .unwrap();
    let router = app.router.clone();
    let (vv, target) = (v.clone(), a.id);
    let pending = tokio::spawn(async move { put_follow(&router, &vv, target).await });
    tokio::time::sleep(Duration::from_millis(400)).await;
    blocker.commit().await.unwrap();
    let r = pending.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
    assert!(!follows_row(&app, &v, &a).await);

    // The follow locks first (held open by a slow notification insert) and commits; the block
    // waits for it and then deletes it.
    exec(
        &app,
        &format!(
            "CREATE FUNCTION slow_note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF NEW.user_id = {} THEN PERFORM pg_sleep(0.5); END IF; RETURN NEW; END $$; \
             CREATE TRIGGER slow_note BEFORE INSERT ON notifications FOR EACH ROW \
             EXECUTE FUNCTION slow_note();",
            b.id
        ),
    )
    .await;
    let router = app.router.clone();
    let (vv, target) = (v.clone(), b.id);
    let pending = tokio::spawn(async move { put_follow(&router, &vv, target).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (lock, write) = block_sql(&b, &v);
    let mut blocker = app.db.owner.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(lock))
        .execute(&mut *blocker)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(write))
        .execute(&mut *blocker)
        .await
        .unwrap();
    blocker.commit().await.unwrap();
    assert_eq!(pending.await.unwrap().status, 200);
    assert!(!follows_row(&app, &v, &b).await);
}

/// The events of a follow wait for its commit: while a second connection holds the followee's
/// counter row, which the follow locks last, nothing is published and no row is visible.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_wait_for_the_commit() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    exec(
        &app,
        &format!(
            "INSERT INTO user_counters (user_id) VALUES ({}), ({})",
            a.id, b.id
        ),
    )
    .await;
    let mut rx = app.bus.subscribe();
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM user_counters WHERE user_id = $1 FOR UPDATE")
        .bind(a.id.max(b.id))
        .execute(&mut *holder)
        .await
        .unwrap();
    let router = app.router.clone();
    let (aa, target) = (a.clone(), b.id);
    let pending = tokio::spawn(async move { put_follow(&router, &aa, target).await });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(drain(&mut rx).is_empty(), "an event before the commit");
    assert!(!follows_row(&app, &a, &b).await);
    holder.rollback().await.unwrap();
    assert_eq!(pending.await.unwrap().status, 200);
    let evs = drain(&mut rx);
    assert!(
        evs.iter()
            .any(|e| matches!(e, SocialEvent::Followed { .. })),
        "{evs:?}"
    );
}

/// Suggestions leave out the viewer, the users the viewer follows and those the viewer asked
/// to follow.
#[tokio::test]
async fn suggestions_exclude_self_and_followed() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let mut fans = Vec::new();
    for i in 0..9 {
        fans.push(seed(&app, &format!("fan{i}")).await);
    }
    let mut pops = Vec::new();
    for k in 1..=8usize {
        let p = seed(&app, &format!("pop{k}")).await;
        for f in fans.iter().take(k) {
            follow(&app, f, &p).await;
        }
        pops.push(p);
    }
    let viewer = pops[7].clone(); // pop8, the most followed of all
    follow(&app, &viewer, &pops[6]).await; // pop7
    sqlx::query("INSERT INTO follow_requests (requester_id, target_id) VALUES ($1, $2)")
        .bind(viewer.id)
        .bind(pops[5].id) // pop6
        .execute(&app.db.owner)
        .await
        .unwrap();
    let r = get(&app, "/api/v1/suggestions/popular-users", &viewer).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.names(), vec!["pop5", "pop4", "pop3", "pop2", "pop1"]);
}

/// Profile and list reads spend the `graph_read` budget: 600 per hour, burst 120.
#[tokio::test]
async fn graph_reads_rate_limited() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules());
    let v = seed(&app, "viewer").await;
    let o = seed(&app, "owner").await;
    let paths = [
        "/api/v1/users/by-username/owner".to_owned(),
        format!("/api/v1/users/{}/followers", o.id),
        format!("/api/v1/users/{}/following", o.id),
    ];
    for i in 0..120 {
        let r = get(&app, &paths[i % 3], &v).await;
        assert_eq!(r.status, 200, "request {i}: {}", r.body);
    }
    for p in &paths {
        let r = get(&app, p, &v).await;
        assert_eq!(r.status, 429, "{p}");
        assert!(r.headers.get("retry-after").is_some());
    }
    // A malformed request spends nothing and answers as before.
    assert_eq!(
        get(&app, "/api/v1/users/by-username/x", &v).await.status,
        404
    );
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"graph_read\"}"),
        3
    );
}

/// An unfollow whose counter rows are missing or have drifted to zero writes zero, never a
/// negative count.
#[tokio::test]
async fn counters_never_negative() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bea").await;
    follow(&app, &a, &b).await;
    // One counter row is missing and the other has drifted to zero: both paths of the upsert.
    exec(
        &app,
        &format!(
            "DELETE FROM user_counters WHERE user_id = {}; \
             UPDATE user_counters SET follower_count = 0 WHERE user_id = {}",
            a.id, b.id
        ),
    )
    .await;
    assert_eq!(unfollow(&app, &a, &b).await.status, 204);
    assert_eq!(counters(&app, a.id).await, (0, 0, 0));
    assert_eq!(counters(&app, b.id).await, (0, 0, 0));
    let negative = scalar_i64(
        &app,
        "SELECT count(*) FROM user_counters \
         WHERE post_count < 0 OR follower_count < 0 OR following_count < 0",
    )
    .await;
    assert_eq!(negative, 0);
    let mut conn = app.db.app.acquire().await.unwrap();
    app.graph
        .adjust_post_count(&mut conn, a.id(), -3)
        .await
        .unwrap();
    drop(conn);
    assert_eq!(counters(&app, a.id).await.0, 0);
}

/// Follows and unfollows of an author whose bitmap is cached change it in place when each is the
/// only write of the author in flight: 1,000 follows one after the other of an author with
/// 1,000,000 followers read the database for no rebuild, and the bitmap equals the database.
/// Writes that overlap drop the bitmap instead, so the next read rebuilds it once, equal again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cached_bitmap_updated_in_place() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 16, false).await;
    let app = app(db);
    let metrics = sn_core::Metrics::new();
    let (_, graph, _, router) = build_with(pool, &open_rules(), metrics.clone());
    let star = seed(&app, "star").await;
    // 1,000,000 followers and 1,000 fans with sessions, written in bulk.
    exec(
        &app,
        &format!(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
               feed_mode_default, reels_mode_default, terms_version) \
             SELECT g, 'bulk' || g, false, true, current_date - 7000, 3, 3, 1 \
             FROM generate_series(1, 1001000) g; \
             INSERT INTO follows (follower_id, followee_id) \
             SELECT g, {s} FROM generate_series(1, 1000000) g; \
             INSERT INTO user_counters (user_id, follower_count) VALUES ({s}, 1000000); \
             INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             SELECT g, g, sha256(convert_to('bulk' || lpad(g::text, 39, '0'), 'UTF8')), \
               now() + interval '1 day' FROM generate_series(1000001, 1001000) g;",
            s = star.id
        ),
    )
    .await;
    let rebuilds = "sn_graph_bitmap_rebuilds_total";
    assert_eq!(
        graph.followers_dense(star.id()).await.unwrap().len(),
        1_000_000
    );
    assert_eq!(counter(&metrics, rebuilds), 1);
    let fan = |g: i64| User {
        id: g,
        sid: format!("bulk{g:039}"),
        name: format!("bulk{g}"),
    };
    for g in 1_000_001..=1_001_000i64 {
        let r = put_follow(&router, &fan(g), star.id).await;
        assert_eq!(r.status, 200, "{}", r.body);
        if g % 3 == 0 {
            assert_eq!(delete_follow(&router, &fan(g), star.id).await.status, 204);
        }
    }
    assert_eq!(
        counter(&metrics, rebuilds),
        1,
        "a follow made the cache rebuild"
    );
    let cached: Vec<u32> = graph
        .followers_dense(star.id())
        .await
        .unwrap()
        .iter()
        .collect();
    let truth: Vec<i32> = sqlx::query_scalar(
        "SELECT u.dense_id FROM follows f JOIN users u ON u.id = f.follower_id \
         WHERE f.followee_id = $1 ORDER BY 1",
    )
    .bind(star.id)
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    let truth: Vec<u32> = truth
        .into_iter()
        .map(|d| u32::try_from(d).unwrap())
        .collect();
    assert_eq!(cached.len(), truth.len());
    assert!(
        cached == truth,
        "the cached bitmap differs from the database"
    );
    assert_eq!(counter(&metrics, rebuilds), 1);

    // 64 overlapping unfollows drop the bitmap; one read rebuilds it.
    let mut tasks = Vec::new();
    for g in (1_000_001..=1_001_000i64).filter(|g| g % 3 != 0).take(64) {
        let (router, fan, star) = (router.clone(), fan(g), star.id);
        tasks.push(tokio::spawn(async move {
            delete_follow(&router, &fan, star).await.status
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), 204);
    }
    assert_eq!(
        served_followers(&graph, star.id).await,
        table_followers(&app.db.owner, star.id).await
    );
    assert!(counter(&metrics, rebuilds) <= 2);
}

// The follower bitmap cache against cancelled requests and racing loads.

/// The await points of a follow and of an unfollow, as the seam names them.
const FOLLOW_POINTS: &[&str] = &[
    "begun",
    "locked",
    "target",
    "written",
    "notified",
    "counted",
    "committing",
];
const UNFOLLOW_POINTS: &[&str] = &["begun", "locked", "written", "counted", "committing"];

/// Whether `follower_dense` is among the author's followers in the table within 10 s, as
/// `present` asks.
async fn table_reaches(app: &App, author: i64, follower_dense: u32, present: bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if table_followers(&app.db.owner, author)
            .await
            .contains(&follower_dense)
            == present
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// How long the served followers may take to equal the table once writes stop.
const CONVERGE_LIMIT: Duration = Duration::from_secs(5);

/// Whether the author's served followers equal the table within `CONVERGE_LIMIT`, polled every
/// 10 ms.
async fn served_converges(app: &App, author: i64) -> bool {
    let deadline = Instant::now() + CONVERGE_LIMIT;
    loop {
        if served_followers(&app.graph, author).await
            == table_followers(&app.db.owner, author).await
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The dense id of a seeded user.
async fn dense_of(app: &App, user: &User) -> u32 {
    u32::try_from(
        scalar_i64(
            app,
            &format!("SELECT dense_id::bigint FROM users WHERE id = {}", user.id),
        )
        .await,
    )
    .unwrap()
}

/// The advisory lock a held commit waits for.
const COMMIT_LOCK: i64 = 4242;

/// Makes the commit of a transaction that inserted or deleted a follow of one of `followers`
/// wait for the advisory lock `COMMIT_LOCK`, so a test holding it keeps that commit in flight
/// on the server for as long as it likes.
async fn hold_commits_of(app: &App, followers: &[&User]) {
    let ids = followers
        .iter()
        .map(|u| u.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    exec(
        app,
        &format!(
            "CREATE FUNCTION held_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF (TG_OP = 'INSERT' AND NEW.follower_id IN ({ids})) \
                 OR (TG_OP = 'DELETE' AND OLD.follower_id IN ({ids})) THEN \
                 PERFORM pg_advisory_xact_lock({COMMIT_LOCK}); \
               END IF; \
               RETURN NULL; \
             END $$; \
             CREATE CONSTRAINT TRIGGER held_commit AFTER INSERT OR DELETE ON follows \
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION held_commit();"
        ),
    )
    .await;
}

/// Waits until a commit on this test's database waits for `COMMIT_LOCK`; a test on another
/// database of the same server may wait for the same key.
async fn commit_waiting(app: &App) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let waiting = scalar_i64(
            app,
            &format!(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND classid = 0 \
                 AND objid = {COMMIT_LOCK} AND objsubid = 1 AND NOT granted \
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"
            ),
        )
        .await;
        if waiting > 0 {
            return;
        }
        assert!(Instant::now() < deadline, "no commit waits for the lock");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A follow or an unfollow whose request is dropped at any await point, or while the server
/// runs its commit, still completes, and the served followers equal the table while it is in
/// flight and after it ends. A deferred trigger keeps the commit waiting on a lock the test
/// holds; other commits wait 300 ms and then fail or succeed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_writes_leave_cache_equal_to_table() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    let other = seed(&app, "other").await;
    let fan_dense = dense_of(&app, &fan).await;
    assert_eq!(follow(&app, &other, &star).await.status, 200);
    let mut stale = Vec::new();
    for unfollowing in [false, true] {
        let points = if unfollowing {
            UNFOLLOW_POINTS
        } else {
            FOLLOW_POINTS
        };
        let verb = if unfollowing { "unfollow" } else { "follow" };
        for point in points {
            // The starting state: the fan follows exactly when the request unfollows.
            if unfollowing {
                assert_eq!(follow(&app, &fan, &star).await.status, 200);
            } else {
                assert_eq!(unfollow(&app, &fan, &star).await.status, 204);
            }
            served_followers(&app.graph, star.id).await;
            let (reached, release) = (
                Arc::new(tokio::sync::Notify::new()),
                Arc::new(tokio::sync::Notify::new()),
            );
            app.graph
                .set_seam(Some(hold_at(point, reached.clone(), release.clone())));
            let (router, f, s) = (app.router.clone(), fan.clone(), star.id);
            let task = tokio::spawn(async move {
                if unfollowing {
                    delete_follow(&router, &f, s).await
                } else {
                    put_follow(&router, &f, s).await
                }
            });
            tokio::time::timeout(Duration::from_secs(10), reached.notified())
                .await
                .unwrap_or_else(|_| panic!("seam {point} not reached"));
            task.abort();
            assert!(matches!(task.await, Err(e) if e.is_cancelled()));
            if served_followers(&app.graph, star.id).await
                != table_followers(&app.db.owner, star.id).await
            {
                stale.push(format!("{verb} dropped at {point}, while it is held"));
            }
            release.notify_one();
            if !table_reaches(&app, star.id, fan_dense, !unfollowing).await {
                stale.push(format!("{verb} dropped at {point} never completed"));
            }
            app.graph.set_seam(None);
            // The table shows the commit a moment before the writer's guard updates the cache,
            // so the final state is polled for, as in the socket test below.
            if !served_converges(&app, star.id).await {
                stale.push(format!("{verb} dropped at {point}, after it ended"));
            }
        }
    }

    // Dropped while the server runs the commit, which then succeeds.
    let held_f = seed(&app, "held_f").await;
    let held_u = seed(&app, "held_u").await;
    assert_eq!(follow(&app, &held_u, &star).await.status, 200);
    hold_commits_of(&app, &[&held_f, &held_u]).await;
    for (who, unfollowing, label) in [
        (&held_f, false, "follow whose commit succeeds"),
        (&held_u, true, "unfollow whose commit succeeds"),
    ] {
        let dense = dense_of(&app, who).await;
        served_followers(&app.graph, star.id).await;
        let mut holder = app.db.owner.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(COMMIT_LOCK)
            .execute(&mut *holder)
            .await
            .unwrap();
        let (router, f, s) = (app.router.clone(), who.clone(), star.id);
        let task = tokio::spawn(async move {
            if unfollowing {
                delete_follow(&router, &f, s).await
            } else {
                put_follow(&router, &f, s).await
            }
        });
        commit_waiting(&app).await;
        task.abort();
        assert!(matches!(task.await, Err(e) if e.is_cancelled()));
        // A load while the commit is in flight, then the commit lands.
        let during = served_followers(&app.graph, star.id).await;
        if during != table_followers(&app.db.owner, star.id).await {
            stale.push(format!("{label}: a load while the commit runs"));
        }
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(COMMIT_LOCK)
            .execute(&mut *holder)
            .await
            .unwrap();
        drop(holder);
        assert!(
            table_reaches(&app, star.id, dense, !unfollowing).await,
            "{label} did not land"
        );
        if !served_converges(&app, star.id).await {
            let (served, table) = (
                served_followers(&app.graph, star.id).await,
                table_followers(&app.db.owner, star.id).await,
            );
            stale.push(format!(
                "{label}: served {} followers, the table holds {}",
                served.len(),
                table.len()
            ));
        }
    }

    // Dropped during the commit itself: the database fails or completes it later.
    let fails_f = seed(&app, "late_f").await;
    let fails_u = seed(&app, "late_u").await;
    let slow_f = seed(&app, "slow_f").await;
    let slow_u = seed(&app, "slow_u").await;
    assert_eq!(follow(&app, &fails_u, &star).await.status, 200);
    assert_eq!(follow(&app, &slow_u, &star).await.status, 200);
    exec(
        &app,
        &format!(
            "CREATE FUNCTION late_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF (TG_OP = 'INSERT' AND NEW.follower_id IN ({ff}, {sf})) \
                 OR (TG_OP = 'DELETE' AND OLD.follower_id IN ({fu}, {su})) THEN \
                 PERFORM pg_sleep(0.3); \
                 IF (TG_OP = 'INSERT' AND NEW.follower_id = {ff}) \
                   OR (TG_OP = 'DELETE' AND OLD.follower_id = {fu}) THEN \
                   RAISE EXCEPTION 'late failure'; \
                 END IF; \
               END IF; \
               RETURN NULL; \
             END $$; \
             CREATE CONSTRAINT TRIGGER late_commit AFTER INSERT OR DELETE ON follows \
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION late_commit();",
            ff = fails_f.id,
            sf = slow_f.id,
            fu = fails_u.id,
            su = slow_u.id
        ),
    )
    .await;
    for (who, unfollowing, label) in [
        (&fails_f, false, "follow whose commit fails"),
        (&slow_f, false, "follow whose commit succeeds"),
        (&fails_u, true, "unfollow whose commit fails"),
        (&slow_u, true, "unfollow whose commit succeeds"),
    ] {
        served_followers(&app.graph, star.id).await;
        let (router, f, s) = (app.router.clone(), who.clone(), star.id);
        let task = tokio::spawn(async move {
            if unfollowing {
                delete_follow(&router, &f, s).await
            } else {
                put_follow(&router, &f, s).await
            }
        });
        tokio::time::sleep(Duration::from_millis(120)).await;
        task.abort();
        assert!(
            matches!(task.await, Err(e) if e.is_cancelled()),
            "{label} ended early"
        );
        // The database ends the commit about 180 ms later.
        tokio::time::sleep(Duration::from_millis(600)).await;
        if !served_converges(&app, star.id).await {
            stale.push(format!("{label}, dropped during the commit"));
        }
    }
    assert!(
        stale.is_empty(),
        "the served followers differ from the table: {stale:?}"
    );
}

/// The same over a real socket: the client sends the request and closes its connection while
/// the request is held at a seam or while the server runs its commit; the write completes, the
/// served followers equal the table while it is in flight, and once writes stop they converge
/// to the table within `CONVERGE_LIMIT`. The table shows the commit a moment before the
/// writer's commit call returns and its guard updates the cache, so the final state is polled
/// for rather than read once; a stale bitmap would stay for its 10 minute lifetime and fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_closing_socket_leaves_cache_equal_to_table() {
    let _slot = db_slot().await;
    use tokio::io::AsyncWriteExt;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    let fan_dense = dense_of(&app, &fan).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let service = app
        .router
        .clone()
        .into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    hold_commits_of(&app, &[&fan]).await;
    let mut stale = Vec::new();
    for (method, point) in [
        ("PUT", "counted"),
        ("PUT", "committing"),
        ("PUT", "commit"),
        ("DELETE", "counted"),
        ("DELETE", "committing"),
        ("DELETE", "commit"),
    ] {
        // Only the cases named `commit` hold the commit on the server.
        let mut holder = app.db.owner.acquire().await.unwrap();
        if method == "DELETE" {
            assert_eq!(follow(&app, &fan, &star).await.status, 200);
        } else {
            assert_eq!(unfollow(&app, &fan, &star).await.status, 204);
        }
        if point == "commit" {
            sqlx::query("SELECT pg_advisory_lock($1)")
                .bind(COMMIT_LOCK)
                .execute(&mut *holder)
                .await
                .unwrap();
        }
        served_followers(&app.graph, star.id).await;
        let (reached, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        app.graph
            .set_seam(Some(hold_at(point, reached.clone(), release.clone())));
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = if method == "PUT" { "{}" } else { "" };
        let request = format!(
            "{method} /api/v1/users/{}/follow HTTP/1.1\r\nHost: localhost\r\nCookie: sid={}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            star.id,
            fan.sid,
            body.len()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        if point == "commit" {
            commit_waiting(&app).await;
        } else {
            tokio::time::timeout(Duration::from_secs(10), reached.notified())
                .await
                .unwrap_or_else(|_| panic!("{method} did not reach {point}"));
        }
        drop(socket);
        // The server notices the closed connection and drops the request.
        tokio::time::sleep(Duration::from_millis(300)).await;
        if served_followers(&app.graph, star.id).await
            != table_followers(&app.db.owner, star.id).await
        {
            stale.push(format!("{method} at {point}, while it is in flight"));
        }
        release.notify_one();
        if point == "commit" {
            sqlx::query("SELECT pg_advisory_unlock($1)")
                .bind(COMMIT_LOCK)
                .execute(&mut *holder)
                .await
                .unwrap();
        }
        drop(holder);
        if !table_reaches(&app, star.id, fan_dense, method == "PUT").await {
            stale.push(format!("{method} at {point} never completed"));
        }
        app.graph.set_seam(None);
        if !served_converges(&app, star.id).await {
            stale.push(format!("{method} at {point}, after it ended"));
        }
    }
    server.abort();
    assert!(
        stale.is_empty(),
        "the served followers differ from the table: {stale:?}"
    );
}

/// A commit whose call fails before the server applies it: the seam at `committed` takes the
/// follow back out of the table and makes the call fail, and the test applies it again 40 s
/// later for one author and 590 s later for another (the quarantine clock moved forward), as a
/// server finishing a commit whose answer was lost. The request answers 500; every load until
/// the quarantine ends (the cache's 600 s lifetime) is served uncached and never stale, and
/// the key is cached again after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commit_with_unknown_outcome_is_never_served_stale() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let early = seed(&app, "star_early").await;
    let late = seed(&app, "star_late").await;
    let fan = seed(&app, "fan").await;
    let rebuilds = "sn_graph_bitmap_rebuilds_total";
    let row = |star: &User| {
        (
            format!(
                "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
                fan.id, star.id
            ),
            format!(
                "INSERT INTO follows (follower_id, followee_id) VALUES ({}, {})",
                fan.id, star.id
            ),
        )
    };
    for star in [&early, &late] {
        served_followers(&app.graph, star.id).await;
        let (owner, undo) = (app.db.owner.clone(), row(star).0);
        app.graph.set_seam(Some(Arc::new(move |p| {
            let (owner, undo) = (owner.clone(), undo.clone());
            Box::pin(async move {
                if p != "committed" {
                    return false;
                }
                sqlx::raw_sql(sqlx::AssertSqlSafe(undo))
                    .execute(&owner)
                    .await
                    .unwrap();
                true
            })
        })));
        let status = put_follow(&app.router, &fan, star.id).await.status;
        app.graph.set_seam(None);
        assert_eq!(status, 500, "a commit whose call failed answers 500");
    }
    // Loads at each step; the commits land at 40 s and at 590 s.
    let mut stale = Vec::new();
    let mut cached = Vec::new();
    let mut at = 0;
    for (step, lands) in [
        (0, None),
        (35, None),
        (40, Some(&early)),
        (300, None),
        (590, Some(&late)),
        (599, None),
    ] {
        app.graph.advance_clock(Duration::from_secs(step - at));
        at = step;
        if let Some(star) = lands {
            exec(&app, &row(star).1).await;
        }
        for star in [&early, &late] {
            for _ in 0..2 {
                let before = counter(&app.metrics, rebuilds);
                let served = served_followers(&app.graph, star.id).await;
                if served != table_followers(&app.db.owner, star.id).await {
                    stale.push(format!("{} at {step} s", star.name));
                }
                if counter(&app.metrics, rebuilds) == before {
                    cached.push(format!("{} at {step} s", star.name));
                }
            }
        }
    }
    assert!(stale.is_empty(), "served stale followers: {stale:?}");
    assert!(
        cached.is_empty(),
        "served from the cache during the quarantine: {cached:?}"
    );
    app.graph.advance_clock(Duration::from_secs(2));
    for star in [&early, &late] {
        served_followers(&app.graph, star.id).await;
        let before = counter(&app.metrics, rebuilds);
        assert_eq!(
            served_followers(&app.graph, star.id).await,
            table_followers(&app.db.owner, star.id).await
        );
        assert_eq!(
            counter(&app.metrics, rebuilds),
            before,
            "{} is still uncached after the quarantine",
            star.name
        );
    }
}

/// 64 loads of one uncached author at once run one query between them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_loads_of_one_author_share_one_query() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    assert_eq!(follow(&app, &fan, &star).await.status, 200);
    let queries = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let q = queries.clone();
    app.graph.set_seam(Some(Arc::new(move |p| {
        let q = q.clone();
        Box::pin(async move {
            if p == "loading" {
                q.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            false
        })
    })));
    let start = Arc::new(tokio::sync::Barrier::new(64));
    let mut loads = Vec::new();
    for _ in 0..64 {
        let (graph, start, s) = (app.graph.clone(), start.clone(), star.id);
        loads.push(tokio::spawn(async move {
            start.wait().await;
            served_followers(&graph, s).await
        }));
    }
    for load in loads {
        assert_eq!(load.await.unwrap().len(), 1);
    }
    app.graph.set_seam(None);
    assert_eq!(
        queries.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "64 concurrent loads of one author ran this many queries"
    );
}

/// 16 loads of different authors at once: exactly 4, the design's load slots, read the
/// database at a time. The 4 is written here, not read from the code, so a changed slot count
/// fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn follower_loads_in_flight_equal_the_slots() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let first = 7_100_000_000_i64;
    bulk_users(&app, first, 16, "author").await;
    let (now, peak) = (
        Arc::new(std::sync::atomic::AtomicU32::new(0)),
        Arc::new(std::sync::atomic::AtomicU32::new(0)),
    );
    let (n, m) = (now.clone(), peak.clone());
    app.graph.set_seam(Some(Arc::new(move |p| {
        let (n, m) = (n.clone(), m.clone());
        Box::pin(async move {
            use std::sync::atomic::Ordering::SeqCst;
            if p == "loading" {
                m.fetch_max(n.fetch_add(1, SeqCst) + 1, SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
            } else if p == "loaded" {
                n.fetch_sub(1, SeqCst);
            }
            false
        })
    })));
    let start = Arc::new(tokio::sync::Barrier::new(16));
    let mut loads = Vec::new();
    for author in first..first + 16 {
        let (graph, start) = (app.graph.clone(), start.clone());
        loads.push(tokio::spawn(async move {
            start.wait().await;
            served_followers(&graph, author).await
        }));
    }
    for load in loads {
        load.await.unwrap();
    }
    app.graph.set_seam(None);
    let peak = peak.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(peak, 4, "follower loads reading the database at once");
}

/// A write that panics answers 500, and its guard is released: the next load is cached.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn panicking_write_answers_500_and_releases_its_guard() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    let rebuilds = "sn_graph_bitmap_rebuilds_total";
    app.graph.set_seam(Some(Arc::new(|p| {
        Box::pin(async move {
            assert!(p != "written", "a write panicked");
            false
        })
    })));
    let (router, f, s) = (app.router.clone(), fan.clone(), star.id);
    let answer = tokio::spawn(async move { put_follow(&router, &f, s).await.status }).await;
    app.graph.set_seam(None);
    assert!(
        matches!(answer, Ok(500)),
        "the handler did not answer 500: {answer:?}"
    );
    served_followers(&app.graph, star.id).await;
    let before = counter(&app.metrics, rebuilds);
    assert_eq!(
        served_followers(&app.graph, star.id).await,
        table_followers(&app.db.owner, star.id).await
    );
    assert_eq!(
        counter(&app.metrics, rebuilds),
        before,
        "the key stayed uncacheable after the panic"
    );
}

/// A load made entirely while a follow is in flight (held before its commit) is not cached:
/// the first load after the follow rebuilds the bitmap.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_during_a_write_is_not_cached() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    let other = seed(&app, "other").await;
    assert_eq!(follow(&app, &other, &star).await.status, 200);
    let rebuilds = "sn_graph_bitmap_rebuilds_total";
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph.set_seam(Some(hold_at(
        "committing",
        reached.clone(),
        release.clone(),
    )));
    let (router, f, s) = (app.router.clone(), fan.clone(), star.id);
    let writer = tokio::spawn(async move { put_follow(&router, &f, s).await.status });
    reached.notified().await;
    served_followers(&app.graph, star.id).await;
    release.notify_one();
    assert_eq!(writer.await.unwrap(), 200);
    app.graph.set_seam(None);
    let before = counter(&app.metrics, rebuilds);
    assert_eq!(
        served_followers(&app.graph, star.id).await,
        table_followers(&app.db.owner, star.id).await
    );
    assert_eq!(
        counter(&app.metrics, rebuilds),
        before + 1,
        "the load made while the follow was in flight was cached"
    );
}

/// A load that read the table before a follow began and inserts after the follow's guard
/// dropped is discarded by the version: the served followers include the follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_read_before_a_write_is_discarded() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let star = seed(&app, "star").await;
    let fan = seed(&app, "fan").await;
    let other = seed(&app, "other").await;
    assert_eq!(follow(&app, &other, &star).await.status, 200);
    let (reached, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    app.graph
        .set_seam(Some(hold_at("loaded", reached.clone(), release.clone())));
    let (graph, s) = (app.graph.clone(), star.id);
    let load = tokio::spawn(async move { served_followers(&graph, s).await });
    reached.notified().await;
    assert_eq!(follow(&app, &fan, &star).await.status, 200);
    release.notify_one();
    assert_eq!(load.await.unwrap().len(), 1);
    app.graph.set_seam(None);
    assert_eq!(
        served_followers(&app.graph, star.id).await,
        table_followers(&app.db.owner, star.id).await,
        "a load that read before the follow was cached after it"
    );
}

/// A notification's post id is positive or absent, so the dedup key's 0 stands for no post only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notification_post_id_is_positive() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let user = seed(&app, "user").await;
    let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO notifications (id, user_id, kind, post_id) VALUES (1, {}, 1, 0)",
        user.id
    )))
    .execute(&app.db.owner)
    .await;
    assert!(
        matches!(&refused, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("23514")),
        "a notification with post id 0 was stored: {refused:?}"
    );
}

/// The first load of a bitmap that reads the table while a follow or an unfollow waits 30 ms
/// before its commit never caches the old state: 300 follows and 300 unfollows, each of an author
/// nobody has loaded yet in that service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_load_racing_slow_commit_never_caches_stale() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let pool = app_pool(&db.name, 8, false).await;
    let app = app(db);
    let fan = seed(&app, "fan").await;
    let first = 7_000_000_000_i64;
    bulk_users(&app, first, 300, "star").await;
    let mut stale = [0u32; 2];
    for (phase, unfollowing) in [(0, false), (1, true)] {
        // A new service per phase, so no author is cached when its round starts.
        let (_, graph, _, router) = build(pool.clone(), &open_rules());
        for star in first..first + 300 {
            let reached = Arc::new(tokio::sync::Notify::new());
            graph.set_seam(Some(pause_at(
                "committing",
                reached.clone(),
                Duration::from_millis(30),
            )));
            let (r, f) = (router.clone(), fan.clone());
            let writer = tokio::spawn(async move {
                if unfollowing {
                    delete_follow(&r, &f, star).await.status
                } else {
                    put_follow(&r, &f, star).await.status
                }
            });
            reached.notified().await;
            served_followers(&graph, star).await;
            assert_eq!(writer.await.unwrap(), if unfollowing { 204 } else { 200 });
            graph.set_seam(None);
            if served_followers(&graph, star).await != table_followers(&app.db.owner, star).await {
                stale[phase] += 1;
            }
        }
    }
    assert_eq!(
        stale,
        [0, 0],
        "stale bitmaps cached after follows and after unfollows"
    );
}

/// A load of an author with three pages of followers and one more, paused 2 s after each full
/// page, on a pool with the deployed 5 s statement timeout and 30 s idle in transaction timeout:
/// the load takes over 5 s, every page is its own statement under the limit, and it serves the
/// table's followers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_longer_than_the_statement_timeout_reads_every_page() {
    let _slot = db_slot_alone().await;
    let db = sn_db::db_or_skip!();
    let options =
        sqlx::postgres::PgConnectOptions::from_str(&std::env::var("SN_TEST_DATABASE_URL").unwrap())
            .unwrap()
            .username("snd_app_test")
            .password("snd_test")
            .database(&db.name)
            .options([
                ("statement_timeout", "5000ms"),
                ("idle_in_transaction_session_timeout", "30000ms"),
            ]);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    let app = app(db);
    let graph = build(pool, &open_rules()).1;
    let author = seed(&app, "star").await;
    let page = sn_graph::FOLLOWER_PAGE_ROWS;
    let first = 7_200_000_000_i64;
    bulk_users(&app, first, 3 * page + 1, "fan").await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id)              SELECT g, {} FROM generate_series({first}, {}) g",
            author.id,
            first + 3 * page
        ),
    )
    .await;
    let pages = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let p = pages.clone();
    graph.set_seam(Some(Arc::new(move |point| {
        let p = p.clone();
        Box::pin(async move {
            if point == "page" {
                p.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            false
        })
    })));
    let started = Instant::now();
    let served = served_followers(&graph, author.id).await;
    let took = started.elapsed();
    graph.set_seam(None);
    assert_eq!(
        pages.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "full pages read before the last"
    );
    assert!(took > Duration::from_secs(5), "the load took {took:?}");
    assert_eq!(served.len(), usize::try_from(3 * page + 1).unwrap());
    assert_eq!(served, table_followers(&app.db.owner, author.id).await);
}

/// A body that is a JSON array of the fields in order is refused: bodies are objects.
#[tokio::test]
async fn array_body_400() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let u = seed(&app, "arr").await;
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/notifications/read",
            Some(&json!(["1"])),
            Some(&u.sid),
        ),
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
}
