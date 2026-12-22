//! The in app report (DESIGN 4.4.3 "Safety", PRD R41, THREAT-MODEL section 6 and T31).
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
use sn_core::{EngagementKind, Id, SocialEvent};
use support::*;

/// A message report body.
fn message_body(conversation: i64, seq: Value, plaintext: Value) -> Value {
    json!({
        "target_type": "message",
        "target_id": null,
        "category": "illegal_threat",
        "explanation": "",
        "conversation_id": conversation.to_string(),
        "message_seq": seq,
        "message_plaintext": plaintext,
    })
}

#[tokio::test]
async fn report_needs_visible_target() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let public = seed(&app, "public").await;
    let private = seed(&app, "private").await;
    exec(
        &app,
        &format!(
            "UPDATE users SET is_private = true WHERE id = {}",
            private.id
        ),
    )
    .await;
    let followed = seed(&app, "followed").await;
    exec(
        &app,
        &format!(
            "UPDATE users SET is_private = true WHERE id = {}",
            followed.id
        ),
    )
    .await;
    follow(&app, &me, &followed).await;
    let blocker = seed(&app, "blocker").await;
    block(&app, &blocker, &me).await;
    let blocked = seed(&app, "blocked").await;
    block(&app, &me, &blocked).await;
    let suspended = seed_with(
        &app,
        "suspended",
        Opts {
            private: false,
            state: 1,
        },
    )
    .await;

    let visible_post = post(&app, &public).await;
    let followed_post = post(&app, &followed).await;
    let own_waiting = post_with(&app, &me, 1, 0).await;
    let story = post_with(&app, &public, 4, 1).await;
    let comment = comment_with(&app, visible_post, &public, 1).await;
    let comment_by_blocked = comment_with(&app, visible_post, &blocked, 1).await;
    let own_comment = comment_with(&app, visible_post, &me, 1).await;
    let expired = post_with(&app, &public, 4, 1).await;
    exec(
        &app,
        &format!("UPDATE posts SET expires_at = now() - interval '1 s' WHERE id = {expired}"),
    )
    .await;
    let ok = [
        ("post", visible_post),
        ("post", followed_post),
        ("post", own_waiting),
        ("post", story),
        ("comment", comment),
        ("comment", own_comment),
        ("user", public.id),
        ("user", private.id),
        ("user", me.id),
    ];
    for (t, id) in ok {
        let r = report(&app, &me, &report_body(t, id)).await;
        assert_eq!(r.status, 201, "{t} {id}: {}", r.body);
        let row = report_row(&app, r.id()).await;
        assert_eq!(row["source"], 1);
        assert_eq!(row["reporter_id"], me.id);
        assert_eq!(row["target_id"], id);
    }
    let row = report_row(
        &app,
        report(&app, &me, &report_body("comment", comment))
            .await
            .id(),
    )
    .await;
    assert_eq!(row["target_type"], 2);
    assert_eq!(row["target_owner_id"], public.id);

    let private_post = post(&app, &private).await;
    let blocker_post = post(&app, &blocker).await;
    let blocked_post = post(&app, &blocked).await;
    let suspended_post = post(&app, &suspended).await;
    let waiting = post_with(&app, &public, 1, 0).await;
    let removed = post_with(&app, &public, 1, 2).await;
    let failed = post_with(&app, &public, 1, 4).await;
    let deleted = post_with(&app, &public, 1, 3).await;
    let removed_comment = comment_with(&app, visible_post, &public, 2).await;
    let comment_by_suspended = comment_with(&app, visible_post, &suspended, 1).await;
    let comment_on_private = comment_with(&app, private_post, &private, 1).await;
    // A comment is read only on a published post, even by the post's author (sn-social's
    // comment read rule), so the author cannot report one on their own waiting, removed or
    // deleted post either.
    let own_removed = post_with(&app, &me, 1, 2).await;
    let own_deleted = post_with(&app, &me, 1, 3).await;
    let on_own_waiting = comment_with(&app, own_waiting, &public, 1).await;
    let on_own_removed = comment_with(&app, own_removed, &public, 1).await;
    let on_own_deleted = comment_with(&app, own_deleted, &public, 1).await;
    let refused = [
        ("post", private_post),
        ("post", blocker_post),
        ("post", blocked_post),
        ("post", suspended_post),
        ("post", waiting),
        ("post", removed),
        ("post", failed),
        ("post", deleted),
        ("post", expired),
        ("post", 999),
        ("comment", removed_comment),
        ("comment", comment_by_suspended),
        ("comment", comment_by_blocked),
        ("comment", comment_on_private),
        ("comment", on_own_waiting),
        ("comment", on_own_removed),
        ("comment", on_own_deleted),
        ("comment", visible_post),
        ("comment", 999),
        ("user", blocker.id),
        ("user", blocked.id),
        ("user", suspended.id),
        ("user", 999),
    ];
    let before = scalar_i64(&app, "SELECT count(*) FROM reports").await;
    for (t, id) in refused {
        let r = report(&app, &me, &report_body(t, id)).await;
        assert_eq!(r.status, 404, "{t} {id}: {}", r.body);
        assert_eq!(r.code(), "not_found");
    }
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM reports").await,
        before
    );

    // Signed out: 401, nothing stored.
    let r = send(
        &app.router,
        request(
            "POST",
            "/api/v1/reports",
            Some(&report_body("post", visible_post)),
            None,
        ),
    )
    .await;
    assert_eq!(r.status, 401);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM reports").await,
        before
    );
}

