//! Notes (DESIGN 4.3.12, PRD R65 to R70): the text rules, one note per account, the audience
//! of mutual followers and every way it ends, the likes only the author reads, the rate rule, the
//! expiry job, the erasure of an account, the export and the removal by a moderator.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use serde_json::json;
use sn_social::TargetType;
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

async fn mutual(app: &App, a: &User, b: &User) {
    follow_row(app, a, b).await;
    follow_row(app, b, a).await;
}

async fn post_note(app: &App, who: &User, text: &str) -> Resp {
    put_json(app, "/api/v1/me/note", &json!({ "text": text }), who).await
}

/// The ids of the notes a viewer's tray holds besides their own.
async fn tray(app: &App, who: &User) -> Vec<String> {
    let r = get(app, "/api/v1/notes", who).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["text"].as_str().unwrap().to_owned())
        .collect()
}

async fn note_rows(app: &App) -> i64 {
    scalar_i64(app, "SELECT count(*) FROM notes").await
}

async fn note_id_of(app: &App, who: &User) -> String {
    let id = scalar_i64(
        app,
        &format!("SELECT id FROM notes WHERE author_id = {}", who.id),
    )
    .await;
    id.to_string()
}

#[tokio::test]
async fn a_note_is_one_to_sixty_characters_of_plain_text() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    let ok = post_note(&app, &a, "  out for a run  ").await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(ok.body["text"], "out for a run");
    assert_eq!(ok.body["mine"], true);
    for bad in [
        "",
        "   ",
        "\u{200B}\u{200B}",
        "\u{3164}",
        "line\nbreak",
        "tab\there",
        "nul\u{0}",
        "over\u{202E}ride",
        "iso\u{2066}late",
        &"a".repeat(61),
        &"\u{1F600}".repeat(61),
    ] {
        let r = post_note(&app, &a, bad).await;
        assert_eq!(r.status, 422, "{bad:?}: {}", r.body);
    }
    // 60 clusters are fine, whatever they are made of.
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}".repeat(60);
    assert_eq!(post_note(&app, &a, &family).await.status, 200);
    let accents = "e\u{301}".repeat(60);
    assert_eq!(post_note(&app, &a, &accents).await.status, 200);
    let r = put_json(
        &app,
        "/api/v1/me/note",
        &json!({"text": "x", "link": 1}),
        &a,
    )
    .await;
    assert!(r.status == 400 || r.status == 422, "{}", r.status);
}

#[tokio::test]
async fn a_new_note_replaces_the_old_one_and_its_likes() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    post_note(&app, &a, "first").await;
    let first = note_id_of(&app, &a).await;
    assert_eq!(
        put_json(&app, &format!("/api/v1/notes/{first}/like"), &json!({}), &b)
            .await
            .status,
        204
    );
    let second = post_note(&app, &a, "second").await;
    assert_eq!(second.status, 200);
    assert_eq!(note_rows(&app).await, 1);
    assert_eq!(tray(&app, &b).await, ["second"]);
    let likers = get(&app, "/api/v1/me/note/likes", &a).await;
    assert_eq!(likers.body["count"], 0, "{}", likers.body);
    // The old id names nothing now.
    let r = put_json(&app, &format!("/api/v1/notes/{first}/like"), &json!({}), &b).await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn the_author_deletes_a_note_at_any_time() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    assert_eq!(delete(&app, "/api/v1/me/note", &a).await.status, 204);
    post_note(&app, &a, "hi").await;
    assert_eq!(tray(&app, &b).await, ["hi"]);
    assert_eq!(delete(&app, "/api/v1/me/note", &a).await.status, 204);
    assert!(tray(&app, &b).await.is_empty());
    assert_eq!(note_rows(&app).await, 0);
    let own = get(&app, "/api/v1/notes", &a).await;
    assert!(own.body["own"].is_null());
}

