#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The moderation and user lifecycle hooks of the media service: blocked content hashes refused
//! at complete (R45, DESIGN 4.9.1), and the purge and export of a user's media (DESIGN 4.2.6,
//! 6.2).

mod common;

use axum::http::StatusCode;
use common::db::Env;
use common::image_fixture;
use sn_core::Id;
use sn_store::BlobStore;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(image_fixture(name)).unwrap()
}

async fn count(env: &Env, sql: &str, user: Id) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn blocked_hash_refused_at_complete() {
    let Some(env) = Env::new("blocked_hash_refused_at_complete").await else {
        return;
    };
    let (author, other) = (env.user().await, env.user().await);
    let bytes = fixture("landscape.jpg");
    let removed = env.image(author, &bytes).await;

    let action = env.ids.next_id().unwrap();
    let mut conn = env.db.app.acquire().await.unwrap();
    env.media
        .add_blocked_hash(&mut conn, removed, action)
        .await
        .unwrap();
    // A second removal of the same content keeps the first action and changes nothing.
    env.media
        .add_blocked_hash(&mut conn, removed, env.ids.next_id().unwrap())
        .await
        .unwrap();
    let rows: Vec<(i64,)> = sqlx::query_as("SELECT action_id FROM blocked_hashes")
        .fetch_all(&env.db.app)
        .await
        .unwrap();
    assert_eq!(rows, vec![(action.as_i64(),)]);
    // An asset that does not exist blocks nothing and says so.
    assert!(
        env.media
            .add_blocked_hash(&mut conn, Id::from_i64(424_242), action)
            .await
            .is_err()
    );
    drop(conn);

    for user in [other, author] {
        let assets_before = count(
            &env,
            "SELECT count(*) FROM media_assets WHERE owner_id = $1",
            user,
        )
        .await;
        let (status, body) = env.upload(user, "post_image", "image/jpeg", &bytes).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "validation_failed");
        assert_eq!(body["error"]["message"], "content not allowed");
        assert_eq!(
            count(
                &env,
                "SELECT count(*) FROM media_assets WHERE owner_id = $1",
                user
            )
            .await,
            assets_before,
            "no asset is made"
        );
        assert_eq!(
            count(
                &env,
                "SELECT count(*) FROM jobs WHERE owner_id = $1 AND kind = 'media.process_image'",
                user
            )
            .await,
            i64::from(user == author),
            "no job is queued for the refused upload"
        );
    }
    // Other content still passes.
    let (status, body) = env
        .upload(other, "post_image", "image/png", &fixture("small.png"))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    env.assert_no_open_transaction().await;
}

