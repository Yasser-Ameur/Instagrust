//! Reports of instants: only someone who opened one can report it, the report keeps the photo
//! for moderation although the reporter cannot see it again, and a moderator removing it writes a
//! statement of reasons as for a post.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::*;

/// What the photo of `media` holds on disk.
fn photo_bytes(media: i64) -> Vec<u8> {
    format!("jpeg-of-{media}").into_bytes()
}

/// An instant of `author` with a stored photo of one file; (instant id, media id).
async fn instant(app: &App, author: &User) -> (i64, i64) {
    let (id, media, _) = instant_of(app, author, None).await;
    (id, media)
}

/// An instant of `author` whose photo is the blob `key`, a new one when none is given (the same
/// bytes sent twice share one blob); (instant id, media id, blob key). The author's storage count
/// takes the photo's 10 bytes.
async fn instant_of(app: &App, author: &User, shared: Option<Vec<u8>>) -> (i64, i64, Vec<u8>) {
    let media = app.seeds.next_id().unwrap().as_i64();
    let key = shared
        .clone()
        .unwrap_or_else(|| Sha256::digest(format!("instant-blob-{media}").as_bytes()).to_vec());
    let name = sn_store::BlobName {
        key: sn_store::BlobKey(key.clone().try_into().unwrap()),
        ext: sn_store::Ext::Private,
    };
    let path = app.root.join("blobs").join(name.rel_path());
    sqlx::query(
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, byte_size, attached_at) \
         VALUES ($1, $2, 9, 2, $3, 10, now())",
    )
    .bind(media)
    .bind(author.id)
    .bind(Sha256::digest(format!("content-{media}").as_bytes()).to_vec())
    .execute(&app.db.owner)
    .await
    .unwrap();
    if shared.is_some() {
        sqlx::query("UPDATE blobs SET refcount = refcount + 1 WHERE key = $1 AND ext = 7")
            .bind(&key)
            .execute(&app.db.owner)
            .await
            .unwrap();
    } else {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, photo_bytes(media)).unwrap();
        sqlx::query("INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, 7, 10, 1)")
            .bind(&key)
            .execute(&app.db.owner)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO user_storage (user_id, total_bytes) VALUES ($1, 10) \
         ON CONFLICT (user_id) DO UPDATE SET total_bytes = user_storage.total_bytes + 10",
    )
    .bind(author.id)
    .execute(&app.db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO media_files (media_id, name, blob_key, blob_ext, byte_size) \
         VALUES ($1, 'img_1080', $2, 7, 10)",
    )
    .bind(media)
    .bind(&key)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO instants (id, author_id, media_id, photo_key, photo_ext, photo_width, \
         photo_height, caption) VALUES ($1, $2, $3, $4, 7, 1080, 810, 'hi')",
    )
    .bind(id)
    .bind(author.id)
    .bind(media)
    .bind(&key)
    .execute(&app.db.owner)
    .await
    .unwrap();
    (id, media, key)
}

async fn opened(app: &App, instant: i64, viewer: &User) {
    sqlx::query("INSERT INTO instant_opens (instant_id, viewer_id) VALUES ($1, $2)")
        .bind(instant)
        .bind(viewer.id)
        .execute(&app.db.owner)
        .await
        .unwrap();
}