#[tokio::test]
async fn only_mutual_followers_read_a_note_and_nobody_learns_why_not() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bob").await; // follows both ways
    let c = seed(&app, "cyd").await; // follows ana only
    let d = seed(&app, "dia").await; // blocked by ana, once mutual
    let e = seed(&app, "edd").await; // followed by ana only
    let f = seed_with(
        &app,
        "fay",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await; // ana asked to follow a private account: a request, not a follow
    let g = seed(&app, "gus").await; // a stranger
    mutual(&app, &a, &b).await;
    follow_row(&app, &c, &a).await;
    mutual(&app, &a, &d).await;
    follow_row(&app, &a, &e).await;
    follow_row(&app, &f, &a).await;
    exec(
        &app,
        &format!(
            "INSERT INTO follow_requests (requester_id, target_id) VALUES ({}, {})",
            a.id, f.id
        ),
    )
    .await;
    block(&app, &a, &d).await;
    post_note(&app, &a, "only mutuals").await;
    let id = note_id_of(&app, &a).await;
    assert_eq!(tray(&app, &b).await, ["only mutuals"]);
    for (who, label) in [
        (&c, "one way follower"),
        (&d, "blocked by the author"),
        (&e, "followed by the author only"),
        (&f, "pending follow request"),
        (&g, "stranger"),
    ] {
        assert!(tray(&app, who).await.is_empty(), "{label} read the tray");
        let r = put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), who).await;
        assert_eq!(r.status, 404, "{label} liked it: {}", r.body);
    }
    // The answer for a note that exists but is not theirs is the answer for one that does not.
    let missing = put_json(&app, "/api/v1/notes/4242/like", &json!({}), &g).await;
    let hidden = put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &g).await;
    assert_eq!(
        (missing.status, &missing.body),
        (hidden.status, &hidden.body)
    );
    let bad = put_json(&app, "/api/v1/notes/zz/like", &json!({}), &g).await;
    assert_eq!((bad.status, &bad.body), (missing.status, &missing.body));
}

#[tokio::test]
async fn a_block_either_way_a_mute_and_a_standing_hide_a_note() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bob").await;
    let c = seed(&app, "cyd").await;
    let d = seed(&app, "dia").await;
    for x in [&b, &c, &d] {
        mutual(&app, &a, x).await;
    }
    post_note(&app, &a, "hello").await;
    // A viewer's mute of the author hides it from that viewer alone.
    mute(&app, &b, &a).await;
    assert!(tray(&app, &b).await.is_empty());
    assert_eq!(tray(&app, &c).await, ["hello"]);
    // The author muting the viewer changes nothing for the viewer.
    mute(&app, &a, &c).await;
    assert_eq!(tray(&app, &c).await, ["hello"]);
    // A block by the viewer: the follows are still rows here, so the block rule itself hides it.
    block(&app, &c, &a).await;
    assert!(tray(&app, &c).await.is_empty());
    // A suspended author, a restricted author, an author pending deletion: gone for everyone.
    assert_eq!(tray(&app, &d).await, ["hello"]);
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", a.id),
    )
    .await;
    assert!(tray(&app, &d).await.is_empty());
    exec(
        &app,
        &format!(
            "UPDATE users SET restricted = false, state = 1 WHERE id = {}",
            a.id
        ),
    )
    .await;
    assert!(tray(&app, &d).await.is_empty());
    exec(
        &app,
        &format!("UPDATE users SET state = 2 WHERE id = {}", a.id),
    )
    .await;
    assert!(tray(&app, &d).await.is_empty());
    exec(
        &app,
        &format!("UPDATE users SET state = 0 WHERE id = {}", a.id),
    )
    .await;
    assert_eq!(tray(&app, &d).await, ["hello"]);
    // A restricted viewer reads none.
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", d.id),
    )
    .await;
    assert!(tray(&app, &d).await.is_empty());
    let id = note_id_of(&app, &a).await;
    let r = put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &d).await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn a_note_older_than_a_day_is_hidden_and_the_job_deletes_it() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    post_note(&app, &a, "old news").await;
    let id = note_id_of(&app, &a).await;
    assert_eq!(tray(&app, &b).await, ["old news"]);
    exec(
        &app,
        "UPDATE notes SET created_at = now() - interval '25 hours', \
         expires_at = now() - interval '1 hour'",
    )
    .await;
    assert!(tray(&app, &b).await.is_empty());
    let own = get(&app, "/api/v1/notes", &a).await;
    assert!(
        own.body["own"].is_null(),
        "an author reads their expired note"
    );
    let r = put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &b).await;
    assert_eq!(r.status, 404);
    assert_eq!(note_rows(&app).await, 1, "the row waits for the job");
    run_handler(&app, "note.expire", json!({})).await.unwrap();
    assert_eq!(note_rows(&app).await, 0);
    // A note of the last hour is left alone, and the job is safe to run again.
    post_note(&app, &a, "fresh").await;
    run_handler(&app, "note.expire", json!({})).await.unwrap();
    assert_eq!(note_rows(&app).await, 1);
    // A note lives at most 24 hours: the database refuses a longer one.
    let long = sqlx::query("UPDATE notes SET expires_at = created_at + interval '25 hours'")
        .execute(&app.db.owner)
        .await;
    assert!(long.is_err());
}