#[tokio::test]
async fn message_report_needs_membership() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let conversation = 77_000;
    let body = message_body(conversation, json!(5), json!("you will regret this"));
    // Not a member: 404 like a missing conversation, nothing stored.
    let r = report(&app, &me, &body).await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
    // A member of another conversation is not a member of this one.
    app.chat.join(me.id, conversation + 1, 1);
    app.chat.sent(conversation + 1, 5, None);
    app.chat.sent(conversation, 5, None);
    assert_eq!(report(&app, &me, &body).await.status, 404);
    app.chat.join(me.id, conversation, 1);
    let r = report(&app, &me, &body).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let row = report_row(&app, r.id()).await;
    assert_eq!(row["target_type"], 4);
    assert_eq!(row["target_id"], Value::Null);
    assert_eq!(row["target_owner_id"], Value::Null);
    assert_eq!(row["conversation_id"], conversation);
    assert_eq!(row["message_seq"], 5);
    assert_eq!(row["message_plaintext"], "you will regret this");
    // The envelope was not retained: nothing of it is copied.
    assert_eq!(row["message_sender_device"], Value::Null);
    assert_eq!(row["message_epoch"], Value::Null);
    let retained: bool =
        sqlx::query_scalar("SELECT message_ciphertext IS NOT NULL FROM reports WHERE id = $1")
            .bind(r.id())
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert!(!retained);
}

/// A member reports only a message one of their devices could read: sent, and at or after the
/// first seq of a device of theirs. Anything else answers 404 as for a non member, with nothing
/// written (THREAT-MODEL section 6, row Message envelope).
#[tokio::test]
async fn message_report_needs_a_readable_seq() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let conversation = 66_000;
    app.chat.join(me.id, conversation, 10);
    app.chat.sent(conversation, 12, None);
    app.chat
        .sent(conversation, 9, Some(envelope(1, None, 1, vec![1])));
    // An unreadable message answers byte for byte what a missing post does, so a report tells
    // nobody which seqs exist.
    let missing = report(&app, &me, &report_body("post", 1)).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let raw = |r: &Resp| {
        (
            serde_json::to_vec(&r.body).unwrap(),
            r.headers.get("content-length").cloned(),
            r.headers.get("content-type").cloned(),
        )
    };
    // Before the reporter's device joined, never sent, or not a seq at all.
    for seq in [9, 13, 1_000, 0] {
        let r = report(
            &app,
            &me,
            &message_body(conversation, json!(seq), json!("text")),
        )
        .await;
        assert_eq!(r.status, 404, "seq {seq}: {}", r.body);
        assert_eq!(raw(&r), raw(&missing), "seq {seq}");
    }
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
    // From the device's first seq on, up to the last sent.
    for seq in [10, 12] {
        let r = report(
            &app,
            &me,
            &message_body(conversation, json!(seq), json!("text")),
        )
        .await;
        assert_eq!(r.status, 201, "seq {seq}: {}", r.body);
    }
}