#[tokio::test]
async fn only_someone_who_opened_an_instant_can_report_it() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let other = seed(&app, "other").await;
    let (id, _) = instant(&app, &author).await;
    // Not opened: as missing as an instant that does not exist.
    let nowhere = report(&app, &viewer, &report_body("instant", 4_242_424_242)).await;
    assert_eq!(nowhere.status, 404);
    let unopened = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!((unopened.status, &unopened.body), (404, &nowhere.body));
    opened(&app, id, &viewer).await;
    assert_eq!(
        report(&app, &other, &report_body("instant", id))
            .await
            .status,
        404
    );
    let r = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let row = report_row(&app, r.id()).await;
    assert_eq!(row["target_type"], 6);
    assert_eq!(row["target_owner_id"], author.id);
    // A block between the reporter and the author ends the report like it does for a post.
    block(&app, &author, &viewer).await;
    assert_eq!(
        report(&app, &viewer, &report_body("instant", id))
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn a_report_keeps_the_photo_for_moderation() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let (id, media) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let r = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let held = count(
        &app,
        &format!(
            "SELECT count(*) FROM evidence_holds h JOIN media_files f ON f.blob_key = h.blob_key \
             WHERE f.media_id = {media} AND h.report_id = {}",
            r.id()
        ),
    )
    .await;
    assert_eq!(held, 1);
    let days = sn_core::Config::for_tests().safety.evidence_hold_days;
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM evidence_holds WHERE report_id = {} AND until BETWEEN \
                 now() + interval '{days} days' - interval '1 minute' AND now() + interval '{days} days'",
                r.id()
            )
        )
        .await,
        1
    );
    // The author deletes it from the archive; the held photo stays.
    exec(
        &app,
        &format!("UPDATE instants SET state = 5 WHERE id = {id}"),
    )
    .await;
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM evidence_holds WHERE report_id = {}",
                r.id()
            )
        )
        .await,
        1
    );
}

#[tokio::test]
async fn a_moderator_removes_an_instant_with_a_statement() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, _) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let report_id = report(&app, &viewer, &report_body("instant", id))
        .await
        .id();
    // The moderator sees it, including its photo's view, although the reporter cannot.
    let v = get(&app, &format!("/api/v1/mod/instants/{id}"), &moderator).await;
    assert_eq!(v.status, 200, "{}", v.body);
    assert_eq!(v.body["caption"], "hi");
    assert_eq!(v.body["author"]["username"], "author");
    assert_eq!(
        get(&app, &format!("/api/v1/mod/instants/{id}"), &viewer)
            .await
            .status,
        403
    );
    let body: Value = json!({
        "target_type": "instant",
        "target_id": id.to_string(),
        "action": "remove",
        "ground": "terms",
        "reference": "Terms 4.2, harassment",
        "facts": "The photo was sent to harass.",
        "report_ids": [report_id.to_string()],
        "block_reupload": false,
        "preserve": false,
    });
    let r = post_json(&app, "/api/v1/mod/actions", &body, &moderator).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM instants WHERE id = {id}")
        )
        .await,
        3
    );
    let sid: i64 = r.body["statement_id"].as_str().unwrap().parse().unwrap();
    let view = get(&app, &format!("/api/v1/me/statements/{sid}"), &author).await;
    assert_eq!(view.status, 200, "{}", view.body);
    assert_eq!(view.body["target_type"], "instant");
    // Suspending the user is a decision an instant takes too; a restriction is not.
    let mut restrict = body.clone();
    restrict["action"] = json!("restrict");
    let r = post_json(&app, "/api/v1/mod/actions", &restrict, &moderator).await;
    assert_eq!(r.status, 422, "{}", r.body);
}

use axum::http::header;
use base64::Engine as _;

/// A moderator's `GET /mod/instants/{id}` and the photo bytes it carries, if any.
async fn mod_view(app: &App, moderator: &User, id: i64) -> (Resp, Option<Vec<u8>>) {
    let r = get(app, &format!("/api/v1/mod/instants/{id}"), moderator).await;
    let photo = r.body["photo"]["data"]
        .as_str()
        .map(|d| base64::engine::general_purpose::STANDARD.decode(d).unwrap());
    (r, photo)
}

/// A GET through the full router, which has the author's own routes and the media ones.
async fn get_full(app: &App, path: &str, who: &User) -> Resp {
    send(&app.full, request("GET", path, None, Some(&who.sid))).await
}

async fn delete_own(app: &App, who: &User, id: i64) -> Resp {
    send(
        &app.full,
        request(
            "DELETE",
            &format!("/api/v1/me/instants/{id}"),
            None,
            Some(&who.sid),
        ),
    )
    .await
}

async fn run_expire(app: &App) {
    let handlers = app.social.handlers();
    let handler = handlers
        .iter()
        .find(|h| h.kind() == "instants.expire")
        .unwrap();
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "instants.expire".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 3,
        lease_token: 1,
        owner_id: None,
    };
    handler.run(&job).await.unwrap();
}