#[tokio::test]
async fn only_the_author_reads_who_liked_a_note() {
    let (_slot, app) = db_app!();
    let (a, b, c) = (
        seed(&app, "ana").await,
        seed(&app, "bob").await,
        seed(&app, "cyd").await,
    );
    mutual(&app, &a, &b).await;
    mutual(&app, &a, &c).await;
    post_note(&app, &a, "likeable").await;
    let id = note_id_of(&app, &a).await;
    let path = format!("/api/v1/notes/{id}/like");
    assert_eq!(put_json(&app, &path, &json!({}), &b).await.status, 204);
    assert_eq!(put_json(&app, &path, &json!({}), &b).await.status, 204);
    // A like of one's own note is no like.
    assert_eq!(put_json(&app, &path, &json!({}), &a).await.status, 404);
    let likers = get(&app, "/api/v1/me/note/likes", &a).await;
    assert_eq!(likers.status, 200);
    assert_eq!(likers.body["count"], 1);
    assert_eq!(likers.body["items"][0]["username"], "bob");
    // No other reader sees a count, a liker or a like list.
    let seen = get(&app, "/api/v1/notes", &c).await;
    let note = &seen.body["items"][0];
    assert!(note.get("like_count").is_none(), "{note}");
    assert_eq!(note["liked"], false);
    let mine = get(&app, "/api/v1/notes", &b).await;
    assert_eq!(mine.body["items"][0]["liked"], true);
    assert!(mine.body["items"][0].get("like_count").is_none());
    let own = get(&app, "/api/v1/notes", &a).await;
    assert_eq!(own.body["own"]["like_count"], 1);
    let theirs = get(&app, "/api/v1/me/note/likes", &b).await;
    assert_eq!(theirs.body["count"], 0);
    assert!(theirs.body["items"].as_array().unwrap().is_empty());
    // A block removes the liker from the list; unliking removes the like.
    block(&app, &a, &b).await;
    assert_eq!(
        get(&app, "/api/v1/me/note/likes", &a).await.body["count"],
        0
    );
    assert_eq!(delete(&app, &path, &c).await.status, 204);
    assert_eq!(put_json(&app, &path, &json!({}), &c).await.status, 204);
    assert_eq!(delete(&app, &path, &c).await.status, 204);
    assert_eq!(
        get(&app, "/api/v1/me/note/likes", &a).await.body["count"],
        0
    );
    // Anyone may ask to unlike any id, and learns nothing.
    assert_eq!(delete(&app, "/api/v1/notes/9/like", &c).await.status, 204);
}