/// `purge_user` (DESIGN 6.2, step 5 of the purge order): every asset of the user released and
/// gone, every ciphertext reference the user's uploads held given back, open uploads and their
/// parts gone, the storage row gone; blobs another user shares keep that user's reference; a
/// queued job of a purged asset does nothing; a second purge changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn purge_user_releases_everything_once() {
    if !common::worker_env_ready("purge_user_releases_everything_once") {
        return;
    }
    let Some(env) = Env::new("purge_user_releases_everything_once").await else {
        return;
    };
    let (gone, stays) = (env.user().await, env.user().await);
    let shared = fixture("landscape.jpg");
    let ready = env.image(gone, &shared).await;
    let kept = env.image(stays, &shared).await;
    env.drain("media.process_image").await;
    let pending = env.image(gone, &fixture("small.png")).await;
    let unregistered = env.ciphertext(gone, b"an attachment never claimed").await;
    let claimed = env
        .ciphertext(gone, b"an attachment claimed by a message")
        .await;
    let mut tx = env.db.app.begin().await.unwrap();
    env.media
        .claim_ciphertext(
            &mut tx,
            gone,
            claimed,
            sn_media::UploadPurpose::ChatAttachment,
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (status, body) = env.create(gone, "post_image", 100, "image/jpeg").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let open = body["upload_id"].as_str().unwrap().to_owned();
    env.put(gone, &open, 0, &[0xFF; 10]).await;
    let pending_part: String =
        sqlx::query_scalar("SELECT staging_file FROM media_assets WHERE id = $1")
            .bind(pending.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    let pending_part = env
        .store
        .staging_path(pending_part.strip_prefix("staging/").unwrap());
    assert!(pending_part.is_file());
    assert!(env.store_staging(&open).is_file());
    let ready_files = env.files_of(ready).await;
    let kept_files = env.files_of(kept).await;
    assert_eq!(ready_files, kept_files, "the two users share every blob");

    for round in 0..2 {
        env.media.purge_user(gone).await.unwrap();
        for (what, sql) in [
            (
                "assets",
                "SELECT count(*) FROM media_assets WHERE owner_id = $1",
            ),
            (
                "uploads",
                "SELECT count(*) FROM uploads WHERE owner_id = $1",
            ),
            (
                "storage",
                "SELECT count(*) FROM user_storage WHERE user_id = $1",
            ),
        ] {
            assert_eq!(
                count(&env, sql, gone).await,
                0,
                "{what} after purge {round}"
            );
        }
        for name in &kept_files {
            assert_eq!(
                env.refcount(*name).await,
                Some(1),
                "the other user's reference"
            );
        }
        for name in [unregistered, claimed] {
            assert_eq!(env.refcount(name).await, Some(0));
        }
        assert!(!pending_part.exists(), "the pending asset's part is gone");
        assert!(
            !env.store_staging(&open).exists(),
            "the open upload's part is gone"
        );
        env.check_invariant(true).await;
        env.check_storage().await;
    }
    // The pending asset's job finds nothing to do.
    assert!(
        env.drive("media.process_image")
            .await
            .is_some_and(|(_, outcome)| outcome.is_ok())
    );
    assert_eq!(count(&env, "SELECT count(*) FROM media_files f JOIN media_assets m ON m.id = f.media_id WHERE m.owner_id = $1", gone).await, 0);
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    for name in [unregistered, claimed] {
        assert!(!env.blob_path(name).exists());
    }
    for name in &kept_files {
        assert!(env.blob_path(*name).is_file());
    }
    assert_eq!(env.media.views(&[kept]).await.unwrap().len(), 1);
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

/// `export_files` for images: the largest rendition of each ready asset of the user, as
/// `media/<id>.jpg`, oldest first; failed, waiting, released and other users' assets are left
/// out. The video layout is checked with FFmpeg in `video_job.rs`.
#[tokio::test(flavor = "multi_thread")]
async fn export_files_lists_largest_image_renditions() {
    if !common::worker_env_ready("export_files_lists_largest_image_renditions") {
        return;
    }
    let Some(env) = Env::new("export_files_lists_largest_image_renditions").await else {
        return;
    };
    let (user, stranger) = (env.user().await, env.user().await);
    let wide = env.image(user, &fixture("landscape.jpg")).await;
    let small = env.image(user, &fixture("small.png")).await;
    let failed = env.image(user, &fixture("tiny.gif")).await;
    let released = env.image(user, &fixture("still.webp")).await;
    env.image(stranger, &fixture("landscape.jpg")).await;
    env.drain("media.process_image").await;
    let waiting = env.image(user, &fixture("small.png")).await;
    assert_eq!(env.media_state(failed).await.0, 3);
    assert_eq!(env.media_state(waiting).await.0, 0);
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, released).await.unwrap();
    tx.commit().await.unwrap();

    let largest = |media: Id| {
        let env = &env;
        async move {
            let row: (Vec<u8>, i16) = sqlx::query_as(
                "SELECT blob_key, blob_ext FROM media_files WHERE media_id = $1 \
                 AND name LIKE 'img%' ORDER BY width DESC LIMIT 1",
            )
            .bind(media.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
            common::db::name_of(&row.0, row.1)
        }
    };
    let files = env.media.export_files(user).await.unwrap();
    assert_eq!(
        files,
        vec![
            (format!("media/{wide}.jpg"), largest(wide).await),
            (format!("media/{small}.jpg"), largest(small).await),
        ]
    );
    assert!(
        env.media
            .export_files(Id::from_i64(9_999))
            .await
            .unwrap()
            .is_empty()
    );
}

/// Opens a transaction holding the user's row as a purge does, first.
async fn hold_user(env: &Env, user: Id) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = env.db.app.begin().await.unwrap();
    sqlx::query("SELECT state FROM users WHERE id = $1 FOR UPDATE")
        .bind(user.as_i64())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx
}

/// A complete takes the user's row first, as the purge does: while a purge holds it the complete
/// waits, and once the purge has marked the user gone it answers 404 and makes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn complete_waits_for_the_user_row_and_answers_404_after_a_purge() {
    let Some(env) = Env::new("complete_waits_for_the_user_row").await else {
        return;
    };
    let user = env.user().await;
    let bytes = fixture("landscape.jpg");
    let (status, body) = env
        .create(user, "post_image", bytes.len() as u64, "image/jpeg")
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = body["upload_id"].as_str().unwrap().to_owned();
    assert_eq!(
        env.put(user, &upload, 0, &bytes).await.0,
        StatusCode::NO_CONTENT
    );
    let mut purge = hold_user(&env, user).await;
    let complete = env.complete(user, &upload);
    tokio::pin!(complete);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut complete)
            .await
            .is_err(),
        "the complete waits for the user's row"
    );
    sqlx::query("UPDATE users SET state = 2 WHERE id = $1")
        .bind(user.as_i64())
        .execute(&mut *purge)
        .await
        .unwrap();
    purge.commit().await.unwrap();
    let (status, body) = complete.await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        count(
            &env,
            "SELECT count(*) FROM media_assets WHERE owner_id = $1",
            user
        )
        .await,
        0
    );
    env.assert_no_open_transaction().await;
}