#[tokio::test]
async fn the_moderator_gets_the_photo_in_a_no_store_answer_and_it_is_audited() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let moderator = seed(&app, "moderator").await;
    let viewer = seed(&app, "viewer").await;
    make_moderator(&app, &moderator).await;
    let (id, media) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    // A moderator reads an instant only once it is reported.
    let first = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(first.status, 201, "{}", first.body);
    let (r, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(photo, Some(photo_bytes(media)));
    assert_eq!(r.body["photo"]["content_type"], "image/jpeg");
    // No address anywhere in the answer.
    assert!(!r.body.to_string().contains("http"), "{}", r.body);
    assert!(r.body["media"].is_null());
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM audit_log WHERE action = 'mod.report_viewed'"
        )
        .await,
        1
    );
    // Not for a reader who is no moderator.
    let (r, _) = mod_view(&app, &viewer, id).await;
    assert_eq!(r.status, 403);
    // Opened by the one who reported it: the console says so.
    let (r, _) = mod_view(&app, &moderator, id).await;
    // The time only: a moderator never learns who reported.
    assert_eq!(r.body["reporters_opened"].as_array().map(Vec::len), Some(1));
    assert!(r.body["reporters_opened"][0]["opened_at"].is_string());
    assert!(r.body["reporters_opened"][0].get("user_id").is_none());
    assert!(!r.body.to_string().contains(&viewer.id.to_string()));
}

#[tokio::test]
async fn held_evidence_is_read_after_the_author_deletes_it_and_after_a_removal() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, media) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let r = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let report_id = r.id();
    // The author deletes it: absent to them, still there for the moderator, photo and caption.
    assert_eq!(delete_own(&app, &author, id).await.status, 204);
    assert_eq!(delete_own(&app, &author, id).await.status, 404);
    let (v, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!(v.status, 200, "{}", v.body);
    assert_eq!(photo, Some(photo_bytes(media)));
    assert_eq!(v.body["caption"], "hi");
    assert_eq!(v.body["state"], "deleted_by_author");
    assert_eq!(v.body["author"]["username"], "author");
    // The moderator decides: removing it keeps the evidence and answers the reporter's report.
    let body = json!({
        "target_type": "instant",
        "target_id": id.to_string(),
        "action": "remove",
        "ground": "terms",
        "reference": "Terms 4.2, harassment",
        "facts": "The photo was sent to harass.",
        "report_ids": [report_id.to_string()],
        "block_reupload": false,
        "preserve": false,
    });
    let a = post_json(&app, "/api/v1/mod/actions", &body, &moderator).await;
    assert_eq!(a.status, 201, "{}", a.body);
    let (v, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!(v.body["state"], "removed");
    assert_eq!(photo, Some(photo_bytes(media)));
    // Once the hold ends the row goes at the next run of the job, and with it the way to the photo.
    run_expire(&app).await;
    assert_eq!(mod_view(&app, &moderator, id).await.0.status, 200);
    exec(
        &app,
        "UPDATE evidence_holds SET until = now() - interval '1 second'",
    )
    .await;
    run_expire(&app).await;
    assert_eq!(mod_view(&app, &moderator, id).await.0.status, 404);
}

#[tokio::test]
async fn held_evidence_is_read_after_the_author_is_erased() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, media) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    assert_eq!(
        report(&app, &viewer, &report_body("instant", id))
            .await
            .status,
        201
    );
    app.social
        .purge_user(sn_core::Id::from_i64(author.id))
        .await
        .unwrap();
    exec(&app, &format!("DELETE FROM users WHERE id = {}", author.id)).await;
    let (v, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!(v.status, 200, "{}", v.body);
    assert_eq!(photo, Some(photo_bytes(media)));
    assert_eq!(v.body["caption"], "hi");
    assert!(v.body["author"].is_null());
    assert_eq!(v.body["author_id"], author.id.to_string());
}