#[tokio::test]
async fn posting_is_limited_to_ten_an_hour_and_the_refusal_says_so() {
    let slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &real_rules()).await;
    let _slot = slot;
    let a = seed(&app, "ana").await;
    for i in 0..10 {
        let r = post_note(&app, &a, &format!("note {i}")).await;
        assert_eq!(r.status, 200, "{i}: {}", r.body);
    }
    let r = post_note(&app, &a, "one too many").await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    // The sentence names the wait and no rate: the limiter allows a burst, then one more every
    // six minutes.
    assert_eq!(
        r.body["error"]["message"],
        "You have changed your note often. Try again in 6 minutes."
    );
    assert!(r.headers.contains_key("retry-after"));
    // The note that was refused was not stored.
    assert_eq!(
        scalar_i64(
            &app,
            "SELECT count(*) FROM notes WHERE body = 'one too many'"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn nobody_signed_out_reads_or_writes_a_note() {
    let (_slot, app) = db_app!();
    for (method, path, body) in [
        ("GET", "/api/v1/notes", None),
        ("PUT", "/api/v1/me/note", Some(json!({"text": "x"}))),
        ("DELETE", "/api/v1/me/note", None),
        ("GET", "/api/v1/me/note/likes", None),
        ("PUT", "/api/v1/notes/1/like", Some(json!({}))),
        ("DELETE", "/api/v1/notes/1/like", None),
    ] {
        let r = send(&app.router, request(method, path, body.as_ref(), None)).await;
        assert_eq!(r.status, 401, "{method} {path}");
    }
}

#[tokio::test]
async fn erasing_an_account_deletes_its_note_and_its_likes() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    post_note(&app, &a, "from ana").await;
    post_note(&app, &b, "from bo").await;
    let (ia, ib) = (note_id_of(&app, &a).await, note_id_of(&app, &b).await);
    put_json(&app, &format!("/api/v1/notes/{ib}/like"), &json!({}), &a).await;
    put_json(&app, &format!("/api/v1/notes/{ia}/like"), &json!({}), &b).await;
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM note_likes").await, 2);
    app.social.purge_user(a.id()).await.unwrap();
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM notes WHERE author_id = {}", a.id)
        )
        .await,
        0
    );
    // Ana's note and, with it, Bo's like of it; Ana's like of Bo's note.
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM note_likes").await, 0);
    assert_eq!(note_rows(&app).await, 1);
    assert_eq!(
        get(&app, "/api/v1/me/note/likes", &b).await.body["count"],
        0
    );
}

#[tokio::test]
async fn the_export_holds_the_note_and_the_likes_given_whether_or_not_it_expired() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    post_note(&app, &a, "from ana").await;
    post_note(&app, &b, "from bo").await;
    let ib = note_id_of(&app, &b).await;
    put_json(&app, &format!("/api/v1/notes/{ib}/like"), &json!({}), &a).await;
    let export = app.social.export_user(a.id()).await.unwrap();
    assert_eq!(export["note"]["text"], "from ana");
    assert_eq!(export["note_likes"][0]["note_id"], ib);
    // Nothing of another user's is in it.
    assert!(!export.to_string().contains("from bo"));
    let theirs = app.social.export_user(b.id()).await.unwrap();
    assert_eq!(theirs["note"]["text"], "from bo");
    assert_eq!(theirs["note_likes"], json!([]));
    // A note that has expired and is not yet deleted is still the author's data, and so are
    // the likes on and by it.
    exec(&app, "UPDATE notes SET created_at = now() - interval '25 hours', expires_at = now() - interval '1 hour'").await;
    let kept = app.social.export_user(a.id()).await.unwrap();
    assert_eq!(kept["note"]["text"], "from ana");
    assert_eq!(kept["note_likes"][0]["note_id"], ib);
}