#[tokio::test]
async fn message_report_copies_envelope() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let conversation = 88_000;
    let sender = seed(&app, "sender").await;
    app.chat.join(me.id, conversation, 1);
    let body_bytes = vec![0u8, 1, 2, 250, 251, 255];
    app.chat.sent(
        conversation,
        9,
        Some(envelope(4_242, Some(sender.id), 3, body_bytes.clone())),
    );
    app.chat.sent(conversation, 10, None);
    app.chat
        .sent(conversation, 11, Some(envelope(4_243, None, 3, vec![7])));
    let mut rx = app.bus.subscribe();
    let r = report(
        &app,
        &me,
        &message_body(conversation, json!(9), json!("plain")),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let row: (Option<i64>, Option<i64>, Option<Vec<u8>>, Option<String>) = sqlx::query_as(
        "SELECT message_sender_device, message_epoch, message_ciphertext, message_plaintext \
         FROM reports WHERE id = $1",
    )
    .bind(r.id())
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            Some(4_242),
            Some(3),
            Some(body_bytes),
            Some("plain".to_owned())
        )
    );
    // The sender's user is the owner, so a statement of reasons can reach them; the reporter
    // learns nothing of it, and nothing goes on the bus.
    assert_eq!(report_row(&app, r.id()).await["target_owner_id"], sender.id);
    assert!(events(&mut rx).is_empty());
    // A readable seq whose envelope is gone copies nothing and names no owner.
    let r = report(
        &app,
        &me,
        &message_body(conversation, json!(10), json!("plain")),
    )
    .await;
    assert_eq!(r.status, 201);
    let row = report_row(&app, r.id()).await;
    assert_eq!(row["message_sender_device"], Value::Null);
    assert_eq!(row["target_owner_id"], Value::Null);
    // An envelope whose device no longer names a user keeps the device and names no owner.
    let r = report(
        &app,
        &me,
        &message_body(conversation, json!(11), json!("plain")),
    )
    .await;
    assert_eq!(r.status, 201);
    let row = report_row(&app, r.id()).await;
    assert_eq!(row["message_sender_device"], 4_243);
    assert_eq!(row["target_owner_id"], Value::Null);
}

#[tokio::test]
async fn report_leaves_no_event_row() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    exec(&app, "SELECT ensure_event_partitions()").await;
    let log = sn_events::EventLog::new(
        app.db.app.clone(),
        &sn_core::Config::for_tests().feed,
        sn_core::Metrics::new(),
    );
    let mut rx = app.bus.subscribe();
    let listener = log.spawn_listener(app.bus.subscribe());
    let me = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let p = post(&app, &author).await;
    let c = comment_with(&app, p, &author, 1).await;
    for (t, id) in [("post", p), ("comment", c), ("user", author.id)] {
        assert_eq!(report(&app, &me, &report_body(t, id)).await.status, 201);
    }
    // The route takes no request id.
    let mut with_request = report_body("post", p);
    with_request["request_id"] = json!("0123456789abcdef0123456789abcdef");
    assert_eq!(report(&app, &me, &with_request).await.status, 400);

    // Each report is an engagement on the bus, after its commit, with no request id.
    let seen: Vec<(Option<i64>, i64, Option<[u8; 16]>)> = events(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            SocialEvent::Engaged {
                viewer_id,
                post_id,
                author_id,
                kind: EngagementKind::Report,
                request_id,
            } => {
                assert_eq!(viewer_id, me.id());
                Some((post_id.map(Id::as_i64), author_id.as_i64(), request_id))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        [
            (Some(p), author.id, None),
            (None, author.id, None),
            (None, author.id, None)
        ]
    );
    // The event log hears them and stores nothing.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    log.flush_now().await;
    listener.abort();
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM engagement_events").await,
        0
    );
}