/// Everything its author can ask about an instant and its photo, with the ids taken out, so two
/// instants can be compared answer by answer: the media route, the data export's file list, the
/// storage count, the archive, the detail and the photo route.
async fn author_view(app: &App, author: &User, id: i64, media: i64) -> Vec<String> {
    let plain = |r: &Resp| {
        format!("{} {}", r.status, r.body)
            .replace(&id.to_string(), "ID")
            .replace(&media.to_string(), "MEDIA")
    };
    let mut out = Vec::new();
    for path in [
        format!("/api/v1/media/{media}"),
        "/api/v1/me/storage".to_owned(),
        "/api/v1/me/instants".to_owned(),
        format!("/api/v1/me/instants/{id}"),
        format!("/api/v1/me/instants/{id}/photo"),
    ] {
        out.push(plain(&get_full(app, &path, author).await));
    }
    let files = app
        .media
        .export_files(sn_core::Id::from_i64(author.id))
        .await
        .unwrap();
    out.push(format!("export files {}", files.len()));
    let export = app
        .social
        .export_user(sn_core::Id::from_i64(author.id))
        .await
        .unwrap();
    out.push(format!(
        "sent {}",
        export["instants"]["sent"].as_array().map_or(0, Vec::len)
    ));
    out
}

#[tokio::test]
async fn a_deleted_instant_is_as_absent_to_its_author_held_or_not() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let viewer = seed(&app, "viewer").await;
    let held_author = seed(&app, "held").await;
    let plain_author = seed(&app, "plain").await;
    let (held, held_media) = instant(&app, &held_author).await;
    let (plain, plain_media) = instant(&app, &plain_author).await;
    for id in [held, plain] {
        opened(&app, id, &viewer).await;
    }
    // Only one of them is reported, so only one is held.
    assert_eq!(
        report(&app, &viewer, &report_body("instant", held))
            .await
            .status,
        201
    );
    assert_eq!(delete_own(&app, &held_author, held).await.status, 204);
    assert_eq!(delete_own(&app, &plain_author, plain).await.status, 204);
    let after_held = author_view(&app, &held_author, held, held_media).await;
    let after_plain = author_view(&app, &plain_author, plain, plain_media).await;
    assert_eq!(after_held, after_plain);
    // The photo is gone from the author and from their storage, the held one's bytes stay.
    assert!(after_held[0].starts_with("404"), "{}", after_held[0]);
    assert!(
        after_held[1].contains("\"total_bytes\":0"),
        "{}",
        after_held[1]
    );
    assert_eq!(after_held[5], "export files 0");
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM media_assets WHERE id = {held_media}")
        )
        .await,
        4
    );
}

#[tokio::test]
async fn a_removed_instant_is_as_absent_to_its_author_held_or_not() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let held_author = seed(&app, "held").await;
    let plain_author = seed(&app, "plain").await;
    let (held, held_media) = instant(&app, &held_author).await;
    let (plain, plain_media) = instant(&app, &plain_author).await;
    let mut reports = Vec::new();
    for id in [held, plain] {
        opened(&app, id, &viewer).await;
        let r = report(&app, &viewer, &report_body("instant", id)).await;
        assert_eq!(r.status, 201, "{}", r.body);
        reports.push(r.id());
    }
    // One report is decided and its hold ends; the other stays held.
    for (id, report_id) in [held, plain].into_iter().zip(reports) {
        let body = instant_action(id, "remove", &[report_id], false);
        let a = post_json(&app, "/api/v1/mod/actions", &body, &moderator).await;
        assert_eq!(a.status, 201, "{}", a.body);
    }
    exec(
        &app,
        &format!(
            "UPDATE evidence_holds SET until = now() - interval '1 second' \
             WHERE instant_id = {plain}"
        ),
    )
    .await;
    run_expire(&app).await;
    assert_eq!(
        author_view(&app, &held_author, held, held_media).await,
        author_view(&app, &plain_author, plain, plain_media).await
    );
    let (v, photo) = mod_view(&app, &moderator, held).await;
    assert_eq!(v.status, 200, "{}", v.body);
    assert!(photo.is_some());
}

