//! Instants: who may see and open one, the single open, the author's archive and its jobs, the
//! limits, and the answers that must look alike so that nothing tells an instant that exists from
//! one that does not.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::sync::atomic::Ordering;

use base64::Engine as _;
use serde_json::{Value, json};
use sn_core::Id;
use support::*;

macro_rules! db_app {
    () => {{
        let slot = db_slot().await;
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, app(db).await)
    }};
}

/// `a` and `b` follow each other.
async fn mutual(app: &App, a: &User, b: &User) {
    follow_row(app, a, b).await;
    follow_row(app, b, a).await;
}

/// A ready photo of `who` and the instant made of it; the answer of `POST /me/instants`.
async fn send_instant(app: &App, who: &User, caption: &str) -> Resp {
    let media = app.media.add(who.id(), "instant_image", "ready").await;
    post_json(
        app,
        "/api/v1/me/instants",
        &json!({"media_id": media.to_string(), "caption": caption}),
        who,
    )
    .await
}

async fn instant(app: &App, who: &User) -> i64 {
    let r = send_instant(app, who, "hi").await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.id()
}

async fn open(app: &App, id: i64, who: &User) -> Resp {
    post_json(app, &format!("/api/v1/instants/{id}/open"), &json!({}), who).await
}

async fn tray(app: &App, who: &User) -> Resp {
    get(app, "/api/v1/instants", who).await
}

fn bytes_of(r: &Resp) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(r.body["data"].as_str().expect("a photo in the answer"))
        .unwrap()
}

/// What a caller gets for an instant that does not exist.
async fn missing(app: &App, who: &User) -> Resp {
    open(app, 4_611_686_018_427_387_000, who).await
}

fn same_answer(a: &Resp, b: &Resp) {
    assert_eq!((a.status, &a.body), (b.status, &b.body));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_mutual_followers_see_and_open_an_instant() {
    let (_slot, app) = db_app!();
    let ana = seed_with(
        &app,
        "ana",
        Opts {
            private: true,
            state: 0,
        },
    )
    .await;
    let bob = seed(&app, "bob").await; // mutual
    let carl = seed(&app, "carl").await; // follows ana only
    let dora = seed(&app, "dora").await; // blocked by ana
    let eve = seed(&app, "eve").await; // ana follows eve only
    let finn = seed(&app, "finn").await; // asked to follow ana, still pending
    let gus = seed(&app, "gus").await; // no relation
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &dora).await;
    block(&app, &ana, &dora).await;
    // A block removes the follows in both directions; the rows are put back to show that the
    // block alone hides the instant.
    follow_row(&app, &carl, &ana).await;
    follow_row(&app, &ana, &eve).await;
    exec(
        &app,
        &format!(
            "INSERT INTO follow_requests (requester_id, target_id) VALUES ({}, {})",
            finn.id, ana.id
        ),
    )
    .await;
    let id = instant(&app, &ana).await;
    let nowhere = missing(&app, &gus).await;
    assert_eq!(nowhere.status, 404);
    for who in [&carl, &dora, &eve, &finn, &gus] {
        assert!(tray(&app, who).await.ids().is_empty(), "{}", who.name);
        let r = open(&app, id, who).await;
        same_answer(&r, &nowhere);
    }
    // The author does not see their own instant in the tray, and cannot open it.
    assert!(tray(&app, &ana).await.ids().is_empty());
    same_answer(&open(&app, id, &ana).await, &nowhere);
    // The mutual follower sees one tile and can open it.
    let t = tray(&app, &bob).await;
    assert_eq!(t.status, 200);
    assert_eq!(t.ids(), vec![id]);
    assert_eq!(
        t.headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let item = t.body["items"][0].as_object().unwrap();
    let mut keys: Vec<&str> = item.keys().map(String::as_str).collect();
    keys.sort_unstable();
    // No thumbnail, no hash, no size, no caption: the author and the age only.
    assert_eq!(keys, ["author", "created_at", "expires_at", "id"]);
    assert_eq!(item["author"]["username"], "ana");
    let r = open(&app, id, &bob).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unauthenticated_calls_are_refused_on_every_route() {
    let (_slot, app) = db_app!();
    let routes = [
        ("GET", "/api/v1/instants"),
        ("POST", "/api/v1/instants/1/open"),
        ("PUT", "/api/v1/instants/1/reaction"),
        ("GET", "/api/v1/me/instants"),
        ("POST", "/api/v1/me/instants"),
        ("GET", "/api/v1/me/instants/settings"),
        ("PUT", "/api/v1/me/instants/settings"),
        ("GET", "/api/v1/me/instants/1"),
        ("DELETE", "/api/v1/me/instants/1"),
        ("POST", "/api/v1/me/instants/1/unsend"),
    ];
    for (method, path) in routes {
        let body = json!({});
        let r = send(&app.router, request(method, path, Some(&body), None)).await;
        assert_eq!(r.status, 401, "{method} {path}: {:?}", r.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_instant_opens_once() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cy).await;
    let id = instant(&app, &ana).await;
    let first = open(&app, id, &bob).await;
    assert_eq!(first.status, 200, "{:?}", first.body);
    assert_eq!(
        first
            .headers
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(
        String::from_utf8(bytes_of(&first))
            .unwrap()
            .starts_with("fake-jpeg-")
    );
    assert_eq!(first.body["caption"], "hi");
    assert_eq!(first.body["content_type"], "image/jpeg");
    // The second open, and every one after it, is the answer for an instant that is not there.
    let nowhere = missing(&app, &bob).await;
    for _ in 0..3 {
        same_answer(&open(&app, id, &bob).await, &nowhere);
    }
    assert!(tray(&app, &bob).await.ids().is_empty());
    assert_eq!(app.media.reads.load(Ordering::SeqCst), 1);
    // The other recipient still has theirs.
    assert_eq!(tray(&app, &cy).await.ids(), vec![id]);
    assert_eq!(open(&app, id, &cy).await.status, 200);
    // One row per viewer is what the database keeps.
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
        2
    );
}

/// The refusal of a second open is the same whether or not the photo is still stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_open_is_refused_alike_with_or_without_the_photo() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let kept = instant(&app, &ana).await;
    let gone = instant(&app, &ana).await;
    assert_eq!(open(&app, kept, &bob).await.status, 200);
    assert_eq!(open(&app, gone, &bob).await.status, 200);
    exec(
        &app,
        &format!(
            "UPDATE fake_media SET state = 'deleted' \
             WHERE id = (SELECT media_id FROM instants WHERE id = {gone})"
        ),
    )
    .await;
    // The second open of each is the answer for an instant that is not there.
    let nowhere = missing(&app, &bob).await;
    same_answer(&open(&app, kept, &bob).await, &nowhere);
    same_answer(&open(&app, gone, &bob).await, &nowhere);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_record_comes_before_the_photo() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    // The photo is gone from the store before the open.
    exec(&app, "UPDATE fake_media SET state = 'deleted'").await;
    let first = open(&app, id, &bob).await;
    assert_eq!(first.status, 503, "{:?}", first.body);
    assert!(
        first.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("counts as opened")
    );
    // The failed download counts: it is recorded, and a second open is the plain refusal.
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
        1
    );
    same_answer(&open(&app, id, &bob).await, &missing(&app, &bob).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_sessions_of_one_viewer_open_it_once_between_them() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let second_session = {
        let sid = format!("tok{:040}", 9_000_001u64);
        use sha2::{Digest, Sha256};
        sqlx::query(
            "INSERT INTO sessions (id, user_id, token_hash, expires_at) \
             VALUES ($1, $2, $3, now() + interval '30 days')",
        )
        .bind(app.seeds.next_id().unwrap().as_i64())
        .bind(bob.id)
        .bind(Sha256::digest(sid.as_bytes()).to_vec())
        .execute(&app.db.owner)
        .await
        .unwrap();
        User {
            id: bob.id,
            sid,
            name: "bob2".to_owned(),
        }
    };
    let mut tasks = Vec::new();
    for n in 0..16 {
        let router = app.router.clone();
        let who = if n % 2 == 0 {
            bob.clone()
        } else {
            second_session.clone()
        };
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                request(
                    "POST",
                    &format!("/api/v1/instants/{id}/open"),
                    Some(&json!({})),
                    Some(&who.sid),
                ),
            )
            .await
        }));
    }
    let mut wins = 0;
    for t in tasks {
        let r = t.await.unwrap();
        match r.status {
            200 => wins += 1,
            404 => {}
            other => panic!("unexpected {other}: {:?}", r.body),
        }
    }
    assert_eq!(wins, 1, "exactly one open gets the photo");
    assert_eq!(app.media.reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
        1
    );
}