/// `purge_user` takes the user's row before anything of the user's media, so it waits for a
/// complete that holds it and then sees what that complete made.
#[tokio::test(flavor = "multi_thread")]
async fn purge_takes_the_user_row_first() {
    let Some(env) = Env::new("purge_takes_the_user_row_first").await else {
        return;
    };
    let user = env.user().await;
    env.image(user, &fixture("landscape.jpg")).await;
    let held = hold_user(&env, user).await;
    let purge = env.media.purge_user(user);
    tokio::pin!(purge);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut purge)
            .await
            .is_err(),
        "the purge waits for the user's row"
    );
    held.commit().await.unwrap();
    purge.await.unwrap();
    assert_eq!(
        count(
            &env,
            "SELECT count(*) FROM media_assets WHERE owner_id = $1",
            user
        )
        .await,
        0
    );
}

/// The hash a complete computes is kept on the upload row, so a refused complete of the same
/// bytes repeated does not hash them again: the bytes are hashed once. The part is rewritten on
/// disk between the two completes and the second is still refused by the first hash, which shows
/// the kept hash is what it reads. Rewriting a part needs write access to the store, which is
/// outside the threat model (THREAT-MODEL T64): the kept hash trusts the store as the blobs do.
#[tokio::test(flavor = "multi_thread")]
async fn refused_complete_keeps_its_hash() {
    let Some(env) = Env::new("refused_complete_keeps_its_hash").await else {
        return;
    };
    let user = env.user().await;
    let bytes = fixture("landscape.jpg");
    let removed = env.image(user, &bytes).await;
    let mut conn = env.db.app.acquire().await.unwrap();
    env.media
        .add_blocked_hash(&mut conn, removed, env.ids.next_id().unwrap())
        .await
        .unwrap();
    drop(conn);
    let (status, body) = env
        .create(user, "post_image", bytes.len() as u64, "image/jpeg")
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = body["upload_id"].as_str().unwrap().to_owned();
    assert_eq!(
        env.put(user, &upload, 0, &bytes).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        env.complete(user, &upload).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let part = env.store_staging(&upload);
    let mut other = std::fs::read(&part).unwrap();
    let last = other.len() - 3;
    other[last] ^= 0xff;
    std::fs::write(&part, other).unwrap();
    assert_eq!(
        env.complete(user, &upload).await.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "the kept hash is used, not a hash of the rewritten part"
    );
    let kept: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT content_hash FROM uploads WHERE id = $1")
            .bind(upload.parse::<Id>().unwrap().as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    let asset_hash: Vec<u8> =
        sqlx::query_scalar("SELECT content_hash FROM media_assets WHERE id = $1")
            .bind(removed.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!(kept, Some(asset_hash));
}

/// Content blocked after its upload completed but before its job stored the result ends
/// released, never ready: the store step checks the blocked hashes again in its transaction.
#[tokio::test(flavor = "multi_thread")]
async fn blocked_while_processing_never_ready() {
    if !common::worker_env_ready("blocked_while_processing_never_ready") {
        return;
    }
    let Some(env) = Env::new("blocked_while_processing_never_ready").await else {
        return;
    };
    let user = env.user().await;
    let media = env.image(user, &fixture("landscape.jpg")).await;
    let mut conn = env.db.app.acquire().await.unwrap();
    env.media
        .add_blocked_hash(&mut conn, media, env.ids.next_id().unwrap())
        .await
        .unwrap();
    drop(conn);
    assert_eq!(env.drive("media.process_image").await.unwrap().1, Ok(()));
    assert_eq!(env.media_state(media).await.0, 4, "released, not ready");
    assert!(env.files_of(media).await.is_empty());
    env.check_invariant(true).await;
    env.check_storage().await;
}

/// The user every seventh row of `owner_fixture` belongs to.
const FIXTURE_USER: i64 = 900_000_000;

/// `rows` assets and `rows` uploads, every `every`th of them the user's and the rest spread over
/// 1,000 other users, then `ANALYZE`.
async fn owner_fixture(env: &Env, rows: i64, every: i64) {
    let mut conn = env.db.owner.acquire().await.unwrap();
    let owner = format!(
        "CASE WHEN g % {every} = 0 THEN {FIXTURE_USER} ELSE {FIXTURE_USER} + 1 + g % 1000 END"
    );
    for sql in [
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, feed_mode_default, \
         reels_mode_default, terms_version) SELECT 900000000 + g, 'scale' || g, false, true, \
         DATE '2000-01-01', 3, 3, 1 FROM generate_series(0, 1000) g"
            .to_owned(),
        format!(
            "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, created_at, updated_at) \
             SELECT 800000000 + g, {owner}, 1, 2, sha256(int8send(g)), now(), now() \
             FROM generate_series(1, {rows}) g"
        ),
        format!(
            "INSERT INTO uploads (id, owner_id, purpose, declared_size, received_size, content_type, \
             state, created_at, expires_at) \
             SELECT 10000000000 + g, {owner}, 1, 10, 10, 'x', 1, now(), now() + interval '1 hour' \
             FROM generate_series(1, {rows}) g"
        ),
        "INSERT INTO user_storage (user_id) SELECT 900000000 + g FROM generate_series(0, 1000) g"
            .to_owned(),
        "ANALYZE media_assets".to_owned(),
        "ANALYZE uploads".to_owned(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
}

/// Every plan node of an `EXPLAIN (FORMAT JSON)` plan, depth first.
fn plan_nodes<'a>(plan: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    out.push(plan);
    for child in plan["Plans"].as_array().into_iter().flatten() {
        plan_nodes(child, out);
    }
}

/// The owner scoped statements of the purge (DESIGN 6.2) and the export read only the user's
/// rows: on 70,000 assets and 70,000 uploads, ten of each the user's, none scans `media_assets`
/// or `uploads` sequentially, and each touches at most 200 shared buffers. Which index the
/// planner takes is not asserted: on far larger tables it rightly switches between them.
#[tokio::test(flavor = "multi_thread")]
async fn purge_and_export_plans_read_only_the_users_rows() {
    let Some(env) = Env::new("purge_and_export_plans_read_only_the_users_rows").await else {
        return;
    };
    owner_fixture(&env, 70_000, 7_000).await;
    let u = FIXTURE_USER;
    for sql in [
        format!(
            "SELECT id FROM media_assets WHERE owner_id = {u} AND state <> 4 ORDER BY id LIMIT 100"
        ),
        format!(
            "SELECT id FROM uploads WHERE owner_id = {u} AND state = 1 \
             AND result_blob IS NOT NULL AND released_at IS NULL ORDER BY id LIMIT 100"
        ),
        format!("DELETE FROM uploads WHERE owner_id = {u}"),
        format!("DELETE FROM media_assets WHERE owner_id = {u} AND state = 4"),
        format!(
            "SELECT f.media_id, f.name FROM media_files f JOIN media_assets m ON m.id = f.media_id \
             WHERE m.owner_id = {u} AND m.state = 2 ORDER BY f.media_id, f.name"
        ),
    ] {
        let mut tx = env.db.owner.begin().await.unwrap();
        let explained: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql}"
        )))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        let top = &explained[0]["Plan"];
        let mut nodes = Vec::new();
        plan_nodes(top, &mut nodes);
        for node in &nodes {
            let relation = node["Relation Name"].as_str().unwrap_or_default();
            assert!(
                !(node["Node Type"] == "Seq Scan"
                    && ["media_assets", "uploads"].contains(&relation)),
                "{sql}: {top}"
            );
        }
        let buffers = |key: &str| top[key].as_i64().unwrap_or(0);
        let touched = buffers("Shared Hit Blocks") + buffers("Shared Read Blocks");
        assert!(touched <= 200, "{sql}: {touched} buffers: {top}");
    }
}