#[tokio::test]
async fn a_moderator_reads_an_instant_only_while_it_is_reported_or_held() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, media) = instant(&app, &author).await;
    // Live and unreported: as missing as one that does not exist, whatever its state.
    opened(&app, id, &viewer).await;
    let never = mod_view(&app, &moderator, 4_242_424_242).await.0;
    let (r, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!((r.status, &r.body), (never.status, &never.body));
    assert!(photo.is_none());
    // Reported: the photo.
    let reported = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(reported.status, 201, "{}", reported.body);
    let (r, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(photo, Some(photo_bytes(media)));
    // The report is closed and the hold has ended: missing again.
    exec(&app, "UPDATE reports SET state = 2").await;
    assert_eq!(mod_view(&app, &moderator, id).await.0.status, 200);
    exec(
        &app,
        "UPDATE evidence_holds SET until = now() - interval '1 second'",
    )
    .await;
    let (r, photo) = mod_view(&app, &moderator, id).await;
    assert_eq!((r.status, &r.body), (never.status, &never.body));
    assert!(photo.is_none());
    // The refused read was not audited as a view of an instant.
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM audit_log WHERE action = 'mod.report_viewed'"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn a_hold_covers_the_instant_it_was_placed_for_and_not_one_with_the_same_photo() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (reported, _, key) = instant_of(&app, &author, None).await;
    let (twin, twin_media, _) = instant_of(&app, &author, Some(key.clone())).await;
    for id in [reported, twin] {
        opened(&app, id, &viewer).await;
    }
    assert_eq!(
        report(&app, &viewer, &report_body("instant", reported))
            .await
            .status,
        201
    );
    // The twin is not reported: deleting it takes it away at once, for everyone.
    assert_eq!(delete_own(&app, &author, twin).await.status, 204);
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM instants WHERE id = {twin}")
        )
        .await,
        0
    );
    assert_eq!(mod_view(&app, &moderator, twin).await.0.status, 404);
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM media_assets WHERE id = {twin_media}")
        )
        .await,
        4
    );
    // The reported one is still read, and its bytes outlive the twin's release.
    let (v, photo) = mod_view(&app, &moderator, reported).await;
    assert_eq!(v.status, 200, "{}", v.body);
    assert!(photo.is_some());
    assert_eq!(delete_own(&app, &author, reported).await.status, 204);
    assert_eq!(mod_view(&app, &moderator, reported).await.0.status, 200);
}

/// The two states of a report racing the author's delete, with the delete holding the row first:
/// the report waits for it, finds the instant gone and is refused as missing, with nothing stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_report_that_loses_the_race_with_a_delete_is_refused_and_stores_nothing() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let (id, _) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let mut delete = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM instants WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *delete)
        .await
        .unwrap();
    let reporting = {
        let app_full = app.full.clone();
        let sid = viewer.sid.clone();
        tokio::spawn(async move {
            send(
                &app_full,
                request(
                    "POST",
                    "/api/v1/reports",
                    Some(&report_body("instant", id)),
                    Some(&sid),
                ),
            )
            .await
        })
    };
    waiters(&app, 1).await;
    sqlx::query("DELETE FROM instants WHERE id = $1")
        .bind(id)
        .execute(&mut *delete)
        .await
        .unwrap();
    delete.commit().await.unwrap();
    let r = reporting.await.unwrap();
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(count(&app, "SELECT count(*) FROM reports").await, 0);
    assert_eq!(count(&app, "SELECT count(*) FROM evidence_holds").await, 0);
}