/// Each condition that hides an instant, applied and undone: the instant is hidden while it holds
/// and the same call shows it again when it does not, so the condition alone is the cause.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_hides_an_instant() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let (a, b) = (ana.id, bob.id);
    let cases: Vec<(&str, String, String)> = vec![
        (
            "a block by the author",
            format!("INSERT INTO blocks (blocker_id, blocked_id) VALUES ({a}, {b})"),
            format!("DELETE FROM blocks WHERE blocker_id = {a}"),
        ),
        (
            "a block by the viewer",
            format!("INSERT INTO blocks (blocker_id, blocked_id) VALUES ({b}, {a})"),
            format!("DELETE FROM blocks WHERE blocker_id = {b}"),
        ),
        (
            "a mute of the author",
            format!("INSERT INTO mutes (muter_id, muted_id) VALUES ({b}, {a})"),
            format!("DELETE FROM mutes WHERE muter_id = {b}"),
        ),
        (
            "the viewer unfollowing",
            format!("DELETE FROM follows WHERE follower_id = {b} AND followee_id = {a}"),
            format!("INSERT INTO follows (follower_id, followee_id) VALUES ({b}, {a})"),
        ),
        (
            "the author unfollowing",
            format!("DELETE FROM follows WHERE follower_id = {a} AND followee_id = {b}"),
            format!("INSERT INTO follows (follower_id, followee_id) VALUES ({a}, {b})"),
        ),
        (
            "a suspended author",
            format!("UPDATE users SET state = 1 WHERE id = {a}"),
            format!("UPDATE users SET state = 0 WHERE id = {a}"),
        ),
        (
            "an author pending deletion",
            format!("UPDATE users SET state = 2 WHERE id = {a}"),
            format!("UPDATE users SET state = 0 WHERE id = {a}"),
        ),
        (
            "a restricted author",
            format!("UPDATE users SET restricted = true WHERE id = {a}"),
            format!("UPDATE users SET restricted = false WHERE id = {a}"),
        ),
        (
            "a restricted viewer",
            format!("UPDATE users SET restricted = true WHERE id = {b}"),
            format!("UPDATE users SET restricted = false WHERE id = {b}"),
        ),
        (
            "the 24 hours past",
            format!("UPDATE instants SET created_at = now() - interval '25 hours' WHERE id = {id}"),
            format!("UPDATE instants SET created_at = now() WHERE id = {id}"),
        ),
        (
            "an unsent instant",
            format!("UPDATE instants SET state = 2 WHERE id = {id}"),
            format!("UPDATE instants SET state = 1 WHERE id = {id}"),
        ),
        (
            "a removed instant",
            format!("UPDATE instants SET state = 3 WHERE id = {id}"),
            format!("UPDATE instants SET state = 1 WHERE id = {id}"),
        ),
        (
            "Hide Instants",
            format!("INSERT INTO instant_settings (user_id, hidden) VALUES ({b}, true)"),
            format!("DELETE FROM instant_settings WHERE user_id = {b}"),
        ),
    ];
    let nowhere = missing(&app, &bob).await;
    for (what, on, off) in cases {
        exec(&app, &on).await;
        assert!(
            tray(&app, &bob).await.ids().is_empty(),
            "{what}: still in the tray"
        );
        same_answer(&open(&app, id, &bob).await, &nowhere);
        assert_eq!(
            scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
            0,
            "{what}: recorded an open"
        );
        exec(&app, &off).await;
        assert_eq!(tray(&app, &bob).await.ids(), vec![id], "{what}: undone");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsend_ends_the_recipients_access() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cy).await;
    let id = instant(&app, &ana).await;
    assert_eq!(open(&app, id, &cy).await.status, 200);
    // Somebody else's instant is not theirs to unsend, and answers as a missing one.
    let r = post_json(
        &app,
        &format!("/api/v1/me/instants/{id}/unsend"),
        &json!({}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 404);
    let r = post_json(
        &app,
        &format!("/api/v1/me/instants/{id}/unsend"),
        &json!({}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 204);
    // Again: still 204, nothing changes.
    let r = post_json(
        &app,
        &format!("/api/v1/me/instants/{id}/unsend"),
        &json!({}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 204);
    assert!(tray(&app, &bob).await.ids().is_empty());
    same_answer(&open(&app, id, &bob).await, &missing(&app, &bob).await);
    // The one who opened before cannot react to an unsent instant any more.
    let r = put_json(
        &app,
        &format!("/api/v1/instants/{id}/reaction"),
        &json!({"emoji": "heart"}),
        &cy,
    )
    .await;
    assert_eq!(r.status, 404);
    // The author's archive keeps it, marked unsent.
    let page = get(&app, "/api/v1/me/instants", &ana).await;
    assert_eq!(page.body["items"][0]["state"], "unsent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reactions_come_after_an_open_and_only_the_author_sees_them() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    let eve = seed(&app, "eve").await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cy).await;
    let id = instant(&app, &ana).await;
    let react = |who: User, emoji: &'static str| {
        let app = &app;
        async move {
            put_json(
                app,
                &format!("/api/v1/instants/{id}/reaction"),
                &json!({"emoji": emoji}),
                &who,
            )
            .await
        }
    };
    // Before opening, and from someone who may not see it: the answer for a missing instant.
    assert_eq!(react(bob.clone(), "fire").await.status, 404);
    assert_eq!(react(eve.clone(), "fire").await.status, 404);
    assert_eq!(open(&app, id, &bob).await.status, 200);
    assert_eq!(open(&app, id, &cy).await.status, 200);
    assert_eq!(react(bob.clone(), "party").await.status, 422);
    assert_eq!(react(bob.clone(), "fire").await.status, 204);
    // A new reaction replaces the old one.
    assert_eq!(react(bob.clone(), "heart").await.status, 204);
    assert_eq!(react(cy.clone(), "wow").await.status, 204);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_reactions").await,
        2
    );
    // The author sees who opened it and what they reacted.
    let d = get(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    assert_eq!(d.status, 200, "{:?}", d.body);
    assert_eq!(d.body["opened_count"], 2);
    assert_eq!(d.body["reaction_count"], 2);
    let opens = d.body["opens"].as_array().unwrap();
    assert_eq!(opens.len(), 2);
    let of = |name: &str| {
        opens
            .iter()
            .find(|o| o["user"]["username"] == name)
            .unwrap_or_else(|| panic!("{name} not listed"))
    };
    assert_eq!(of("bob")["reaction"], "heart");
    assert_eq!(of("cyra")["reaction"], "wow");
    assert!(of("bob")["opened_at"].as_str().is_some());
    // Nobody else reads the detail, and no recipient route carries a reaction.
    for who in [&bob, &cy, &eve] {
        let r = get(&app, &format!("/api/v1/me/instants/{id}"), who).await;
        assert_eq!(r.status, 404, "{}", who.name);
    }
    assert!(!tray(&app, &bob).await.body.to_string().contains("heart"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_archive_lists_pages_and_deletes() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(instant(&app, &ana).await);
    }
    assert_eq!(open(&app, ids[2], &bob).await.status, 200);
    let page = get(&app, "/api/v1/me/instants?limit=2", &ana).await;
    assert_eq!(page.status, 200, "{:?}", page.body);
    assert_eq!(page.ids(), vec![ids[2], ids[1]]);
    assert_eq!(page.body["items"][0]["opened_count"], 1);
    assert_eq!(page.body["items"][1]["opened_count"], 0);
    assert!(page.body["items"][0]["media"]["renditions"].is_array());
    let next = page.cursor().expect("a second page");
    let rest = get(
        &app,
        &format!("/api/v1/me/instants?limit=2&cursor={next}"),
        &ana,
    )
    .await;
    assert_eq!(rest.ids(), vec![ids[0]]);
    assert!(rest.cursor().is_none());
    // Someone else's archive is theirs alone.
    assert!(
        get(&app, "/api/v1/me/instants", &bob)
            .await
            .ids()
            .is_empty()
    );
    // Deleting one removes it, its opens and its photo at once; another's delete is a 404.
    let r = delete(&app, &format!("/api/v1/me/instants/{}", ids[2]), &bob).await;
    assert_eq!(r.status, 404);
    let r = delete(&app, &format!("/api/v1/me/instants/{}", ids[2]), &ana).await;
    assert_eq!(r.status, 204);
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
        0
    );
    let media = scalar_i64(
        &app,
        &format!("SELECT media_id FROM instants WHERE id = {}", ids[1]),
    )
    .await;
    let _ = media;
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        1
    );
    assert_eq!(
        get(&app, &format!("/api/v1/me/instants/{}", ids[2]), &ana)
            .await
            .status,
        404
    );
    // Deleting does not give back room under the 30 a day rule.
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM instant_sends WHERE author_id = {}",
                ana.id
            )
        )
        .await,
        3
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_expiry_job_ends_the_window_and_keeps_the_archive() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let old = instant(&app, &ana).await;
    let fresh = instant(&app, &ana).await;
    exec(
        &app,
        &format!("UPDATE instants SET created_at = now() - interval '25 hours' WHERE id = {old}"),
    )
    .await;
    // The window is checked at every read, so it ends before the job runs.
    assert_eq!(tray(&app, &bob).await.ids(), vec![fresh]);
    same_answer(&open(&app, old, &bob).await, &missing(&app, &bob).await);
    run_job(&app, "instants.expire").await;
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT state::bigint FROM instants WHERE id = {old}")
        )
        .await,
        4
    );
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT state::bigint FROM instants WHERE id = {fresh}")
        )
        .await,
        1
    );
    // Nothing was deleted, and the author still reads it, as expired.
    let page = get(&app, "/api/v1/me/instants", &ana).await;
    assert_eq!(page.ids(), vec![fresh, old]);
    assert_eq!(page.body["items"][1]["state"], "expired");
    assert_eq!(tray(&app, &bob).await.ids(), vec![fresh]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_archive_job_deletes_after_the_configured_days() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let a = instant(&app, &ana).await;
    let b = instant(&app, &ana).await;
    let c = instant(&app, &ana).await;
    assert_eq!(open(&app, a, &bob).await.status, 200);
    exec(
        &app,
        &format!("UPDATE instants SET created_at = now() - interval '40 days' WHERE id = {a}"),
    )
    .await;
    exec(
        &app,
        &format!(
            "UPDATE instants SET created_at = now() - interval '20 days', state = 2 WHERE id = {b}"
        ),
    )
    .await;
    // The default is 365 days: nothing goes.
    run_job(&app, "instants.archive").await;
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM instants").await, 3);
    app.social.set_instants_archive_days(30);
    run_job(&app, "instants.archive").await;
    assert_eq!(
        get(&app, "/api/v1/me/instants", &ana).await.ids(),
        vec![c, b]
    );
    // The photo and the opens went with it.
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_opens").await,
        0
    );
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        1
    );
    app.social.set_instants_archive_days(1);
    run_job(&app, "instants.archive").await;
    assert_eq!(get(&app, "/api/v1/me/instants", &ana).await.ids(), vec![c]);
    // A state never saves an instant from the job: an unsent one went at its time too.
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM instants").await, 1);
}