#[tokio::test]
async fn report_body_is_validated_before_the_rate_rule() {
    let _slot = db_slot().await;
    let mut rules = open_rules();
    for r in &mut rules {
        if r.action == sn_core::RateAction::Report {
            r.per_hour = 1;
            r.burst = 1;
        }
    }
    let app = app_with(sn_db::db_or_skip!(), &rules).await;
    let me = seed(&app, "reporter").await;
    let p = post(&app, &me).await;
    app.chat.members.lock().unwrap().insert((me.id, 5));
    let good = report_body("post", p);
    let with = |key: &str, v: Value| {
        let mut b = good.clone();
        b[key] = v;
        b
    };
    let msg = |seq: Value, text: Value| message_body(5, seq, text);
    let cases = [
        with("target_type", json!("unknown")),
        with("target_type", json!("posts")),
        with("target_id", Value::Null),
        with("category", json!("terms")),
        with("explanation", json!("a".repeat(5_001))),
        with("explanation", json!("\u{0}")),
        with("conversation_id", json!("5")),
        with("message_seq", json!(1)),
        with("message_plaintext", json!("x")),
        msg(json!(-1), json!("x")),
        msg(Value::Null, json!("x")),
        msg(json!(1), Value::Null),
        msg(json!(1), json!("")),
        msg(json!(1), json!(" ")),
        msg(json!(1), json!("a\u{0}")),
        msg(json!(1), json!("a".repeat(20_001))),
        {
            let mut m = msg(json!(1), json!("x"));
            m["target_id"] = json!(p.to_string());
            m
        },
    ];
    for body in &cases {
        let r = report(&app, &me, body).await;
        assert_eq!(r.status, 422, "{body}: {}", r.body);
        assert_eq!(r.code(), "validation_failed");
    }
    // Ids are strings, as everywhere in the API.
    assert_eq!(
        report(&app, &me, &with("target_id", json!(p))).await.status,
        400
    );
    // Nothing was spent: the one report the rule admits still passes, and the next is refused.
    let r = report(&app, &me, &with("explanation", json!("a".repeat(5_000)))).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let r = report(&app, &me, &good).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    assert_eq!(
        counter(&app.metrics, "sn_rate_limited_total{action=\"report\"}"),
        1
    );
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 1);
}

#[tokio::test]
async fn report_rate_limited_per_user() {
    let _slot = db_slot().await;
    let app = app_with(sn_db::db_or_skip!(), &real_rules()).await;
    let me = seed(&app, "reporter").await;
    let other = seed(&app, "other").await;
    let p = post(&app, &other).await;
    // The report rule admits a burst of 10 per user.
    for _ in 0..10 {
        assert_eq!(report(&app, &me, &report_body("post", p)).await.status, 201);
    }
    let r = report(&app, &me, &report_body("post", p)).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    // Another user has their own budget.
    assert_eq!(
        report(&app, &other, &report_body("post", p)).await.status,
        201
    );
}

#[tokio::test]
async fn a_report_whose_reporter_is_purged_meanwhile_answers_401() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let p = post(&app, &author).await;
    // The purge holds the reporter's row while the report starts, then deletes it.
    let mut purge = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(me.id)
        .execute(&mut *purge)
        .await
        .unwrap();
    let router = app.router.clone();
    let sid = me.sid.clone();
    let body = report_body("post", p);
    let pending = tokio::spawn(async move {
        send(
            &router,
            request("POST", "/api/v1/reports", Some(&body), Some(&sid)),
        )
        .await
    });
    // Wait until the report waits on the row.
    for _ in 0..500 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE NOT l.granted AND a.datname = current_database())",
        )
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(me.id)
        .execute(&mut *purge)
        .await
        .unwrap();
    purge.commit().await.unwrap();
    let r = pending.await.unwrap();
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(r.code(), "unauthenticated");
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
}

/// The visibility of a target is decided by the insert itself, in one snapshot taken when the
/// insert runs: a block committed while the report waits leaves nothing stored.
#[tokio::test]
async fn a_block_committed_while_a_report_waits_refuses_it() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let author = seed(&app, "author").await;
    let p = post(&app, &author).await;
    // Another transaction holds every insert into reports back.
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE reports IN SHARE MODE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let router = app.router.clone();
    let sid = me.sid.clone();
    let body = report_body("post", p);
    let pending = tokio::spawn(async move {
        send(
            &router,
            request("POST", "/api/v1/reports", Some(&body), Some(&sid)),
        )
        .await
    });
    waiters(&app, 1).await;
    block(&app, &author, &me).await;
    holder.commit().await.unwrap();
    let r = pending.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
}

/// A report by a request that passed the session layer before the deletion request committed
/// stores nothing: the reporter's state is read under the reporter's row lock, held here as the
/// deletion request holds it while the request waits.
#[tokio::test]
async fn a_report_in_flight_when_the_account_goes_pending_stores_nothing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let me = seed(&app, "reporter").await;
    let other = seed(&app, "other").await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(me.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let body = report_body("user", other.id);
    let ask = report(&app, &me, &body);
    let flip = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query(
            "UPDATE users SET state = 2, deletion_due_at = now() + interval '30 days' \
             WHERE id = $1",
        )
        .bind(me.id)
        .execute(&mut *holder)
        .await
        .unwrap();
        holder.commit().await.unwrap();
    };
    let (r, ()) = tokio::join!(ask, flip);
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM reports").await,
        0,
        "a pending account reported"
    );
}
