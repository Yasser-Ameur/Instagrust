#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! `no_existence_leak` (THREAT-MODEL section 9, rule of section 6): an object the viewer may not
//! see answers exactly as an object that does not exist, so a response never tells a hidden,
//! private, foreign, removed or denied object from a missing one. Each case sends two requests
//! as one viewer, one at the hidden object and one at an id nobody ever created, and compares the
//! status, the body bytes and the whole set of headers, names and values, less the date and the
//! request id.
//!
//! An export id of another user is the same 404 as an id nothing was created under.

mod common;
mod hard;

use common::*;
use hard::*;
use serde_json::{Value, json};

/// The headers that legitimately differ between two answers of one server: the clock and the id
/// of the request. Every other header, by name and value, must be equal between the answer for a
/// hidden object and the answer for a missing one.
const VARYING: [&str; 2] = ["date", "x-request-id"];

type Seen = (u16, Vec<u8>, Vec<(String, Vec<u8>)>);

/// What a client or a cache can see of an answer: the status, the body bytes and every header,
/// names and values, less `VARYING`. Sorted, so the order a server happens to write them in is
/// not a difference.
fn seen(resp: &Resp) -> Seen {
    let mut headers: Vec<(String, Vec<u8>)> = resp
        .headers
        .iter()
        .filter(|(name, _)| !VARYING.contains(&name.as_str()))
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect();
    headers.sort();
    (resp.status, resp.bytes.clone(), headers)
}

struct World {
    env: Env,
    olga: Person,
    pia: Person,
    bob: Person,
    sam: Person,
    fay: Person,
    /// An id nothing was ever created under.
    nothing: i64,
}

/// One request at a hidden object and the same request at an id nobody created, by one viewer.
struct Case {
    label: String,
    sid: String,
    method: &'static str,
    hidden: String,
    missing: String,
    hidden_body: Option<Value>,
    missing_body: Option<Value>,
}

fn case(
    label: &str,
    sid: &str,
    method: &'static str,
    hidden: String,
    missing: String,
    body: Option<Value>,
) -> Case {
    Case {
        label: label.to_owned(),
        sid: sid.to_owned(),
        method,
        hidden,
        missing,
        hidden_body: body.clone(),
        missing_body: body,
    }
}

async fn world(label: &str) -> Option<World> {
    let env = Env::new(label).await?;
    let app = env.app();
    let olga = person(app, "olga").await;
    let pia = person(app, "pia").await;
    let bob = person(app, "bob").await;
    let sam = person(app, "sam").await;
    let fay = person(app, "fay").await;
    env.make_private(&pia).await;
    env.follow(&fay, &pia).await;
    // Olga and Pia block Bob: for Bob they are hidden.
    env.block(&olga, &bob).await;
    env.block(&pia, &bob).await;
    let nothing = env.next_id();
    Some(World {
        env,
        olga,
        pia,
        bob,
        sam,
        fay,
        nothing,
    })
}