#[tokio::test]
async fn a_moderator_removes_the_tombstone_of_an_erased_author() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, _) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let reported = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(reported.status, 201, "{}", reported.body);
    assert_eq!(delete_own(&app, &author, id).await.status, 204);
    app.social
        .purge_user(sn_core::Id::from_i64(author.id))
        .await
        .unwrap();
    exec(&app, &format!("DELETE FROM users WHERE id = {}", author.id)).await;
    let body = json!({
        "target_type": "instant", "target_id": id.to_string(), "action": "remove",
        "ground": "terms", "reference": "Terms 4.2", "facts": "harassment",
        "report_ids": [reported.id().to_string()], "block_reupload": false, "preserve": false,
    });
    let a = post_json(&app, "/api/v1/mod/actions", &body, &moderator).await;
    assert_eq!(a.status, 201, "{}", a.body);
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM instants WHERE id = {id}")
        )
        .await,
        3
    );
    let (v, _) = mod_view(&app, &moderator, id).await;
    assert_eq!(v.body["state"], "removed");
}

/// A `POST /mod/actions` body about an instant.
fn instant_action(id: i64, action: &str, reports: &[i64], preserve: bool) -> Value {
    json!({
        "target_type": "instant", "target_id": id.to_string(), "action": action,
        "ground": "terms", "reference": "Terms 4.2", "facts": "harassment",
        "report_ids": reports.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "block_reupload": false, "preserve": preserve,
    })
}

#[tokio::test]
async fn a_decision_about_an_instant_needs_an_open_report_of_that_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    // Three instants nobody reported, and a fourth whose report is open.
    let (bare, _) = instant(&app, &author).await;
    let (other_target, _) = instant(&app, &author).await;
    let (closed_target, _) = instant(&app, &author).await;
    let (reported, _) = instant(&app, &author).await;
    for id in [other_target, closed_target, reported] {
        opened(&app, id, &viewer).await;
    }
    let open_report = report(&app, &viewer, &report_body("instant", reported))
        .await
        .id();
    let closed_report = report(&app, &viewer, &report_body("instant", closed_target))
        .await
        .id();
    // The second report is closed and its hold has ended: the closed instant is unread again.
    exec(
        &app,
        &format!("UPDATE reports SET state = 2 WHERE id = {closed_report}"),
    )
    .await;
    exec(
        &app,
        &format!("DELETE FROM evidence_holds WHERE report_id = {closed_report}"),
    )
    .await;
    let holds = "SELECT count(*) FROM evidence_holds";
    let held_before = count(&app, holds).await;
    let never = mod_view(&app, &moderator, 4_242_424_242).await.0;
    for action in ["dismiss", "remove", "suspend_user"] {
        for preserve in [true, false] {
            for (target, reports, what) in [
                (bare, vec![], "no report"),
                (bare, vec![open_report], "a report of another instant"),
                (closed_target, vec![closed_report], "a closed report"),
            ] {
                let r = post_json(
                    &app,
                    "/api/v1/mod/actions",
                    &instant_action(target, action, &reports, preserve),
                    &moderator,
                )
                .await;
                assert_eq!(
                    (r.status, &r.body),
                    (never.status, &never.body),
                    "{action} preserve {preserve} with {what}"
                );
            }
        }
    }
    assert_eq!(count(&app, holds).await, held_before);
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        0
    );
    for id in [bare, closed_target] {
        let (r, photo) = mod_view(&app, &moderator, id).await;
        assert_eq!((r.status, &r.body), (never.status, &never.body));
        assert!(photo.is_none());
    }
    // The open report of its own instant still decides it.
    let r = post_json(
        &app,
        "/api/v1/mod/actions",
        &instant_action(reported, "dismiss", &[open_report], false),
        &moderator,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
}

async fn run_blob_gc(app: &App) {
    let handlers = app.media.handlers();
    let handler = handlers.iter().find(|h| h.kind() == "blob.gc").unwrap();
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "blob.gc".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 3,
        lease_token: 1,
        owner_id: None,
    };
    handler.run(&job).await.unwrap();
}