#[tokio::test]
async fn a_moderator_removes_a_note_with_its_likes() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    post_note(&app, &a, "reported").await;
    let id: sn_core::Id = note_id_of(&app, &a).await.parse().unwrap();
    put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &b).await;
    assert_eq!(
        app.social.owner_of(TargetType::Note, id).await.unwrap(),
        Some(a.id())
    );
    let mut conn = app.db.owner.acquire().await.unwrap();
    let removed = app
        .social
        .remove_by_moderation(&mut conn, TargetType::Note, id)
        .await
        .unwrap()
        .expect("a live note is removed");
    assert_eq!(removed.owner_id, a.id());
    drop(conn);
    assert_eq!(note_rows(&app).await, 0);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM note_likes").await, 0);
    assert!(tray(&app, &b).await.is_empty());
    let mut conn = app.db.owner.acquire().await.unwrap();
    assert!(
        app.social
            .remove_by_moderation(&mut conn, TargetType::Note, id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_tray_is_one_bounded_query_newest_first_with_the_own_note_apart() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    for i in 0..55 {
        let u = seed(&app, &format!("user{i}")).await;
        mutual(&app, &a, &u).await;
        post_note(&app, &u, &format!("n{i:02}")).await;
        exec(
            &app,
            &format!(
                "UPDATE notes SET created_at = now() - interval '{i} minutes', \
                 expires_at = now() + interval '23 hours' WHERE author_id = {}",
                u.id
            ),
        )
        .await;
    }
    post_note(&app, &a, "mine").await;
    let r = get(&app, "/api/v1/notes", &a).await;
    assert_eq!(r.body["own"]["text"], "mine");
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    assert_eq!(items[0]["text"], "n00");
    assert_eq!(items[49]["text"], "n49");
}

#[tokio::test]
async fn a_refused_text_says_which_rule_it_broke() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    let reason = |r: &Resp| {
        r.body["error"]["extra"]["reason"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    for (text, want) in [
        ("   ", "empty"),
        ("\u{200B}", "empty"),
        ("a\nb", "characters"),
        ("a\u{202E}b", "characters"),
        (&"a".repeat(61), "too_long"),
        ("\u{301}a", "start"),
        ("a\u{300}\u{301}\u{302}\u{303}\u{304}", "marks"),
        ("a\u{E0067}\u{E007F}", "tags"),
    ] {
        let r = post_note(&app, &a, text).await;
        assert_eq!(r.status, 422, "{text:?}: {}", r.body);
        assert_eq!(reason(&r), want, "{text:?}");
    }
    // 61 characters with 13 code points each: the code points are what is too many.
    let syllable = format!(
        "{}{}{}",
        "\u{1100}".repeat(5),
        "\u{1161}".repeat(4),
        "\u{11A8}".repeat(4)
    );
    let r = post_note(&app, &a, &syllable.repeat(60)).await;
    assert_eq!(
        (r.status, reason(&r).as_str()),
        (422, "too_many"),
        "{}",
        r.body
    );
    assert_eq!(note_rows(&app).await, 0);
}

#[tokio::test]
async fn a_restricted_account_leaves_no_note_and_spends_nothing() {
    let slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(module_path!()).await else {
        return;
    };
    let app = app_with(db, &real_rules()).await;
    let _slot = slot;
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", a.id),
    )
    .await;
    // More tries than the limiter allows in a burst: none is stored and none counts.
    for i in 0..12 {
        let r = post_note(&app, &a, &format!("try {i}")).await;
        assert_eq!(r.status, 403, "{i}: {}", r.body);
        assert_eq!(r.code(), "account_restricted", "{i}: {}", r.body);
    }
    assert_eq!(note_rows(&app).await, 0);
    // The restriction lifts: the full allowance is there and nothing appeared meanwhile.
    exec(
        &app,
        &format!("UPDATE users SET restricted = false WHERE id = {}", a.id),
    )
    .await;
    assert!(tray(&app, &b).await.is_empty());
    for i in 0..10 {
        let r = post_note(&app, &a, &format!("note {i}")).await;
        assert_eq!(r.status, 200, "{i}: {}", r.body);
    }
}

#[tokio::test]
async fn a_liker_who_left_the_audience_is_neither_listed_nor_counted() {
    let (_slot, app) = db_app!();
    let a = seed(&app, "ana").await;
    let mut likers = Vec::new();
    for name in ["bob", "cyd", "dia", "edd", "fay", "gus"] {
        let u = seed(&app, name).await;
        mutual(&app, &a, &u).await;
        likers.push(u);
    }
    post_note(&app, &a, "likeable").await;
    let id = note_id_of(&app, &a).await;
    let path = format!("/api/v1/notes/{id}/like");
    for u in &likers {
        assert_eq!(put_json(&app, &path, &json!({}), u).await.status, 204);
    }
    let names = |r: &Resp| -> Vec<String> {
        let mut v: Vec<String> = r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["username"].as_str().unwrap().to_owned())
            .collect();
        v.sort();
        v
    };
    let r = get(&app, "/api/v1/me/note/likes", &a).await;
    assert_eq!((r.body["count"].as_i64(), names(&r).len()), (Some(6), 6));
    // bob stops following ana, ana stops following cyd, dia is muted by herself... each leaves.
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            likers[0].id, a.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            a.id, likers[1].id
        ),
    )
    .await;
    mute(&app, &likers[2], &a).await;
    exec(
        &app,
        &format!(
            "UPDATE users SET restricted = true WHERE id = {}",
            likers[3].id
        ),
    )
    .await;
    let r = get(&app, "/api/v1/me/note/likes", &a).await;
    assert_eq!(names(&r), ["fay", "gus"], "{}", r.body);
    assert_eq!(r.body["count"], 2);
    // The count on the author's own tile is the same number.
    let own = get(&app, "/api/v1/notes", &a).await;
    assert_eq!(own.body["own"]["like_count"], 2, "{}", own.body);
    // They come back when they are in the audience again: the like was kept.
    follow_row(&app, &likers[0], &a).await;
    let r = get(&app, "/api/v1/me/note/likes", &a).await;
    assert_eq!(names(&r), ["bob", "fay", "gus"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn puts_from_one_account_at_once_never_answer_a_conflict() {
    let (_slot, app) = db_app!();
    let app = std::sync::Arc::new(app);
    let a = seed(&app, "ana").await;
    for round in 0..3 {
        let tasks: Vec<_> = (0..12)
            .map(|i| {
                let (app, a) = (app.clone(), a.clone());
                tokio::spawn(async move { post_note(&app, &a, &format!("r{round} n{i}")).await })
            })
            .collect();
        for t in tasks {
            let r = t.await.unwrap();
            assert_eq!(r.status, 200, "{}", r.body);
        }
        assert_eq!(note_rows(&app).await, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_like_racing_a_replace_answers_a_like_or_a_missing_note_and_never_an_error() {
    let (_slot, app) = db_app!();
    let app = std::sync::Arc::new(app);
    let a = seed(&app, "ana").await;
    let mut fans = Vec::new();
    for i in 0..6 {
        let u = seed(&app, &format!("fan{i}")).await;
        mutual(&app, &a, &u).await;
        fans.push(u);
    }
    post_note(&app, &a, "start").await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let likers: Vec<_> = fans
        .into_iter()
        .map(|u| {
            let (app, stop) = (app.clone(), stop.clone());
            tokio::spawn(async move {
                let mut seen = Vec::new();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let id = scalar_i64(&app, "SELECT coalesce(max(id), 1) FROM notes").await;
                    let r =
                        put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &u).await;
                    seen.push(r.status);
                }
                seen
            })
        })
        .collect();
    for i in 0..40 {
        let r = post_note(&app, &a, &format!("again {i}")).await;
        assert_eq!(r.status, 200, "{i}: {}", r.body);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut all = Vec::new();
    for t in likers {
        all.extend(t.await.unwrap());
    }
    let mix = |s: u16| all.iter().filter(|c| **c == s).count();
    eprintln!(
        "likes against 40 replaces: 204 x{}, 404 x{}",
        mix(204),
        mix(404)
    );
    assert!(all.iter().all(|c| *c == 204 || *c == 404), "{all:?}");
    assert!(mix(204) > 0);
}

/// The ids a viewer's tray holds, and the ids of the notes the one visibility rule lets the
/// viewer read: the tray is its own statement, so the two must agree on every edge.
async fn readable(app: &App, who: &User) -> Vec<i64> {
    let sql = format!(
        "SELECT n.author_id FROM notes n JOIN users u ON u.id = n.author_id WHERE {} \
         ORDER BY n.author_id",
        sn_social::NOTE_VISIBLE_SQL
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(who.id)
        .fetch_all(&app.db.owner)
        .await
        .unwrap()
}

async fn on_tray(app: &App, who: &User) -> Vec<i64> {
    let r = get(app, "/api/v1/notes", who).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let mut ids: Vec<i64> = r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["author"]["id"].as_str().unwrap().parse().unwrap())
        .collect();
    if let Some(own) = r.body["own"]["author"]["id"].as_str() {
        ids.push(own.parse().unwrap());
    }
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn the_tray_and_the_rule_of_one_note_agree_on_every_edge() {
    let (_slot, app) = db_app!();
    let v = seed(&app, "vic").await;
    post_note(&app, &v, "mine").await;
    let mut cast: Vec<(User, &str)> = Vec::new();
    for label in [
        "mutual",
        "one_way_in",
        "one_way_out",
        "blocked_by_viewer",
        "blocked_by_author",
        "muted",
        "restricted",
        "suspended",
        "pending_deletion",
        "expired",
        "pending_request",
        "stranger",
        "mutual_again",
    ] {
        let u = seed(&app, label).await;
        cast.push((u, label));
    }
    for (u, label) in &cast {
        match *label {
            "one_way_in" => follow_row(&app, u, &v).await,
            "one_way_out" => follow_row(&app, &v, u).await,
            "pending_request" => {
                follow_row(&app, u, &v).await;
                exec(
                    &app,
                    &format!(
                        "INSERT INTO follow_requests (requester_id, target_id) VALUES ({}, {})",
                        v.id, u.id
                    ),
                )
                .await;
            }
            "stranger" => {}
            _ => mutual(&app, &v, u).await,
        }
        post_note(&app, u, label).await;
    }
    let by = |name: &str| cast.iter().find(|(_, l)| *l == name).unwrap().0.clone();
    block(&app, &v, &by("blocked_by_viewer")).await;
    block(&app, &by("blocked_by_author"), &v).await;
    mute(&app, &v, &by("muted")).await;
    exec(
        &app,
        &format!(
            "UPDATE users SET restricted = true WHERE id = {}",
            by("restricted").id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "UPDATE users SET state = 1 WHERE id = {}",
            by("suspended").id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "UPDATE users SET state = 2 WHERE id = {}",
            by("pending_deletion").id
        ),
    )
    .await;
    exec(&app, &format!("UPDATE notes SET created_at = now() - interval '25 hours', expires_at = now() - interval '1 hour' WHERE author_id = {}", by("expired").id)).await;
    // A suspended or erased account has no session to read with.
    let signed_in = cast
        .iter()
        .filter(|(_, l)| !matches!(*l, "suspended" | "pending_deletion"))
        .map(|(u, _)| u);
    for who in std::iter::once(&v).chain(signed_in) {
        let (rule, tray) = (readable(&app, who).await, on_tray(&app, who).await);
        assert_eq!(tray, rule, "viewer {}", who.name);
    }
    // The viewer reads exactly the two mutual followers and the own note.
    let mut want = vec![v.id, by("mutual").id, by("mutual_again").id];
    want.sort_unstable();
    assert_eq!(on_tray(&app, &v).await, want);
    // A restricted or suspended viewer reads nothing, their own note included.
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", v.id),
    )
    .await;
    assert_eq!(on_tray(&app, &v).await, readable(&app, &v).await);
}

#[tokio::test]
async fn every_answer_that_holds_a_note_is_marked_no_store() {
    let (_slot, app) = db_app!();
    let (a, b) = (seed(&app, "ana").await, seed(&app, "bob").await);
    mutual(&app, &a, &b).await;
    let put = post_note(&app, &a, "hello").await;
    let id = note_id_of(&app, &a).await;
    let list = get(&app, "/api/v1/notes", &b).await;
    let likers = get(&app, "/api/v1/me/note/likes", &a).await;
    let like = put_json(&app, &format!("/api/v1/notes/{id}/like"), &json!({}), &b).await;
    let gone = put_json(&app, "/api/v1/notes/4242/like", &json!({}), &b).await;
    let unlike = delete(&app, &format!("/api/v1/notes/{id}/like"), &b).await;
    let del = delete(&app, "/api/v1/me/note", &a).await;
    let bad = post_note(&app, &a, "").await;
    for (what, r) in [
        ("PUT /me/note", &put),
        ("GET /notes", &list),
        ("GET /me/note/likes", &likers),
        ("PUT like", &like),
        ("PUT like of a missing note", &gone),
        ("DELETE like", &unlike),
        ("DELETE /me/note", &del),
        ("a refused PUT", &bad),
    ] {
        assert_eq!(
            r.headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store"),
            "{what}"
        );
    }
}

/// The job takes its batch after it skips what another transaction holds: with a whole batch of the
/// oldest expired notes locked, the run still deletes the note behind them.
#[tokio::test]
async fn a_locked_batch_of_expired_notes_does_not_end_the_run_early() {
    let (_slot, app) = db_app!();
    // One note per account, so 501 accounts: one more than a batch.
    exec(
        &app,
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         SELECT 9000000 + g, 'locked_' || g, false, true, DATE '1990-01-01', 3, 3, 1 \
         FROM generate_series(1, 501) g",
    )
    .await;
    exec(
        &app,
        "INSERT INTO notes (author_id, id, body, created_at, expires_at) \
         SELECT 9000000 + g, 9000000 + g, 'hi', now() - interval '2 days' + g * interval '1 second', \
                now() - interval '1 day' + g * interval '1 second' \
         FROM generate_series(1, 501) g",
    )
    .await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT id FROM notes ORDER BY expires_at LIMIT 500 FOR UPDATE")
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    run_handler(&app, "note.expire", json!({})).await.unwrap();
    assert_eq!(
        note_rows(&app).await,
        500,
        "the note behind the locked batch"
    );
    holder.rollback().await.unwrap();
}