/// Runs the handler of the named job once, as the runner would.
async fn run_job(app: &App, kind: &str) {
    let handlers = app.social.handlers();
    let handler = handlers
        .iter()
        .find(|h| h.kind() == kind)
        .unwrap_or_else(|| panic!("no handler for {kind}"));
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn creating_an_instant_follows_the_rules() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let make = |who: &User, media: Id, caption: &str| {
        let body = json!({"media_id": media.to_string(), "caption": caption});
        let who = who.clone();
        let app = &app;
        async move { post_json(app, "/api/v1/me/instants", &body, &who).await }
    };
    // A caption over 100 characters, or with a control or direction override character.
    let ready = app.media.add(ana.id(), "instant_image", "ready").await;
    assert_eq!(make(&ana, ready, &"x".repeat(101)).await.status, 422);
    assert_eq!(make(&ana, ready, "a\nb").await.status, 422);
    assert_eq!(make(&ana, ready, "a\u{202E}b").await.status, 422);
    // The photo is not ready yet: asked again later; failed: refused; a photo of another purpose
    // (a post's, an avatar) and somebody else's photo are as missing as a photo that is not there.
    let processing = app.media.add(ana.id(), "instant_image", "processing").await;
    let r = make(&ana, processing, "").await;
    assert_eq!(r.status, 409, "{:?}", r.body);
    assert_eq!(r.body["error"]["extra"]["reason"], "media_processing");
    let failed = app.media.add(ana.id(), "instant_image", "failed").await;
    assert_eq!(make(&ana, failed, "").await.status, 422);
    let avatar = app.media.add(ana.id(), "avatar", "ready").await;
    let gone = make(&ana, Id::from_i64(4_611_686_018_427_387_001), "").await;
    assert_eq!(gone.status, 404);
    same_answer(&make(&ana, avatar, "").await, &gone);
    let post = app.media.add(ana.id(), "post_image", "ready").await;
    same_answer(&make(&ana, post, "").await, &gone);
    let theirs = app.media.add(bob.id(), "instant_image", "ready").await;
    assert_eq!(make(&ana, theirs, "").await.status, 404);
    // A body with another field is refused.
    let r = post_json(
        &app,
        "/api/v1/me/instants",
        &json!({"media_id": ready.to_string(), "caption": "", "author_id": bob.id.to_string()}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 400);
    // None of that used the photo: the author can still send it.
    assert_eq!(make(&ana, ready, "").await.status, 201);
    // The same photo twice is refused.
    assert_eq!(make(&ana, ready, "").await.status, 422);
    // An account that is not active cannot send.
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", bob.id),
    )
    .await;
    let own = app.media.add(bob.id(), "instant_image", "ready").await;
    assert_eq!(make(&bob, own, "").await.status, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thirty_instants_a_day() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let mut first = 0;
    for n in 0..30 {
        let id = instant(&app, &ana).await;
        if n == 0 {
            first = id;
        }
    }
    let media = app.media.add(ana.id(), "instant_image", "ready").await;
    let body = json!({"media_id": media.to_string(), "caption": ""});
    let r = post_json(&app, "/api/v1/me/instants", &body, &ana).await;
    assert_eq!(r.status, 429, "{:?}", r.body);
    assert_eq!(
        r.body["error"]["message"],
        "You can send at most 30 Instants in 24 hours."
    );
    let wait: u32 = r
        .headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .expect("Retry-After");
    assert!(wait > 80_000 && wait <= 86_400, "{wait}");
    // Deleting one from the archive gives no room back.
    assert_eq!(
        delete(&app, &format!("/api/v1/me/instants/{first}"), &ana)
            .await
            .status,
        204
    );
    // The refused photo went at once; a new one is what the next try sends.
    assert_eq!(app.media.releases(media).await, 1);
    let again = app.media.add(ana.id(), "instant_image", "ready").await;
    let body = json!({"media_id": again.to_string(), "caption": ""});
    assert_eq!(
        post_json(&app, "/api/v1/me/instants", &body, &ana)
            .await
            .status,
        429
    );
    // The oldest send leaves the window after 24 hours.
    exec(
        &app,
        "UPDATE instant_sends SET sent_at = now() - interval '25 hours' WHERE ctid IN \
         (SELECT ctid FROM instant_sends LIMIT 1)",
    )
    .await;
    let last = app.media.add(ana.id(), "instant_image", "ready").await;
    let body = json!({"media_id": last.to_string(), "caption": ""});
    assert_eq!(
        post_json(&app, "/api/v1/me/instants", &body, &ana)
            .await
            .status,
        201
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hide_instants_is_the_viewers_setting() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let s = get(&app, "/api/v1/me/instants/settings", &bob).await;
    assert_eq!(
        (s.status, &s.body),
        (
            200,
            &json!({"hidden": false, "sends_left": 30, "next_send_s": null})
        )
    );
    let r = put_json(
        &app,
        "/api/v1/me/instants/settings",
        &json!({"hidden": true}),
        &bob,
    )
    .await;
    assert_eq!((r.status, &r.body), (200, &json!({"hidden": true})));
    assert!(tray(&app, &bob).await.ids().is_empty());
    same_answer(&open(&app, id, &bob).await, &missing(&app, &bob).await);
    // It is theirs only: the author still has their archive and other viewers their tray.
    assert_eq!(get(&app, "/api/v1/me/instants", &ana).await.ids(), vec![id]);
    let r = put_json(
        &app,
        "/api/v1/me/instants/settings",
        &json!({"hidden": false}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 200);
    // They still count as never opened.
    assert_eq!(tray(&app, &bob).await.ids(), vec![id]);
    let r = put_json(
        &app,
        "/api/v1/me/instants/settings",
        &json!({"hidden": "yes"}),
        &bob,
    )
    .await;
    assert_eq!(r.status, 400);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_tray_is_bounded() {
    let (_slot, app) = db_app!();
    let bob = seed(&app, "bob").await;
    for n in 0..4 {
        let author = seed(&app, &format!("author{n}")).await;
        mutual(&app, &author, &bob).await;
        for _ in 0..30 {
            instant(&app, &author).await;
        }
    }
    let t = tray(&app, &bob).await;
    assert_eq!(t.body["items"].as_array().unwrap().len(), 100);
    // Newest first.
    let ids = t.ids();
    assert!(ids.windows(2).all(|w| w[0] > w[1]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_removes_an_instant() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let mut tx = app.db.app.begin().await.unwrap();
    let removed = app
        .social
        .remove_by_moderation(&mut tx, sn_social::TargetType::Instant, Id::from_i64(id))
        .await
        .unwrap()
        .expect("a live instant is removed");
    tx.commit().await.unwrap();
    assert_eq!(removed.owner_id, ana.id());
    assert_eq!(removed.media_ids.len(), 1);
    assert!(tray(&app, &bob).await.ids().is_empty());
    same_answer(&open(&app, id, &bob).await, &missing(&app, &bob).await);
    // Absent to its author too, whose archive and routes answer as for a missing instant.
    assert!(
        get(&app, "/api/v1/me/instants", &ana)
            .await
            .ids()
            .is_empty()
    );
    assert_eq!(
        get(&app, &format!("/api/v1/me/instants/{id}"), &ana)
            .await
            .status,
        404
    );
    // Removing it again finds nothing.
    let mut tx = app.db.app.begin().await.unwrap();
    assert!(
        app.social
            .remove_by_moderation(&mut tx, sn_social::TargetType::Instant, Id::from_i64(id))
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        app.social
            .owner_of(sn_social::TargetType::Instant, Id::from_i64(id))
            .await
            .unwrap(),
        Some(ana.id())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_and_purge_cover_instants() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let mine = instant(&app, &ana).await;
    let theirs = instant(&app, &bob).await;
    assert_eq!(open(&app, mine, &bob).await.status, 200);
    assert_eq!(
        put_json(
            &app,
            &format!("/api/v1/instants/{mine}/reaction"),
            &json!({"emoji": "fire"}),
            &bob
        )
        .await
        .status,
        204
    );
    assert_eq!(open(&app, theirs, &ana).await.status, 200);
    // The author's export carries the archive with who opened each and the reactions, and the list
    // of what they opened (author and time), never a photo.
    let ana_export: Value = app.social.export_user(ana.id()).await.unwrap();
    let sent = &ana_export["instants"]["sent"];
    assert_eq!(sent.as_array().unwrap().len(), 1);
    assert_eq!(sent[0]["id"], mine.to_string());
    assert_eq!(sent[0]["caption"], "hi");
    assert_eq!(sent[0]["opened_by"][0]["user_id"], bob.id.to_string());
    assert_eq!(sent[0]["opened_by"][0]["reaction"], "fire");
    let seen = &ana_export["instants"]["opened"];
    assert_eq!(seen[0]["instant_id"], theirs.to_string());
    assert_eq!(seen[0]["author_id"], bob.id.to_string());
    assert!(!ana_export["instants"].to_string().contains("fake-jpeg"));
    // Erasing the author removes their instants, the photos, and every open and reaction on them
    // and every open they made on others'.
    app.social.purge_user(ana.id()).await.unwrap();
    for table in ["instants", "instant_sends"] {
        assert_eq!(
            scalar_i64(
                &app,
                &format!("SELECT count(*) FROM {table} WHERE author_id = {}", ana.id)
            )
            .await,
            0,
            "{table}"
        );
    }
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM instant_opens WHERE viewer_id = {}",
                ana.id
            )
        )
        .await,
        0
    );
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instant_reactions").await,
        0
    );
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        1
    );
    // Bob's own instant is untouched.
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM instants").await, 1);
}

/// The export lists openers and reactions through the rule the archive uses (an account that
/// blocked the author, one the author blocked and one that is not active are absent), and names a
/// state as the archive names it, an instant past its 24 hours as expired before the job runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_export_lists_openers_and_names_states_as_the_archive_does() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    let dan = seed(&app, "dan").await;
    let eve = seed(&app, "eve").await;
    for who in [&bob, &cy, &dan, &eve] {
        mutual(&app, &ana, who).await;
    }
    let id = instant(&app, &ana).await;
    for who in [&bob, &cy, &dan, &eve] {
        assert_eq!(open(&app, id, who).await.status, 200);
        let r = put_json(
            &app,
            &format!("/api/v1/instants/{id}/reaction"),
            &json!({"emoji": "fire"}),
            who,
        )
        .await;
        assert_eq!(r.status, 204);
    }
    block(&app, &cy, &ana).await;
    block(&app, &ana, &dan).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", eve.id),
    )
    .await;
    exec(
        &app,
        &format!("UPDATE instants SET created_at = now() - interval '25 hours' WHERE id = {id}"),
    )
    .await;
    let archive = get(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    assert_eq!(archive.body["state"], "expired");
    assert_eq!(archive.body["opens"].as_array().unwrap().len(), 1);
    let export: Value = app.social.export_user(ana.id()).await.unwrap();
    let sent = &export["instants"]["sent"][0];
    assert_eq!(sent["state"], archive.body["state"]);
    let openers = sent["opened_by"].as_array().unwrap();
    assert_eq!(openers.len(), 1, "{openers:?}");
    assert_eq!(openers[0]["user_id"], bob.id.to_string());
    assert_eq!(openers[0]["reaction"], "fire");
}

// Everything below is about the photo having no address, and about what is kept as evidence.

/// Every answer in `answers` shows no address of a photo and no placeholder of it.
fn no_address(answers: &[&Value]) {
    for a in answers {
        let text = a.to_string();
        assert!(!text.contains("http"), "an address in {text}");
        assert!(!text.contains("/m/"), "a media path in {text}");
        assert!(!text.contains("thumbhash\":\"A"), "a placeholder in {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_photo_has_no_address_in_any_answer() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let sent = send_instant(&app, &ana, "hi").await;
    assert_eq!(sent.status, 201, "{:?}", sent.body);
    let id = sent.id();
    let tile = tray(&app, &bob).await;
    let opened = open(&app, id, &bob).await;
    let archive = get(&app, "/api/v1/me/instants", &ana).await;
    let detail = get(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    let known = get(&app, &format!("/api/v1/instants/{id}"), &bob).await;
    assert_eq!(known.status, 200, "{:?}", known.body);
    no_address(&[
        &sent.body,
        &tile.body,
        &opened.body,
        &archive.body,
        &detail.body,
        &known.body,
    ]);
    // The author still learns that the photo exists and is ready, with no rendition to fetch.
    for media in [
        &sent.body["media"],
        &archive.body["items"][0]["media"],
        &detail.body["media"],
    ] {
        assert_eq!(media["state"], "ready", "{media}");
        assert_eq!(media["renditions"], json!([]), "{media}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_author_reads_the_photo_from_the_archive_only() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let path = format!("/api/v1/me/instants/{id}/photo");
    let r = get(&app, &path, &ana).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        r.headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(r.body["caption"], "hi");
    assert_eq!(r.body["content_type"], "image/jpeg");
    let media = scalar_i64(
        &app,
        &format!("SELECT media_id FROM instants WHERE id = {id}"),
    )
    .await;
    assert_eq!(bytes_of(&r), format!("fake-jpeg-{media}").into_bytes());
    no_address(&[&r.body]);
    // Nobody else has this route: a recipient, even one who opened it, answers as for a missing one.
    assert_eq!(open(&app, id, &bob).await.status, 200);
    let nowhere = get(&app, "/api/v1/me/instants/4611686018427387000/photo", &bob).await;
    assert_eq!(nowhere.status, 404);
    same_answer(&get(&app, &path, &bob).await, &nowhere);
    // Unsent or expired, the photo is still the author's while it is in the archive.
    assert_eq!(
        post_json(
            &app,
            &format!("/api/v1/me/instants/{id}/unsend"),
            &json!({}),
            &ana
        )
        .await
        .status,
        204
    );
    assert_eq!(get(&app, &path, &ana).await.status, 200);
    // Past the days the archive keeps it, the photo is no longer theirs to read.
    app.social.set_instants_archive_days(2);
    exec(
        &app,
        &format!("UPDATE instants SET created_at = now() - interval '3 days' WHERE id = {id}"),
    )
    .await;
    assert_eq!(get(&app, &path, &ana).await.status, 404);
    assert_eq!(get(&app, &path, &ana).await.body, nowhere.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_instant_takes_only_a_photo_that_can_be_read_whole() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let big = app.media.add(ana.id(), "instant_image", "ready").await;
    app.media.oversized.lock().unwrap().insert(big.as_i64());
    let r = post_json(
        &app,
        "/api/v1/me/instants",
        &json!({"media_id": big.to_string(), "caption": ""}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 422, "{:?}", r.body);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM instants").await, 0);
    // The refused photo is released at once, not left for the upload collector.
    assert_eq!(app.media.releases(big).await, 1);
}

/// The photo of instant `id` is held as evidence for 90 days.
async fn hold(app: &App, id: i64) {
    exec(
        app,
        &format!(
            "INSERT INTO evidence_holds (blob_key, blob_ext, report_id, until, instant_id) \
             SELECT photo_key, photo_ext, 77, now() + interval '90 days', id FROM instants WHERE id = {id}"
        ),
    )
    .await;
}

async fn end_hold(app: &App) {
    exec(
        app,
        "UPDATE evidence_holds SET until = now() - interval '1 second'",
    )
    .await;
}

async fn state_of(app: &App, id: i64) -> Option<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT state::bigint FROM instants WHERE id = {id}"
    )))
    .fetch_optional(&app.db.owner)
    .await
    .unwrap()
}

/// What moderators see of instant `id`: the view and the place of its photo.
async fn moderation(app: &App, id: i64) -> sn_social::ModInstant {
    app.social
        .instant_for_moderation(Id::from_i64(id))
        .await
        .unwrap()
        .expect("moderators reach the instant")
}

/// The instant is absent to its author and to everyone who could open it: every answer is the one
/// of an instant that never was.
async fn absent_to_all(app: &App, id: i64, author: &User, viewer: &User, never: &Resp) {
    assert!(
        get(app, "/api/v1/me/instants", author)
            .await
            .ids()
            .is_empty()
    );
    for path in [
        format!("/api/v1/me/instants/{id}"),
        format!("/api/v1/me/instants/{id}/photo"),
    ] {
        assert_eq!(get(app, &path, author).await.status, 404, "{path}");
    }
    let r = delete(app, &format!("/api/v1/me/instants/{id}"), author).await;
    assert_eq!(r.status, 404);
    let r = post_json(
        app,
        &format!("/api/v1/me/instants/{id}/unsend"),
        &json!({}),
        author,
    )
    .await;
    assert_eq!(r.status, 404);
    assert!(tray(app, viewer).await.ids().is_empty());
    same_answer(&open(app, id, viewer).await, never);
    let r = put_json(
        app,
        &format!("/api/v1/instants/{id}/reaction"),
        &json!({"emoji": "heart"}),
        viewer,
    )
    .await;
    assert_eq!(r.status, 404);
    assert_eq!(
        get(app, &format!("/api/v1/instants/{id}"), viewer)
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_instant_the_author_deletes_stays_for_moderators() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    let media = Id::from_i64(
        scalar_i64(
            &app,
            &format!("SELECT media_id FROM instants WHERE id = {id}"),
        )
        .await,
    );
    assert_eq!(open(&app, id, &bob).await.status, 200);
    hold(&app, id).await;
    let r = delete(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    assert_eq!(r.status, 204);
    // A tombstone: the author's photo is released at once, held or not, and nothing of it reaches
    // the author or recipients; the hold alone keeps the bytes.
    assert_eq!(state_of(&app, id).await, Some(5));
    assert_eq!(app.media.releases(media).await, 1);
    let never = missing(&app, &bob).await;
    absent_to_all(&app, id, &ana, &bob, &never).await;
    // Moderators still read the caption, the author and the place of the photo.
    let m = moderation(&app, id).await;
    assert_eq!(m.view["caption"], "hi");
    assert_eq!(m.view["state"], "deleted_by_author");
    assert_eq!(m.view["author"]["username"], "ana");
    assert_eq!(m.view["held"], true);
    assert_eq!(m.photo.1, 7);
    assert_eq!(m.view["reporters_opened"].as_array().unwrap().len(), 0);
    // The author's export does not list it either.
    let export = app.social.export_user(ana.id()).await.unwrap();
    assert_eq!(export["instants"]["sent"], json!([]));
    // The hourly job leaves it while the hold lasts, and ends it, with its photo, when it ends.
    run_job(&app, "instants.expire").await;
    assert_eq!(state_of(&app, id).await, Some(5));
    end_hold(&app).await;
    run_job(&app, "instants.expire").await;
    assert_eq!(state_of(&app, id).await, None);
    assert_eq!(app.media.releases(media).await, 1);
    assert!(
        app.social
            .instant_for_moderation(Id::from_i64(id))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_instant_past_its_archive_days_stays_for_moderators() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let held = instant(&app, &ana).await;
    let plain = instant(&app, &ana).await;
    for id in [held, plain] {
        exec(
            &app,
            &format!("UPDATE instants SET created_at = now() - interval '40 days' WHERE id = {id}"),
        )
        .await;
    }
    hold(&app, held).await;
    app.social.set_instants_archive_days(30);
    run_job(&app, "instants.archive").await;
    assert_eq!(state_of(&app, plain).await, None);
    assert_eq!(state_of(&app, held).await, Some(5));
    assert_eq!(moderation(&app, held).await.view["caption"], "hi");
    let never = missing(&app, &bob).await;
    absent_to_all(&app, held, &ana, &bob, &never).await;
    // The archive job does not touch it again while the hold lasts, and the other job ends it.
    run_job(&app, "instants.archive").await;
    assert_eq!(state_of(&app, held).await, Some(5));
    end_hold(&app).await;
    run_job(&app, "instants.expire").await;
    assert_eq!(state_of(&app, held).await, None);
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_instant_of_an_erased_author_stays_for_moderators() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let held = instant(&app, &ana).await;
    let plain = instant(&app, &ana).await;
    hold(&app, held).await;
    app.social.purge_user(ana.id()).await.unwrap();
    assert_eq!(state_of(&app, plain).await, None);
    assert_eq!(state_of(&app, held).await, Some(5));
    assert_eq!(moderation(&app, held).await.view["caption"], "hi");
    // The account row is gone too, and the instant does not follow it.
    exec(&app, &format!("DELETE FROM users WHERE id = {}", ana.id)).await;
    let m = moderation(&app, held).await;
    assert_eq!(m.view["caption"], "hi");
    assert_eq!(m.view["author"], Value::Null);
    assert!(tray(&app, &bob).await.ids().is_empty());
    same_answer(&open(&app, held, &bob).await, &missing(&app, &bob).await);
    end_hold(&app).await;
    run_job(&app, "instants.expire").await;
    assert_eq!(state_of(&app, held).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_instant_is_absent_to_all_but_moderators_and_goes_with_its_hold() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let held = instant(&app, &ana).await;
    let plain = instant(&app, &ana).await;
    assert_eq!(open(&app, held, &bob).await.status, 200);
    hold(&app, held).await;
    let mut tx = app.db.app.begin().await.unwrap();
    for id in [held, plain] {
        app.social
            .remove_by_moderation(&mut tx, sn_social::TargetType::Instant, Id::from_i64(id))
            .await
            .unwrap()
            .expect("a live instant is removed");
    }
    tx.commit().await.unwrap();
    // Removal releases the photos at once, held or not: the author no longer has them.
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        2
    );
    let never = missing(&app, &bob).await;
    absent_to_all(&app, held, &ana, &bob, &never).await;
    absent_to_all(&app, plain, &ana, &bob, &never).await;
    assert_eq!(moderation(&app, held).await.view["state"], "removed");
    assert_eq!(moderation(&app, held).await.view["caption"], "hi");
    run_job(&app, "instants.expire").await;
    // The unheld row goes with the job; the held one stays until its hold ends. Neither photo is
    // released a second time.
    assert_eq!(state_of(&app, plain).await, None);
    assert_eq!(state_of(&app, held).await, Some(3));
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        2
    );
    end_hold(&app).await;
    run_job(&app, "instants.expire").await;
    assert_eq!(state_of(&app, held).await, None);
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM fake_media WHERE state = 'deleted'"
        )
        .await,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_counts_hide_what_the_list_hides() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    let dan = seed(&app, "dan").await;
    for who in [&bob, &cy, &dan] {
        mutual(&app, &ana, who).await;
    }
    let id = instant(&app, &ana).await;
    for who in [&bob, &cy, &dan] {
        assert_eq!(open(&app, id, who).await.status, 200);
        let r = put_json(
            &app,
            &format!("/api/v1/instants/{id}/reaction"),
            &json!({"emoji": "fire"}),
            who,
        )
        .await;
        assert_eq!(r.status, 204);
    }
    let counts = |r: &Resp| {
        (
            r.body["opened_count"].clone(),
            r.body["reaction_count"].clone(),
        )
    };
    let one = get(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    assert_eq!(counts(&one), (json!(3), json!(3)));
    // A block either way and a suspension take the person out of the list and out of both counts,
    // so the author cannot tell by counting.
    block(&app, &ana, &cy).await;
    exec(
        &app,
        &format!("UPDATE users SET state = 1 WHERE id = {}", dan.id),
    )
    .await;
    let one = get(&app, &format!("/api/v1/me/instants/{id}"), &ana).await;
    assert_eq!(one.body["opens"].as_array().unwrap().len(), 1);
    assert_eq!(counts(&one), (json!(1), json!(1)));
    let page = get(&app, "/api/v1/me/instants", &ana).await;
    assert_eq!(
        (
            page.body["items"][0]["opened_count"].clone(),
            page.body["items"][0]["reaction_count"].clone()
        ),
        (json!(1), json!(1))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_opened_instant_names_its_author_to_the_one_who_opened_it() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let cy = seed(&app, "cyra").await;
    mutual(&app, &ana, &bob).await;
    mutual(&app, &ana, &cy).await;
    let id = instant(&app, &ana).await;
    let path = format!("/api/v1/instants/{id}");
    let nowhere = get(&app, "/api/v1/instants/4611686018427387000", &bob).await;
    assert_eq!(nowhere.status, 404);
    // Not opened yet: as missing, so the call is no way to peek.
    same_answer(&get(&app, &path, &bob).await, &nowhere);
    assert_eq!(open(&app, id, &bob).await.status, 200);
    let r = get(&app, &path, &bob).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["author"]["username"], "ana");
    assert_eq!(
        r.headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let mut keys: Vec<&str> = r
        .body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["author", "id"]);
    // Nobody else, the author included, and nobody who may not see it any more.
    same_answer(&get(&app, &path, &cy).await, &nowhere);
    same_answer(&get(&app, &path, &ana).await, &nowhere);
    block(&app, &bob, &ana).await;
    same_answer(&get(&app, &path, &bob).await, &nowhere);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sending_has_no_rate_rule_but_the_day_and_the_setting_has_its_own() {
    let (_slot, _app0) = db_app!();
    let rules: Vec<_> = sn_core::Config::for_tests()
        .limits
        .into_iter()
        .map(|r| {
            if r.action == sn_core::RateAction::PostDelete {
                sn_core::RateRule {
                    per_hour: 1,
                    burst: 1,
                    ..r
                }
            } else {
                sn_core::RateRule {
                    per_hour: 10_000_000,
                    burst: 1_000_000,
                    ..r
                }
            }
        })
        .collect();
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &rules).await;
    let ana = seed(&app, "ana").await;
    // More sends in a minute than the post-delete rule lets through: the exact day count is the limit.
    for _ in 0..5 {
        let r = send_instant(&app, &ana, "hi").await;
        assert_eq!(r.status, 201, "{:?}", r.body);
    }
    // The setting does not draw on it either, nor does it lose to it.
    for hidden in [true, false] {
        let r = put_json(
            &app,
            "/api/v1/me/instants/settings",
            &json!({"hidden": hidden}),
            &ana,
        )
        .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_settings_tell_what_may_still_be_sent_and_a_refused_send_frees_its_photo() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let left = |r: &Resp| (r.body["sends_left"].clone(), r.body["next_send_s"].clone());
    let s = get(&app, "/api/v1/me/instants/settings", &ana).await;
    assert_eq!(left(&s), (json!(30), Value::Null));
    for _ in 0..3 {
        instant(&app, &ana).await;
    }
    let s = get(&app, "/api/v1/me/instants/settings", &ana).await;
    assert_eq!(left(&s), (json!(27), Value::Null));
    for _ in 0..27 {
        instant(&app, &ana).await;
    }
    let s = get(&app, "/api/v1/me/instants/settings", &ana).await;
    assert_eq!(s.body["sends_left"], 0);
    let wait = s.body["next_send_s"].as_i64().unwrap();
    assert!(wait > 80_000 && wait <= 86_400, "{wait}");
    // A 31st send is refused, and the photo it came with is released at once.
    let photo = app.media.add(ana.id(), "instant_image", "ready").await;
    let r = post_json(
        &app,
        "/api/v1/me/instants",
        &json!({"media_id": photo.to_string(), "caption": ""}),
        &ana,
    )
    .await;
    assert_eq!(r.status, 429, "{:?}", r.body);
    assert_eq!(app.media.releases(photo).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_hourly_run_ends_every_tombstone_however_many_there_are() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    // More ended tombstones than the batches of one run held before: 100 batches of 100.
    exec(
        &app,
        &format!(
            "INSERT INTO instants (id, author_id, media_id, photo_key, photo_ext, photo_width, \
             photo_height, caption, state) \
             SELECT 9000000000 + g, {}, 9000000000 + g, '\\x00'::bytea, 7, 1, 1, '', 5 \
             FROM generate_series(1, 10150) g",
            ana.id().as_i64()
        ),
    )
    .await;
    run_job(&app, "instants.expire").await;
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instants WHERE state = 5").await,
        0
    );
}

/// A report row about `target` of the given type, open.
async fn open_report(app: &App, reporter: &User, target_type: i16, target: i64, owner: &User) {
    exec(
        app,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, category, explanation) \
             VALUES ({}, 1, {}, {target_type}, {target}, {}, 1, 'x')",
            app.seeds.next_id().unwrap().as_i64(),
            reporter.id, owner.id
        ),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_report_of_target_type_instant_opens_an_instant_to_moderators() {
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    mutual(&app, &ana, &bob).await;
    let id = instant(&app, &ana).await;
    // No report: as missing as an instant that does not exist.
    assert!(
        app.social
            .instant_for_moderation(Id::from_i64(id))
            .await
            .unwrap()
            .is_none()
    );
    // An open report of a note that bears the same number does not name the instant.
    open_report(&app, &bob, sn_social::TargetType::Note as i16, id, &ana).await;
    assert!(
        app.social
            .instant_for_moderation(Id::from_i64(id))
            .await
            .unwrap()
            .is_none(),
        "a report of a note is no report of an instant"
    );
    open_report(&app, &bob, sn_social::TargetType::Instant as i16, id, &ana).await;
    moderation(&app, id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_note_and_an_instant_with_one_number_are_told_apart() {
    use sn_social::TargetType::{Instant, Note};
    let (_slot, app) = db_app!();
    let ana = seed(&app, "ana").await;
    let cyd = seed(&app, "cyd").await;
    let id = instant(&app, &ana).await;
    // Each has an id space of its own, so a note can bear the number of an instant.
    exec(
        &app,
        &format!(
            "INSERT INTO notes (author_id, id, body) VALUES ({}, {id}, 'hello')",
            cyd.id
        ),
    )
    .await;
    let at = Id::from_i64(id);
    assert_eq!(app.social.owner_of(Note, at).await.unwrap(), Some(cyd.id()));
    assert_eq!(
        app.social.owner_of(Instant, at).await.unwrap(),
        Some(ana.id())
    );
    assert!(app.social.media_of(Note, at).await.unwrap().is_empty());
    assert_eq!(app.social.media_of(Instant, at).await.unwrap().len(), 1);
    // Removing the note takes the note and leaves the instant, and the other way about.
    let mut tx = app.db.app.begin().await.unwrap();
    let gone = app
        .social
        .remove_by_moderation(&mut tx, Note, at)
        .await
        .unwrap()
        .expect("the note is removed");
    tx.commit().await.unwrap();
    assert_eq!(gone.owner_id, cyd.id());
    assert!(gone.media_ids.is_empty());
    assert_eq!(state_of(&app, id).await, Some(1), "the instant stands");
    assert_eq!(app.social.owner_of(Note, at).await.unwrap(), None);
    let mut tx = app.db.app.begin().await.unwrap();
    let gone = app
        .social
        .remove_by_moderation(&mut tx, Instant, at)
        .await
        .unwrap()
        .expect("the instant is removed");
    tx.commit().await.unwrap();
    assert_eq!(gone.owner_id, ana.id());
    assert_eq!(state_of(&app, id).await, Some(3));
}

/// Inserts 101 instants, one more than a batch, oldest first by id, in `state`, `ago` old, and
/// holds the 100 oldest locked until the transaction returned is ended.
async fn a_locked_batch_of_instants(
    app: &App,
    state: i16,
    ago: &str,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    sqlx::query(
        "INSERT INTO instants (id, author_id, media_id, photo_key, photo_ext, photo_width, \
         photo_height, state, created_at) \
         SELECT g, 1, g, '\\x00', 1, 1, 1, $1, now() - $2::interval + g * interval '1 second' \
         FROM generate_series(1, 101) g",
    )
    .bind(state)
    .bind(ago)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT id FROM instants ORDER BY created_at LIMIT 100 FOR UPDATE")
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    holder
}

/// The lapse takes its batch after it skips what another transaction holds.
#[tokio::test]
async fn a_locked_batch_of_lapsed_instants_does_not_end_the_run_early() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let holder = a_locked_batch_of_instants(&app, 1, "2 days").await;
    run_job(&app, "instants.expire").await;
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instants WHERE state = 4").await,
        1,
        "the instant behind the locked batch"
    );
    holder.rollback().await.unwrap();
}

/// So does the archive. Removed instants release no photo.
#[tokio::test]
async fn a_locked_batch_of_aged_instants_does_not_end_the_archive_early() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let holder = a_locked_batch_of_instants(&app, 5, "400 days").await;
    run_job(&app, "instants.archive").await;
    assert_eq!(
        scalar_i64(&app, "SELECT count(*) FROM instants").await,
        100,
        "the instant behind the locked batch"
    );
    holder.rollback().await.unwrap();
}