#[tokio::test]
async fn a_moderator_decision_adds_no_time_to_the_hold_of_a_deleted_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let first = seed(&app, "first").await;
    let second = seed(&app, "second").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, media, key) = instant_of(&app, &author, None).await;
    let mut reports = Vec::new();
    for viewer in [&first, &second] {
        opened(&app, id, viewer).await;
        let r = report(&app, viewer, &report_body("instant", id)).await;
        assert_eq!(r.status, 201, "{}", r.body);
        reports.push(r.id());
    }
    assert_eq!(delete_own(&app, &author, id).await.status, 204);
    // The last day of the hold: a decision with preserve must not give it more.
    exec(
        &app,
        "UPDATE evidence_holds SET until = now() + interval '1 day'",
    )
    .await;
    let holds = "SELECT report_id::text || ' ' || until::text || ' ' || instant_id::text \
                 FROM evidence_holds ORDER BY report_id";
    let before: Vec<String> = sqlx::query_scalar(holds)
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(before.len(), 2);
    for report_id in reports {
        let r = post_json(
            &app,
            "/api/v1/mod/actions",
            &instant_action(id, "dismiss", &[report_id], true),
            &moderator,
        )
        .await;
        assert_eq!(r.status, 201, "{}", r.body);
    }
    let after: Vec<String> = sqlx::query_scalar(holds)
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(after, before);
    // The hold ends: the row goes at the next run and the bytes at the blob collection after.
    exec(
        &app,
        "UPDATE evidence_holds SET until = now() - interval '1 second'",
    )
    .await;
    run_expire(&app).await;
    assert_eq!(mod_view(&app, &moderator, id).await.0.status, 404);
    assert_eq!(
        count(
            &app,
            &format!("SELECT count(*) FROM instants WHERE id = {id}")
        )
        .await,
        0
    );
    exec(
        &app,
        "UPDATE blobs SET zero_since = now() - interval '2 hours'",
    )
    .await;
    run_blob_gc(&app).await;
    let name = sn_store::BlobName {
        key: sn_store::BlobKey(key.try_into().unwrap()),
        ext: sn_store::Ext::Private,
    };
    assert!(
        !app.root.join("blobs").join(name.rel_path()).exists(),
        "{media}"
    );
}

#[tokio::test]
async fn a_removal_of_what_its_author_deleted_tells_the_reporter_and_not_the_author() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, _) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let reported = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(reported.status, 201, "{}", reported.body);
    assert_eq!(delete_own(&app, &author, id).await.status, 204);
    let a = post_json(
        &app,
        "/api/v1/mod/actions",
        &instant_action(id, "remove", &[reported.id()], false),
        &moderator,
    )
    .await;
    assert_eq!(a.status, 201, "{}", a.body);
    assert!(a.body["statement_id"].is_null(), "{}", a.body);
    assert_eq!(
        count(
            &app,
            &format!("SELECT state::bigint FROM instants WHERE id = {id}")
        )
        .await,
        3
    );
    // Nothing on the author's side: no statement stored for them and no notification.
    let author_side = format!(
        "SELECT (SELECT count(*) FROM statements_of_reasons WHERE user_id = {0}) \
              + (SELECT count(*) FROM notifications WHERE user_id = {0})",
        author.id
    );
    assert_eq!(count(&app, &author_side).await, 0);
    // The reporter gets the outcome of the report.
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM reports WHERE id = {} AND state <> 0",
                reported.id()
            )
        )
        .await,
        1
    );
    let handler = app
        .safety
        .handlers()
        .into_iter()
        .find(|h| h.kind() == "moderation.decided")
        .unwrap();
    let payloads: Vec<String> =
        sqlx::query_scalar("SELECT payload::text FROM jobs WHERE kind = 'moderation.decided'")
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    assert_eq!(payloads.len(), 1);
    let mut job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "moderation.decided".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 5,
        lease_token: 1,
        owner_id: None,
    };
    job.payload = serde_json::from_str(&payloads[0]).unwrap();
    handler.run(&job).await.unwrap();
    assert_eq!(
        count(
            &app,
            &format!(
                "SELECT count(*) FROM notifications WHERE user_id = {} AND kind = 7",
                viewer.id
            )
        )
        .await,
        1
    );
    assert_eq!(count(&app, &author_side).await, 0);
    // The decision is in the audit log.
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM audit_log WHERE action = 'mod.action'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn an_instant_nobody_reported_answers_every_decision_as_a_missing_one_does() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let staff = seed(&app, "staff").await;
    let erased = seed(&app, "erased").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    make_moderator(&app, &staff).await;
    // An instant whose open report is the only one any decision below names, and four that
    // nobody reported: a plain one, one of a moderator (a decision about it is an admin's), one
    // of an author who is erased, and one whose row went after a report that named it.
    let (reported, _) = instant(&app, &author).await;
    let (bare, _) = instant(&app, &author).await;
    let (staffs, _) = instant(&app, &staff).await;
    let (orphan, _) = instant(&app, &erased).await;
    let (row_gone, _) = instant(&app, &author).await;
    for id in [reported, row_gone] {
        opened(&app, id, &viewer).await;
    }
    let open_report = report(&app, &viewer, &report_body("instant", reported))
        .await
        .id();
    let gone_report = report(&app, &viewer, &report_body("instant", row_gone))
        .await
        .id();
    exec(&app, &format!("DELETE FROM instants WHERE id = {row_gone}")).await;
    exec(
        &app,
        &format!("UPDATE reports SET state = 2 WHERE id = {gone_report}"),
    )
    .await;
    app.social
        .purge_user(sn_core::Id::from_i64(erased.id))
        .await
        .unwrap();
    exec(&app, &format!("DELETE FROM users WHERE id = {}", erased.id)).await;
    let never = mod_view(&app, &moderator, 4_242_424_242).await.0;
    assert_eq!(never.status, 404);
    for action in ["dismiss", "remove", "suspend_user", "close_gone"] {
        for target in [bare, staffs, orphan, row_gone] {
            let r = post_json(
                &app,
                "/api/v1/mod/actions",
                &instant_action(target, action, &[open_report], false),
                &moderator,
            )
            .await;
            assert_eq!(
                (r.status, &r.body),
                (never.status, &never.body),
                "{action} on instant {target}"
            );
        }
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM moderation_actions").await,
        0
    );
}