fn report_of(kind: &str, id: i64) -> Value {
    json!({"target_type": kind, "target_id": id.to_string(),
        "category": "terms_spam", "explanation": "spam"})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hidden_private_foreign_and_denied_objects_answer_as_missing_ones() {
    let Some(w) = world("leak_objects").await else {
        return;
    };
    let nothing = w.nothing;
    let mut cases: Vec<Case> = Vec::new();
    // Profiles and lists of a user who blocked the viewer, and of a private user the viewer does
    // not follow (a private profile is itself visible; its lists and posts are not).
    for (viewer, owner, name, why) in [
        (&w.bob, &w.olga, "olga", "the owner blocked the viewer"),
        (&w.sam, &w.pia, "pia", "private, not followed"),
    ] {
        if why.starts_with("the owner") {
            cases.push(case(
                &format!("profile, {why}"),
                &viewer.sid,
                "GET",
                format!("/api/v1/users/by-username/{name}"),
                "/api/v1/users/by-username/nobody_at_all".to_owned(),
                None,
            ));
        }
        for tail in [
            "followers",
            "following",
            "stories",
            "posts?kind=grid",
            "posts?kind=reels",
        ] {
            cases.push(case(
                &format!("{tail}, {why}"),
                &viewer.sid,
                "GET",
                format!("/api/v1/users/{}/{tail}", owner.id),
                format!("/api/v1/users/{nothing}/{tail}"),
                None,
            ));
        }
    }
    // Posts the viewer cannot see.
    let public_post = w.env.post(&w.olga, 1, 1, false).await;
    let private_post = w.env.post(&w.pia, 1, 1, false).await;
    let processing = w.env.post(&w.olga, 1, 0, false).await;
    let removed = w.env.post(&w.olga, 1, 2, false).await;
    let deleted = w.env.post(&w.olga, 1, 3, false).await;
    let expired_story = w.env.post(&w.olga, 4, 1, true).await;
    for (label, post, sid) in [
        (
            "post of a user who blocked the viewer",
            public_post,
            &w.bob.sid,
        ),
        (
            "post of a private user, not followed",
            private_post,
            &w.sam.sid,
        ),
        ("post still processing", processing, &w.sam.sid),
        ("post removed by a moderator", removed, &w.sam.sid),
        ("deleted post", deleted, &w.sam.sid),
        ("story past its expiry", expired_story, &w.sam.sid),
        ("deleted post, as its own author", deleted, &w.olga.sid),
        (
            "story past its expiry, as its own author",
            expired_story,
            &w.olga.sid,
        ),
    ] {
        cases.push(case(
            label,
            sid,
            "GET",
            format!("/api/v1/posts/{post}"),
            format!("/api/v1/posts/{nothing}"),
            None,
        ));
        cases.push(case(
            &format!("{label}, comments"),
            sid,
            "GET",
            format!("/api/v1/posts/{post}/comments"),
            format!("/api/v1/posts/{nothing}/comments"),
            None,
        ));
        cases.push(case(
            &format!("{label}, like"),
            sid,
            "PUT",
            format!("/api/v1/posts/{post}/like"),
            format!("/api/v1/posts/{nothing}/like"),
            Some(json!({"request_id": null})),
        ));
        cases.push(case(
            &format!("{label}, comment"),
            sid,
            "POST",
            format!("/api/v1/posts/{post}/comments"),
            format!("/api/v1/posts/{nothing}/comments"),
            Some(json!({"body": "hello", "request_id": null})),
        ));
        let mut report = case(
            &format!("{label}, report"),
            sid,
            "POST",
            "/api/v1/reports".to_owned(),
            "/api/v1/reports".to_owned(),
            None,
        );
        report.hidden_body = Some(report_of("post", post));
        report.missing_body = Some(report_of("post", nothing));
        cases.push(report);
    }
    // Comments the viewer cannot see.
    let comment = w.env.comment(public_post, &w.olga).await;
    let private_comment = w.env.comment(private_post, &w.pia).await;
    for (label, id, sid) in [
        ("comment under a hidden post", comment, &w.bob.sid),
        ("comment under a private post", private_comment, &w.sam.sid),
    ] {
        cases.push(case(
            label,
            sid,
            "DELETE",
            format!("/api/v1/comments/{id}"),
            format!("/api/v1/comments/{nothing}"),
            None,
        ));
    }
    // A follow, a block, a mute and a report aimed at a user who blocked the viewer.
    let olga = w.olga.id;
    for (label, method, tail) in [
        ("follow", "PUT", "users/{}/follow"),
        ("block", "PUT", "me/blocks/{}"),
        ("mute", "PUT", "me/mutes/{}"),
    ] {
        cases.push(case(
            &format!("{label} of a user who blocked the viewer"),
            &w.bob.sid,
            method,
            format!("/api/v1/{}", tail.replace("{}", &olga.to_string())),
            format!("/api/v1/{}", tail.replace("{}", &nothing.to_string())),
            Some(json!({})),
        ));
    }
    let mut report = case(
        "report of a user who blocked the viewer",
        &w.bob.sid,
        "POST",
        "/api/v1/reports".to_owned(),
        "/api/v1/reports".to_owned(),
        None,
    );
    report.hidden_body = Some(report_of("user", olga));
    report.missing_body = Some(report_of("user", nothing));
    cases.push(report);

    // The export of another user, and an id that is no number.
    let exported = call(
        w.env.app(),
        "POST",
        "/api/v1/me/export",
        Some(&w.olga.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(exported.status, 202, "{}", exported.text());
    let export_id = exported.json()["export_id"].as_str().unwrap().to_owned();
    for (label, id) in [
        ("export of another user", export_id.clone()),
        ("export id that is not a number", "nope".to_owned()),
    ] {
        cases.push(case(
            label,
            &w.sam.sid,
            "GET",
            format!("/api/v1/me/export/{id}"),
            format!("/api/v1/me/export/{nothing}"),
            None,
        ));
    }
    let app = w.env.app();
    let mut wrong = Vec::new();
    for c in &cases {
        let hidden = call(
            app,
            c.method,
            &c.hidden,
            Some(&c.sid),
            c.hidden_body.clone(),
        )
        .await;
        let missing = call(
            app,
            c.method,
            &c.missing,
            Some(&c.sid),
            c.missing_body.clone(),
        )
        .await;
        if missing.status != 404 {
            wrong.push(format!(
                "{}: the probe itself is wrong, a missing id answers {} {}",
                c.label,
                missing.status,
                missing.text()
            ));
        }
        if seen(&hidden) != seen(&missing) {
            wrong.push(format!(
                "{}: hidden {} {}  missing {} {}",
                c.label,
                hidden.status,
                hidden.text(),
                missing.status,
                missing.text()
            ));
        }
    }
    let _ = (&w.fay, &w.pia);
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A key package claim, the route that names a user and answers with someone's keys: a user who
/// blocked the caller, a private user the caller does not follow and a user with no usable device
/// answer as a user who does not exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_key_package_claim_answers_alike_for_every_denial() {
    let Some(w) = world("leak_claim").await else {
        return;
    };
    let app = w.env.app();
    // The target with an active device that holds a key package, to be sure that the denial is
    // the relationship and not the missing stock.
    let target = person(app, "target").await;
    let _device = device(app, &target, "phone").await;
    let claim = |sid: &str, id: i64| {
        let sid = sid.to_owned();
        async move {
            call(
                app,
                "POST",
                &format!("/api/v1/users/{id}/key-packages/claim"),
                Some(&sid),
                Some(json!({})),
            )
            .await
        }
    };
    let missing = claim(&w.bob.sid, w.nothing).await;
    assert_eq!(missing.status, 404, "{}", missing.text());
    for (label, sid, id) in [
        ("blocked by the target", &w.bob.sid, w.olga.id),
        ("private, not followed", &w.sam.sid, w.pia.id),
        ("a user with no device", &w.sam.sid, w.olga.id),
    ] {
        let resp = claim(sid, id).await;
        assert_eq!(seen(&resp), seen(&missing), "{label}: {}", resp.text());
    }
    // A minor with a device, claimed by an adult they do not follow.
    let kid = person_born(app, "kid", &minor_month()).await;
    let _kids_device = device(app, &kid, "phone").await;
    let resp = claim(&w.sam.sid, kid.id).await;
    assert_eq!(
        seen(&resp),
        seen(&missing),
        "a minor who does not follow the caller"
    );
    // The same target, blocked: the target blocks the caller.
    w.env.block(&target, &w.sam).await;
    let resp = claim(&w.sam.sid, target.id).await;
    assert_eq!(
        seen(&resp),
        seen(&missing),
        "blocked by a target with devices"
    );
    // The directory of devices follows the same rule.
    let dir_missing = call(
        app,
        "GET",
        &format!("/api/v1/users/{}/devices", w.nothing),
        Some(&w.sam.sid),
        None,
    )
    .await;
    let dir_hidden = call(
        app,
        "GET",
        &format!("/api/v1/users/{}/devices", target.id),
        Some(&w.sam.sid),
        None,
    )
    .await;
    assert_eq!(
        seen(&dir_hidden),
        seen(&dir_missing),
        "the device directory"
    );
    w.env.finish().await;
}

/// Things that belong to someone else, named by id: a conversation the caller is not in, a device
/// of another user, an upload, a medium, a session, a notice status with a wrong token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn foreign_objects_answer_as_missing_ones() {
    let Some(w) = world("leak_foreign").await else {
        return;
    };
    let app = w.env.app();
    let owner = person(app, "owner_of_things").await;
    let owners_device = device(app, &owner, "phone").await;
    // A conversation the viewer is not a member of.
    let conversation = w.env.next_id();
    w.env
        .exec(&format!(
            "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by) \
             VALUES ({conversation}, '\\x{}', true, '\\x{}', {}); \
             INSERT INTO conversation_members (conversation_id, user_id, state) \
             VALUES ({conversation}, {}, 1), ({conversation}, {}, 1)",
            "ab".repeat(16),
            "cd".repeat(16),
            owner.id,
            owner.id,
            w.olga.id
        ))
        .await;
    // An upload of the owner.
    let up = call(
        app,
        "POST",
        "/api/v1/uploads",
        Some(&owner.sid),
        Some(json!({"purpose": "post_image", "byte_size": 1000, "content_type": "image/jpeg"})),
    )
    .await;
    assert_eq!(up.status, 201, "{}", up.text());
    let upload: i64 = up.json()["upload_id"].as_str().unwrap().parse().unwrap();
    let session = w
        .env
        .scalar(&format!(
            "SELECT id FROM sessions WHERE user_id = {} LIMIT 1",
            owner.id
        ))
        .await;
    let nothing = w.nothing;
    let cases: Vec<(&str, &'static str, String, String, Option<Value>)> = vec![
        (
            "conversation",
            "GET",
            format!("/api/v1/conversations/{conversation}"),
            format!("/api/v1/conversations/{nothing}"),
            None,
        ),
        (
            "conversation messages",
            "GET",
            format!("/api/v1/conversations/{conversation}/messages?device_id=1&after_seq=0"),
            format!("/api/v1/conversations/{nothing}/messages?device_id=1&after_seq=0"),
            None,
        ),
        (
            "conversation accept",
            "POST",
            format!("/api/v1/conversations/{conversation}/accept"),
            format!("/api/v1/conversations/{nothing}/accept"),
            Some(json!({})),
        ),
        (
            "conversation decline",
            "POST",
            format!("/api/v1/conversations/{conversation}/decline"),
            format!("/api/v1/conversations/{nothing}/decline"),
            Some(json!({})),
        ),
        (
            "conversation leave",
            "POST",
            format!("/api/v1/conversations/{conversation}/leave"),
            format!("/api/v1/conversations/{nothing}/leave"),
            Some(json!({})),
        ),
        (
            "conversation ack",
            "POST",
            format!("/api/v1/conversations/{conversation}/ack"),
            format!("/api/v1/conversations/{nothing}/ack"),
            Some(json!({"device_id": "1", "seq": 1})),
        ),
        (
            "device welcomes",
            "GET",
            format!("/api/v1/devices/{}/welcomes", owners_device.id),
            format!("/api/v1/devices/{nothing}/welcomes"),
            None,
        ),
        (
            "device pending adds",
            "GET",
            format!("/api/v1/devices/{}/pending-adds", owners_device.id),
            format!("/api/v1/devices/{nothing}/pending-adds"),
            None,
        ),
        (
            "device key package count",
            "GET",
            format!("/api/v1/devices/{}/key-packages/count", owners_device.id),
            format!("/api/v1/devices/{nothing}/key-packages/count"),
            None,
        ),
        (
            "device history",
            "GET",
            format!("/api/v1/devices/{}/history", owners_device.id),
            format!("/api/v1/devices/{nothing}/history"),
            None,
        ),
        (
            "device revocation",
            "DELETE",
            format!("/api/v1/me/devices/{}", owners_device.id),
            format!("/api/v1/me/devices/{nothing}"),
            None,
        ),
        (
            "upload head",
            "HEAD",
            format!("/api/v1/uploads/{upload}"),
            format!("/api/v1/uploads/{nothing}"),
            None,
        ),
        (
            "upload complete",
            "POST",
            format!("/api/v1/uploads/{upload}/complete"),
            format!("/api/v1/uploads/{nothing}/complete"),
            Some(json!({})),
        ),
        (
            "medium",
            "GET",
            format!("/api/v1/media/{upload}"),
            format!("/api/v1/media/{nothing}"),
            None,
        ),
        (
            "session",
            "DELETE",
            format!("/api/v1/me/sessions/{session}"),
            format!("/api/v1/me/sessions/{nothing}"),
            None,
        ),
    ];
    let mut wrong = Vec::new();
    for (label, method, hidden, missing, body) in cases {
        let h = call(app, method, &hidden, Some(&w.sam.sid), body.clone()).await;
        let m = call(app, method, &missing, Some(&w.sam.sid), body).await;
        if m.status != 404 || h.status != m.status || (method != "HEAD" && seen(&h) != seen(&m)) {
            wrong.push(format!(
                "{label}: foreign {} {}  missing {} {}",
                h.status,
                h.text(),
                m.status,
                m.text()
            ));
        }
    }
    // A notice status with a wrong token answers as a notice that does not exist.
    let n = call(
        app,
        "POST",
        "/api/v1/notices",
        None,
        Some(
            json!({"target_url": "https://elsewhere.example/a", "category": "terms_spam",
            "explanation": "This is spam.", "good_faith": true}),
        ),
    )
    .await;
    assert_eq!(n.status, 201, "{}", n.text());
    let receipt = n.json();
    let status_url = receipt["status_url"].as_str().unwrap();
    let id = status_url
        .rsplit('/')
        .next()
        .unwrap()
        .split('#')
        .next()
        .unwrap();
    let wrong_token = call(
        app,
        "GET",
        &format!("/api/v1/notices/{id}?token=wrong"),
        None,
        None,
    )
    .await;
    let unknown = call(
        app,
        "GET",
        &format!("/api/v1/notices/{nothing}?token=wrong"),
        None,
        None,
    )
    .await;
    if seen(&wrong_token) != seen(&unknown) {
        wrong.push(format!(
            "notice status: wrong token {} {}  unknown notice {} {}",
            wrong_token.status,
            wrong_token.text(),
            unknown.status,
            unknown.text()
        ));
    }
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