/// Measures `purge_user` and `export_files` for a user with 10,000 assets and 10,000 uploads
/// beside SN_PURGE_SCALE_ROWS (1,000,000 when unset) of each of other users, and prints the index
/// the purge batch of assets is read through. SN_MEASURE_OWNER_INDEX picks the owner indexes:
/// unset, the migration's; `none`, dropped; `owner_id`, replaced by indexes on `owner_id` alone;
/// `no_uploads_owner`, the migration's without `uploads_owner`.
/// Run by hand, on request:
/// `cargo test -p sn-media --features test-seams --test lifecycle -- --ignored purge_at_scale --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand"]
async fn purge_at_scale() {
    let Some(env) = Env::new("purge_at_scale").await else {
        return;
    };
    let indexes = std::env::var("SN_MEASURE_OWNER_INDEX").unwrap_or_default();
    let dropped: &[&str] = match indexes.as_str() {
        "" => &[],
        "no_uploads_owner" => &["DROP INDEX uploads_owner"],
        _ => &["DROP INDEX media_owner", "DROP INDEX uploads_owner"],
    };
    for sql in dropped {
        sqlx::query(sqlx::AssertSqlSafe(*sql))
            .execute(&env.db.owner)
            .await
            .unwrap();
    }
    if indexes == "owner_id" {
        for sql in [
            "CREATE INDEX media_owner ON media_assets (owner_id)",
            "CREATE INDEX uploads_owner ON uploads (owner_id)",
        ] {
            sqlx::query(sql).execute(&env.db.owner).await.unwrap();
        }
    }
    let others: i64 = std::env::var("SN_PURGE_SCALE_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000);
    let rows = others + 10_000;
    owner_fixture(&env, rows, rows / 10_000).await;
    // `Media::purge_user`'s batch of assets (`PURGE_ASSETS_SQL`).
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) SELECT id FROM media_assets WHERE owner_id = {FIXTURE_USER} \
         AND state <> 4 ORDER BY id LIMIT 100"
    )))
    .fetch_one(&env.db.owner)
    .await
    .unwrap();
    let explained: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
    let plan: serde_json::Value = serde_json::from_str(&explained).unwrap();
    let mut nodes = Vec::new();
    plan_nodes(&plan[0]["Plan"], &mut nodes);
    let batch_index: Vec<&str> = nodes
        .iter()
        .filter_map(|n| n["Index Name"].as_str())
        .collect();
    let user = Id::from_i64(FIXTURE_USER);
    let began = std::time::Instant::now();
    let exported = env.media.export_files(user).await.unwrap();
    let export = began.elapsed();
    let began = std::time::Instant::now();
    env.media.purge_user(user).await.unwrap();
    let purge = began.elapsed();
    assert!(exported.is_empty(), "the assets have no files");
    assert_eq!(
        count(
            &env,
            "SELECT count(*) FROM media_assets WHERE owner_id = $1",
            user
        )
        .await,
        0
    );
    println!(
        "PURGE_AT_SCALE others={others} owner_index={} batch_index={batch_index:?} export_ms={} purge_ms={}",
        if indexes.is_empty() {
            "migration"
        } else {
            &indexes
        },
        export.as_millis(),
        purge.as_millis()
    );
}