#[tokio::test]
async fn a_suspension_through_an_instant_its_author_deleted_names_no_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "author").await;
    let viewer = seed(&app, "viewer").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let (id, _) = instant(&app, &author).await;
    opened(&app, id, &viewer).await;
    let reported = report(&app, &viewer, &report_body("instant", id)).await;
    assert_eq!(reported.status, 201, "{}", reported.body);
    assert_eq!(delete_own(&app, &author, id).await.status, 204);
    let a = post_json(
        &app,
        "/api/v1/mod/actions",
        &instant_action(id, "suspend_user", &[reported.id()], false),
        &moderator,
    )
    .await;
    assert_eq!(a.status, 201, "{}", a.body);
    // The suspension still tells the author why, in a statement about their account.
    assert!(a.body["statement_id"].is_string(), "{}", a.body);
    let named: Vec<(String, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT body->>'target_type', body->>'target_id' FROM statements_of_reasons WHERE user_id = {}",
        author.id
    )))
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].0, "user");
    assert_ne!(named[0].1.as_deref(), Some(id.to_string().as_str()));
}

/// The refusal of an unknown kind of target names every kind the route takes, so a person who
/// mistyped one is told that `note` and `instant` are among them.
#[tokio::test]
async fn the_refusal_of_a_target_type_names_the_note_and_the_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let reporter = seed(&app, "reporter").await;
    let moderator = seed(&app, "moderator").await;
    make_moderator(&app, &moderator).await;
    let r = report(&app, &reporter, &report_body("bogus", 1)).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let said = r.body["error"]["message"].as_str().unwrap().to_owned();
    assert!(said.contains("note") && said.contains("instant"), "{said}");
    let action = json!({
        "target_type": "bogus",
        "target_id": "1",
        "action": "dismiss",
        "ground": "terms",
        "reference": "r",
        "facts": "f",
        "report_ids": [],
        "block_reupload": false,
        "preserve": false,
    });
    let r = post_json(&app, "/api/v1/mod/actions", &action, &moderator).await;
    assert_eq!(r.status, 422, "{}", r.body);
    let said = r.body["error"]["message"].as_str().unwrap().to_owned();
    assert!(said.contains("note") && said.contains("instant"), "{said}");
}
