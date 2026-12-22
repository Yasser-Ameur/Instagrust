#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Blob rows and files under every interleaving of DESIGN 4.6: uploads, `blob.gc`, the weekly
//! sweep, evidence holds and releases, each decided by the lock on the row; the invariant that a
//! committed row with a count above 0 has its file is checked after every test (THREAT-MODEL
//! T21, T51, T57, section 9).

mod common;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::db::{Env, generous_limits, test_config};
use common::{image_fixture, worker_env_ready};
use sn_core::{ErrorCode, Id};
use sn_media::UploadPurpose;
use sn_store::{BlobName, BlobStore, PutOutcome};
use sqlx::{Connection, PgConnection};

const IMAGE: &str = "media.process_image";

/// Waits until `n` connections of the test database wait for a lock, so the step that follows
/// runs while they are blocked.
async fn wait_for_lock_waiters(env: &Env, n: i64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND wait_event_type = 'Lock'",
        )
        .fetch_one(&env.su)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        assert!(Instant::now() < deadline, "{n} lock waiters never appeared");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn key_bytes(name: BlobName) -> Vec<u8> {
    name.key.0.to_vec()
}

/// A ciphertext blob claimed and released again: a file with a row at count 0, the state a
/// release leaves for `blob.gc`.
async fn released_blob(env: &Env, user: Id, bytes: &[u8]) -> BlobName {
    let name = env.ciphertext(user, bytes).await;
    let mut tx = env.db.app.begin().await.unwrap();
    env.media
        .claim_ciphertext(&mut tx, user, name, UploadPurpose::ChatAttachment)
        .await
        .unwrap();
    let freed = env.media.release_blob(&mut tx, user, name).await.unwrap();
    assert_eq!(freed, bytes.len() as u64);
    tx.commit().await.unwrap();
    assert_eq!(env.refcount(name).await, Some(0));
    name
}

/// A ready asset of `owner` whose files are the given blobs, each referenced once, as the image
/// job writes them.
async fn asset_with_files(env: &Env, owner: Id, files: &[(&str, BlobName)]) -> Id {
    let id = env.ids.next_id().unwrap();
    sqlx::query(
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, byte_size) \
         VALUES ($1, $2, 1, 2, '\\x00', 0)",
    )
    .bind(id.as_i64())
    .bind(owner.as_i64())
    .execute(&env.db.app)
    .await
    .unwrap();
    for (file, name) in files {
        sqlx::query(
            "INSERT INTO media_files (media_id, name, blob_key, blob_ext, byte_size) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(id.as_i64())
        .bind(*file)
        .bind(key_bytes(*name))
        .bind(name.ext.as_i16())
        .execute(&env.db.app)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE blobs SET refcount = refcount + 1, zero_since = NULL WHERE key = $1 AND ext = $2",
        )
        .bind(key_bytes(*name))
        .bind(name.ext.as_i16())
        .execute(&env.db.app)
        .await
        .unwrap();
    }
    id
}

/// The upload's first step on a connection of the test's own: raise the row (DESIGN 4.6).
async fn raise(conn: &mut PgConnection, name: BlobName, size: i64) {
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount) VALUES ($1, $2, $3, 1) \
         ON CONFLICT (key, ext) DO UPDATE SET refcount = blobs.refcount + 1, zero_since = NULL",
    )
    .bind(key_bytes(name))
    .bind(name.ext.as_i16())
    .bind(size)
    .execute(conn)
    .await
    .unwrap();
}

/// A staging file holding `bytes`, the source an upload hands to `put_file`.
fn staged(env: &Env, label: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = env.store.staging_path(&format!("{label}.tmp"));
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The name a ciphertext upload of `bytes` gets.
fn name_of_bytes(env: &Env, bytes: &[u8]) -> BlobName {
    let mut hasher = env.keys.hasher();
    hasher.update(bytes);
    BlobName {
        key: hasher.finish(),
        ext: sn_store::Ext::Bin,
    }
}

/// Creates and fills a ciphertext upload, leaving only its completion to do.
async fn filled_upload(env: &Env, user: Id, bytes: &[u8]) -> String {
    let (status, body) = env
        .create(
            user,
            "chat_attachment",
            bytes.len() as u64,
            "application/octet-stream",
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let upload = body["upload_id"].as_str().unwrap().to_owned();
    assert_eq!(
        env.put(user, &upload, 0, bytes).await.0,
        StatusCode::NO_CONTENT
    );
    upload
}

#[tokio::test(flavor = "multi_thread")]
async fn blob_refcount_and_gc() {
    let Some(env) = Env::new("blob_refcount_and_gc").await else {
        return;
    };
    let user = env.user().await;
    let first = env.ciphertext(user, b"same bytes").await;
    let second = env.ciphertext(user, b"same bytes").await;
    assert_eq!(first, second);
    assert_eq!(env.refcount(first).await, Some(2));
    let total: i64 = sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(total, 20, "each upload counts its bytes");
    env.check_invariant(true).await;

    // The user registered the same blob twice and releases the registrations one at a time.
    let mut tx = env.db.app.begin().await.unwrap();
    for _ in 0..2 {
        env.media
            .claim_ciphertext(&mut tx, user, first, UploadPurpose::ChatAttachment)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    for left in [1, 0] {
        let mut tx = env.db.app.begin().await.unwrap();
        let freed = env.media.release_blob(&mut tx, user, first).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(freed, 10);
        assert_eq!(env.refcount(first).await, Some(left));
        env.check_storage().await;
    }
    let zero_since: Option<time::OffsetDateTime> =
        sqlx::query_scalar("SELECT zero_since FROM blobs")
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert!(
        zero_since.is_some(),
        "a count reaching 0 carries zero_since"
    );
    // Within the hour the row and its file stay.
    env.run_periodic("blob.gc").await.unwrap();
    assert_eq!(env.refcount(first).await, Some(0));
    assert!(env.blob_path(first).is_file());
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    assert_eq!(env.refcount(first).await, None);
    assert!(!env.blob_path(first).exists());
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_already_present_survives_gc() {
    let Some(env) = Env::new("upload_already_present_survives_gc").await else {
        return;
    };
    let user = env.user().await;
    let bytes = b"present already";
    let name = released_blob(&env, user, bytes).await;
    env.age_zero_rows().await;

    // The upload raises the row first: blob.gc waits for its commit, sees count 1 and skips.
    let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    raise(&mut tx, name, bytes.len() as i64).await;
    let source = staged(&env, "present", bytes);
    let upload = async {
        wait_for_lock_waiters(&env, 1).await;
        let outcome = env.store.put_file(name, &source).await.unwrap();
        assert_eq!(outcome, PutOutcome::AlreadyPresent);
        tx.commit().await.unwrap();
    };
    let (gc, ()) = tokio::join!(env.run_periodic("blob.gc"), upload);
    gc.unwrap();
    assert_eq!(env.refcount(name).await, Some(1));
    assert!(
        env.blob_path(name).is_file(),
        "the file of a raised count stays"
    );

    // blob.gc locks first: the real completion waits, then makes a new row and stores the file
    // again.
    let other = released_blob(&env, user, b"collected first").await;
    let upload = filled_upload(&env, user, b"collected first").await;
    let mut gc = conn.begin().await.unwrap();
    sqlx::query("SELECT refcount FROM blobs WHERE key = $1 AND ext = $2 FOR UPDATE")
        .bind(key_bytes(other))
        .bind(other.ext.as_i16())
        .fetch_one(&mut *gc)
        .await
        .unwrap();
    let collect = async {
        wait_for_lock_waiters(&env, 1).await;
        env.store.delete(other).await.unwrap();
        sqlx::query("DELETE FROM blobs WHERE key = $1 AND ext = $2")
            .bind(key_bytes(other))
            .bind(other.ext.as_i16())
            .execute(&mut *gc)
            .await
            .unwrap();
        gc.commit().await.unwrap();
    };
    let ((status, body), ()) = tokio::join!(env.complete(user, &upload), collect);
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(env.refcount(other).await, Some(1));
    assert!(
        env.blob_path(other).is_file(),
        "stored again after the collection"
    );
    // The first blob's count was raised by hand, with no upload row behind it.
    env.check_invariant(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_waits_for_concurrent_upload() {
    let Some(env) = Env::new("sweep_waits_for_concurrent_upload").await else {
        return;
    };
    let user = env.user().await;

    // An orphan file older than 24 hours, and an upload of the same bytes that inserted its row
    // and has not committed: the sweep's insert waits, then it sees count 1 and leaves the file.
    let bytes = b"orphan raced by an upload";
    let name = name_of_bytes(&env, bytes);
    let source = staged(&env, "orphan", bytes);
    assert_eq!(
        env.store.put_file(name, &source).await.unwrap(),
        PutOutcome::Stored
    );
    env.age_file(name, 25);
    let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    raise(&mut tx, name, bytes.len() as i64).await;
    let upload = async {
        wait_for_lock_waiters(&env, 1).await;
        let again = staged(&env, "again", bytes);
        assert_eq!(
            env.store.put_file(name, &again).await.unwrap(),
            PutOutcome::AlreadyPresent
        );
        tx.commit().await.unwrap();
    };
    let (swept, ()) = tokio::join!(env.sweep(), upload);
    swept.unwrap();
    assert_eq!(env.refcount(name).await, Some(1));
    assert!(env.blob_path(name).is_file());
    // Its upload row, as a completion would write it, so the counts add up.
    sqlx::query(
        "INSERT INTO uploads (id, owner_id, purpose, declared_size, received_size, content_type, \
         state, result_blob, result_ext, expires_at) \
         VALUES ($1, $2, 6, $3, $3, 'application/octet-stream', 1, $4, 5, now())",
    )
    .bind(env.ids.next_id().unwrap().as_i64())
    .bind(user.as_i64())
    .bind(bytes.len() as i64)
    .bind(key_bytes(name))
    .execute(&env.db.app)
    .await
    .unwrap();
    env.check_invariant(true).await;

    // The sweep inserts its row first: the real completion waits for the sweep's commit, which
    // removed the file and the row, then inserts a new row and stores the file again.
    let bytes = b"orphan swept first";
    let name = name_of_bytes(&env, bytes);
    let source = staged(&env, "orphan2", bytes);
    env.store.put_file(name, &source).await.unwrap();
    env.age_file(name, 25);
    let upload = filled_upload(&env, user, bytes).await;
    let mut sweep = conn.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount, zero_since) VALUES ($1, $2, $3, 0, now()) \
         ON CONFLICT DO NOTHING",
    )
    .bind(key_bytes(name))
    .bind(name.ext.as_i16())
    .bind(bytes.len() as i64)
    .execute(&mut *sweep)
    .await
    .unwrap();
    sqlx::query("SELECT refcount FROM blobs WHERE key = $1 AND ext = $2 FOR UPDATE")
        .bind(key_bytes(name))
        .bind(name.ext.as_i16())
        .fetch_one(&mut *sweep)
        .await
        .unwrap();
    let swept = async {
        wait_for_lock_waiters(&env, 1).await;
        env.store.delete(name).await.unwrap();
        sqlx::query("DELETE FROM blobs WHERE key = $1 AND ext = $2")
            .bind(key_bytes(name))
            .bind(name.ext.as_i16())
            .execute(&mut *sweep)
            .await
            .unwrap();
        sweep.commit().await.unwrap();
    };
    let ((status, body), ()) = tokio::join!(env.complete(user, &upload), swept);
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(env.refcount(name).await, Some(1));
    assert!(env.blob_path(name).is_file());
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hold_blocks_gc() {
    let Some(env) = Env::new("hold_blocks_gc").await else {
        return;
    };
    let user = env.user().await;
    let until = time::OffsetDateTime::now_utc() + time::Duration::days(90);

    // The hold locks first: blob.gc waits, then sees the committed hold and skips.
    let held = released_blob(&env, user, b"held first").await;
    let asset = asset_with_files(&env, user, &[("img_1080", held)]).await;
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, asset).await.unwrap();
    tx.commit().await.unwrap();
    env.age_zero_rows().await;
    let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    env.media
        .hold(&mut tx, &[asset], Id::from_i64(77), until)
        .await
        .unwrap();
    let commit = async {
        wait_for_lock_waiters(&env, 1).await;
        tx.commit().await.unwrap();
    };
    let (gc, ()) = tokio::join!(env.run_periodic("blob.gc"), commit);
    gc.unwrap();
    assert_eq!(env.refcount(held).await, Some(0));
    assert!(env.blob_path(held).is_file(), "a held blob keeps its file");

    // blob.gc locks first: the blob is gone before the hold exists, and hold says so.
    let gone = released_blob(&env, user, b"collected before the hold").await;
    let asset = asset_with_files(&env, user, &[("img_1080", gone)]).await;
    let mut tx = env.db.app.begin().await.unwrap();
    env.media.release(&mut tx, asset).await.unwrap();
    tx.commit().await.unwrap();
    let mut gc = conn.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM blobs WHERE key = $1 AND ext = $2 FOR UPDATE")
        .bind(key_bytes(gone))
        .bind(gone.ext.as_i16())
        .fetch_one(&mut *gc)
        .await
        .unwrap();
    let collect = async {
        wait_for_lock_waiters(&env, 1).await;
        env.store.delete(gone).await.unwrap();
        sqlx::query("DELETE FROM blobs WHERE key = $1 AND ext = $2")
            .bind(key_bytes(gone))
            .bind(gone.ext.as_i16())
            .execute(&mut *gc)
            .await
            .unwrap();
        gc.commit().await.unwrap();
    };
    let hold = async {
        let mut tx = env.db.app.begin().await.unwrap();
        let held = env
            .media
            .hold(&mut tx, &[asset], Id::from_i64(78), until)
            .await;
        tx.rollback().await.unwrap();
        held
    };
    let (held, ()) = tokio::join!(hold, collect);
    assert!(
        matches!(held, Err(sqlx::Error::RowNotFound)),
        "hold reports the missing blob: {held:?}"
    );
    let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence_holds WHERE report_id = 78")
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(holds, 0);
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blob_rows_locked_in_key_order() {
    let Some(env) = Env::new("blob_rows_locked_in_key_order").await else {
        return;
    };
    let alice = env.user().await;
    let bob = env.user().await;
    let deadlocks = env.deadlocks().await;
    let env = &env;
    for round in 0..3 {
        let x = released_blob(env, alice, format!("x{round}").as_bytes()).await;
        let y = released_blob(env, alice, format!("y{round}").as_bytes()).await;
        let (low, high) = if x.key.0 < y.key.0 { (x, y) } else { (y, x) };
        // The two assets list the same blobs in opposite orders by file name.
        let first = asset_with_files(env, alice, &[("a", low), ("b", high)]).await;
        let second = asset_with_files(env, bob, &[("a", high), ("b", low)]).await;
        let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
            .await
            .unwrap();
        let mut blocker = conn.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM blobs WHERE key = $1 AND ext = $2 FOR UPDATE")
            .bind(key_bytes(high))
            .bind(high.ext.as_i16())
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
        let release = |asset: Id| async move {
            let mut tx = env.db.app.begin().await.unwrap();
            if round == 2 {
                // A hold and a release of the same blobs, also in opposite orders.
                if asset == first {
                    env.media
                        .hold(
                            &mut tx,
                            &[asset],
                            Id::from_i64(9),
                            time::OffsetDateTime::now_utc(),
                        )
                        .await?;
                } else {
                    env.media.release(&mut tx, asset).await?;
                }
            } else {
                env.media.release(&mut tx, asset).await?;
            }
            tx.commit().await
        };
        let unblock = async {
            wait_for_lock_waiters(env, 2).await;
            blocker.commit().await.unwrap();
        };
        let (a, b, ()) = tokio::join!(release(first), release(second), unblock);
        a.unwrap();
        b.unwrap();
    }
    assert_eq!(env.deadlocks().await, deadlocks, "no deadlock");
    env.check_invariant(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn gc_rechecks_under_lock() {
    let Some(env) = Env::new("gc_rechecks_under_lock").await else {
        return;
    };
    let user = env.user().await;
    let name = released_blob(&env, user, b"rechecked").await;
    env.age_zero_rows().await;

    // The count rises after blob.gc chose the row: it waits on the lock, rechecks and skips.
    let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    sqlx::query(
        "UPDATE blobs SET refcount = refcount + 1, zero_since = NULL WHERE key = $1 AND ext = $2",
    )
    .bind(key_bytes(name))
    .bind(name.ext.as_i16())
    .execute(&mut *tx)
    .await
    .unwrap();
    let commit = async {
        wait_for_lock_waiters(&env, 1).await;
        tx.commit().await.unwrap();
    };
    let (gc, ()) = tokio::join!(env.run_periodic("blob.gc"), commit);
    gc.unwrap();
    assert_eq!(env.refcount(name).await, Some(1));
    assert!(env.blob_path(name).is_file());

    // While another transaction holds the row, blob.gc has neither unlinked the file nor deleted
    // the row; when the lock is released it does both, in its one transaction.
    sqlx::query("UPDATE blobs SET refcount = 0, zero_since = now() - interval '2 hours'")
        .execute(&env.db.app)
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM blobs WHERE key = $1 AND ext = $2 FOR SHARE")
        .bind(key_bytes(name))
        .bind(name.ext.as_i16())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let release = async {
        wait_for_lock_waiters(&env, 1).await;
        assert!(env.blob_path(name).is_file(), "no unlink before the lock");
        tx.rollback().await.unwrap();
    };
    let (gc, ()) = tokio::join!(env.run_periodic("blob.gc"), release);
    gc.unwrap();
    assert_eq!(env.refcount(name).await, None);
    assert!(!env.blob_path(name).exists());
    sqlx::query("UPDATE uploads SET state = 2")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn evidence_hold_survives_gc() {
    let Some(env) = Env::new("evidence_hold_survives_gc").await else {
        return;
    };
    let user = env.user().await;
    let a = released_blob(&env, user, b"evidence a").await;
    let b = released_blob(&env, user, b"evidence b").await;
    let asset = asset_with_files(&env, user, &[("img_1080", a), ("img_640", b)]).await;
    let mut tx = env.db.app.begin().await.unwrap();
    // A preserved removal: the hold is written, then the asset released.
    let until = time::OffsetDateTime::now_utc() + time::Duration::days(90);
    env.media
        .hold(&mut tx, &[asset], Id::from_i64(5), until)
        .await
        .unwrap();
    env.media.release(&mut tx, asset).await.unwrap();
    tx.commit().await.unwrap();
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    for name in [a, b] {
        assert_eq!(env.refcount(name).await, Some(0));
        assert!(env.blob_path(name).is_file(), "held through blob.gc");
    }
    // The hold ends: its rows go and the blobs are collected.
    sqlx::query("UPDATE evidence_holds SET until = now() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("blob.gc").await.unwrap();
    env.run_periodic("blob.gc").await.unwrap();
    for name in [a, b] {
        assert_eq!(env.refcount(name).await, None);
        assert!(!env.blob_path(name).exists());
    }
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_holds_pruned() {
    let Some(env) = Env::new("expired_holds_pruned").await else {
        return;
    };
    let user = env.user().await;
    let name = env.ciphertext(user, b"held blob").await;
    let asset = asset_with_files(&env, user, &[("img_1080", name)]).await;
    let mut tx = env.db.app.begin().await.unwrap();
    let now = time::OffsetDateTime::now_utc();
    env.media
        .hold(
            &mut tx,
            &[asset],
            Id::from_i64(1),
            now - time::Duration::seconds(1),
        )
        .await
        .unwrap();
    env.media
        .hold(
            &mut tx,
            &[asset],
            Id::from_i64(2),
            now + time::Duration::days(1),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    env.run_periodic("blob.gc").await.unwrap();
    let left: Vec<i64> = sqlx::query_scalar("SELECT report_id FROM evidence_holds")
        .fetch_all(&env.db.app)
        .await
        .unwrap();
    assert_eq!(left, vec![2]);
    assert_eq!(
        env.refcount(name).await,
        Some(2),
        "holds never change counts"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unregistered_ciphertext_released() {
    let Some(env) = Env::new("unregistered_ciphertext_released").await else {
        return;
    };
    let user = env.user().await;
    let stranger = env.user().await;
    let unclaimed = env.ciphertext(user, b"never claimed").await;
    let claimed = env.ciphertext(user, b"claimed in time").await;
    let mut tx = env.db.app.begin().await.unwrap();
    let err = env
        .media
        .claim_ciphertext(
            &mut tx,
            stranger,
            claimed,
            sn_media::UploadPurpose::ChatAttachment,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound, "another user's blob");
    let err = env
        .media
        .claim_ciphertext(&mut tx, user, claimed, sn_media::UploadPurpose::Backup)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound, "another purpose");
    let size = env
        .media
        .claim_ciphertext(
            &mut tx,
            user,
            claimed,
            sn_media::UploadPurpose::ChatAttachment,
        )
        .await
        .unwrap();
    assert_eq!(size, 15);
    let err = env
        .media
        .claim_ciphertext(
            &mut tx,
            user,
            claimed,
            sn_media::UploadPurpose::ChatAttachment,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound, "claimed once");
    tx.commit().await.unwrap();

    sqlx::query("UPDATE uploads SET created_at = now() - interval '25 hours'")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(env.refcount(unclaimed).await, Some(0));
    assert_eq!(env.refcount(claimed).await, Some(1));
    let total: i64 = sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(total, 15, "the released blob's bytes came back");
    env.run_periodic("upload.gc").await.unwrap();
    assert_eq!(env.refcount(unclaimed).await, Some(0), "released once");
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    assert!(!env.blob_path(unclaimed).exists());
    env.check_invariant(true).await;
    env.check_storage().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_and_orphaned_staging_files_collected() {
    let Some(env) = Env::new("expired_staging_collected").await else {
        return;
    };
    let user = env.user().await;
    let (_, body) = env
        .create(user, "chat_attachment", 10, "application/octet-stream")
        .await;
    let expired = body["upload_id"].as_str().unwrap().to_owned();
    env.put(user, &expired, 0, &[1; 4]).await;
    let (_, body) = env
        .create(user, "chat_attachment", 10, "application/octet-stream")
        .await;
    let live = body["upload_id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE uploads SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(expired.parse::<i64>().unwrap())
        .execute(&env.db.app)
        .await
        .unwrap();
    // A staging file whose row never committed, left by a crash a day ago.
    let orphan = env.store.staging_path("424242.part");
    let file = std::fs::File::create(&orphan).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(25 * 3600))
        .unwrap();
    drop(file);
    env.run_periodic("upload.gc").await.unwrap();
    assert!(!env.store_staging(&expired).exists());
    assert!(!orphan.exists());
    assert!(env.store_staging(&live).exists());
    let state: i16 = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
        .bind(expired.parse::<i64>().unwrap())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(state, 2, "abandoned");
    assert_eq!(
        env.put(user, &expired, 4, &[1; 6]).await.0,
        StatusCode::NOT_FOUND
    );
    // Finished upload rows go after 7 days.
    sqlx::query("UPDATE uploads SET created_at = now() - interval '8 days' WHERE state = 2")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM uploads")
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_between_put_and_commit_is_swept_after_its_age_only() {
    let Some(env) = Env::new("crash_between_put_and_commit").await else {
        return;
    };
    let bytes = b"stored, never committed";
    let name = name_of_bytes(&env, bytes);
    let mut conn = PgConnection::connect_with(&env.db.app.connect_options())
        .await
        .unwrap();
    {
        let mut tx = conn.begin().await.unwrap();
        raise(&mut tx, name, bytes.len() as i64).await;
        let source = staged(&env, "crash", bytes);
        assert_eq!(
            env.store.put_file(name, &source).await.unwrap(),
            PutOutcome::Stored
        );
        // The process dies here: the transaction never commits.
        drop(tx);
    }
    drop(conn);
    assert_eq!(env.refcount(name).await, None);
    assert!(env.blob_path(name).is_file());
    env.sweep().await.unwrap();
    assert!(env.blob_path(name).is_file(), "a young file is never swept");
    env.age_file(name, 23);
    env.sweep().await.unwrap();
    assert!(env.blob_path(name).is_file(), "23 hours is still young");
    env.age_file(name, 25);
    env.sweep().await.unwrap();
    assert!(!env.blob_path(name).exists(), "swept after 24 hours");
    assert_eq!(
        env.refcount(name).await,
        None,
        "the sweep's row went with it"
    );
    env.check_invariant(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blob_gc_enqueues_one_sweep_a_week() {
    let Some(env) = Env::new("blob_gc_enqueues_one_sweep").await else {
        return;
    };
    env.run_periodic("blob.gc").await.unwrap();
    env.run_periodic("blob.gc").await.unwrap();
    let sweeps: Vec<(String, String)> =
        sqlx::query_as("SELECT dedup_key, payload::text FROM jobs WHERE kind = 'blob.gc'")
            .fetch_all(&env.db.app)
            .await
            .unwrap();
    assert_eq!(sweeps.len(), 1, "{sweeps:?}");
    assert!(sweeps[0].0.starts_with("blob.gc:sweep:"), "{sweeps:?}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&sweeps[0].1).unwrap(),
        serde_json::json!({"sweep": true})
    );
    let kinds: Vec<&str> = env.media.handlers().iter().map(|h| h.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            "media.process_image",
            "media.process_video",
            "upload.gc",
            "blob.gc"
        ]
    );
    let image = env.handler("media.process_image");
    assert_eq!(image.per_owner(), 2);
    assert_eq!(image.concurrency(), 4);
    assert_eq!(image.lease(), Duration::from_secs(120));
    assert!(
        !env.media.video_available(),
        "video is off in this configuration"
    );
}

/// How far the race has come, read while it runs.
#[derive(Default)]
struct RaceProgress {
    uploads: AtomicUsize,
    images: AtomicUsize,
    processed: AtomicUsize,
    released: AtomicUsize,
    held: AtomicUsize,
    checks: AtomicUsize,
    uploads_gc: AtomicUsize,
    blob_gc: AtomicUsize,
    sweeps: AtomicUsize,
}

impl RaceProgress {
    fn get(counter: &AtomicUsize) -> usize {
        counter.load(Ordering::SeqCst)
    }

    fn add(counter: &AtomicUsize) {
        counter.fetch_add(1, Ordering::SeqCst);
    }

    /// Every part of the race has done enough to have met the others.
    fn enough(&self) -> bool {
        Self::get(&self.uploads) > 10
            && Self::get(&self.blob_gc) > 2
            && Self::get(&self.sweeps) > 2
            && Self::get(&self.processed) > 2
            && Self::get(&self.released) > 2
            && Self::get(&self.held) > 2
            && Self::get(&self.checks) > 5
    }

    fn report(&self) -> String {
        format!(
            "{} uploads, {} images, {} image jobs, {} releases, {} holds, {} live checks, \
             {} upload.gc, {} blob.gc, {} sweeps",
            Self::get(&self.uploads),
            Self::get(&self.images),
            Self::get(&self.processed),
            Self::get(&self.released),
            Self::get(&self.held),
            Self::get(&self.checks),
            Self::get(&self.uploads_gc),
            Self::get(&self.blob_gc),
            Self::get(&self.sweeps),
        )
    }
}

/// Everything at once: ciphertext uploads, images through the image job, releases, evidence
/// holds, puts whose transaction rolls back, `upload.gc`, `blob.gc` and the sweep, while a
/// checker reads the invariant again and again. The crasher puts the same names as half of the
/// uploads; the other half and every rendition only uploads write, so a file without a row among
/// them is a fault whatever its age. A file without a row is excused only when it is younger than
/// 24 hours or a crashed put left it. The race runs at least five seconds and until every part
/// has made progress, and fails after 60 seconds without it, so a busy machine slows it down
/// instead of failing it.
#[tokio::test(flavor = "multi_thread")]
async fn gc_sweep_and_uploads_race() {
    if !worker_env_ready("gc_sweep_and_uploads_race") {
        return;
    }
    let mut cfg = test_config();
    cfg.max_open_media_per_user = 1000;
    cfg.max_open_uploads_per_user = 1000;
    let Some(env) = Env::with("gc_sweep_uploads_race", cfg, generous_limits()).await else {
        return;
    };
    let users = [env.user().await, env.user().await];
    let deadlocks = env.deadlocks().await;
    let contents: [&[u8]; 8] = [b"k0", b"k1", b"k2", b"k3", b"k4", b"k5", b"k6", b"k7"];
    let images = [
        std::fs::read(image_fixture("small.png")).unwrap(),
        std::fs::read(image_fixture("landscape.jpg")).unwrap(),
    ];
    let crashed: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let excused = |name: BlobName, age: Duration| {
        young(name, age) || crashed.lock().unwrap().contains(&name.to_api())
    };
    let start = Instant::now();
    let progress = RaceProgress::default();
    // 0 everything runs, 1 the crasher has stopped, 2 the ager too, 3 everything stops. The
    // crasher stops first and the ager after it, so the last collectors see every crashed file
    // old.
    let stage = AtomicU8::new(0);
    let before = |n: u8| stage.load(Ordering::SeqCst) < n;
    let running = || before(3);
    let limit = Duration::from_secs(60);
    let conductor = async {
        // The wind down takes a second: it starts once four seconds have passed and every part
        // has made progress, or a second before the limit.
        while !(start.elapsed() >= Duration::from_secs(4) && progress.enough())
            && start.elapsed() < limit - Duration::from_secs(1)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stage.store(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(500)).await;
        stage.store(2, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(500)).await;
        stage.store(3, Ordering::SeqCst);
    };
    let uploader = |user: Id, seed: usize| {
        let (env, progress) = (&env, &progress);
        async move {
            let mut n = 0usize;
            while running() {
                let bytes = contents[(seed + n * 7) % contents.len()];
                let (status, body) = env
                    .upload(user, "chat_attachment", "application/octet-stream", bytes)
                    .await;
                assert_eq!(status, StatusCode::CREATED, "{body}");
                n += 1;
                RaceProgress::add(&progress.uploads);
            }
        }
    };
    let image_uploader = async {
        let mut n = 0usize;
        while running() {
            env.image(users[n % 2], &images[n % 2]).await;
            n += 1;
            RaceProgress::add(&progress.images);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    };
    let processor = async {
        while running() {
            match env.drive(IMAGE).await {
                Some(_) => RaceProgress::add(&progress.processed),
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    };
    let releaser = async {
        while running() {
            // The first three assets are kept (the ager spares them too, so upload.gc does not
            // release them as unattached), so the holder always has live files to hold.
            let id: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM media_assets WHERE state <> 4 AND id NOT IN \
                 (SELECT id FROM media_assets ORDER BY id LIMIT 3) \
                 ORDER BY random() LIMIT 1",
            )
            .fetch_optional(&env.db.app)
            .await
            .unwrap();
            if let Some(id) = id {
                let mut tx = env.db.app.begin().await.unwrap();
                env.media.release(&mut tx, Id::from_i64(id)).await.unwrap();
                tx.commit().await.unwrap();
                RaceProgress::add(&progress.released);
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    };
    let holder = async {
        while running() {
            // Ready assets only: blob.gc takes the files of released ones within moments.
            let id: Option<i64> = sqlx::query_scalar(
                "SELECT f.media_id FROM media_files f JOIN media_assets m ON m.id = f.media_id \
                 WHERE m.state = 2 ORDER BY random() LIMIT 1",
            )
            .fetch_optional(&env.db.app)
            .await
            .unwrap();
            if let Some(id) = id {
                let mut tx = env.db.app.begin().await.unwrap();
                let until = time::OffsetDateTime::now_utc() + time::Duration::hours(1);
                let report = env.ids.next_id().unwrap();
                // A blob released and collected since the pick is reported missing; nothing is
                // held then. Any other error is a failure of the race.
                match env
                    .media
                    .hold(&mut tx, &[Id::from_i64(id)], report, until)
                    .await
                {
                    Ok(()) => {
                        tx.commit().await.unwrap();
                        RaceProgress::add(&progress.held);
                    }
                    Err(sqlx::Error::RowNotFound) => tx.rollback().await.unwrap(),
                    Err(e) => panic!("hold failed in the race: {e}"),
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let crasher = async {
        let mut n = 0u32;
        while before(1) {
            let bytes = contents[n as usize % 4];
            let name = name_of_bytes(&env, bytes);
            crashed.lock().unwrap().insert(name.to_api());
            let mut tx = env.db.app.begin().await.unwrap();
            raise(&mut tx, name, bytes.len() as i64).await;
            let source = staged(&env, &format!("crash{n}"), bytes);
            env.store.put_file(name, &source).await.unwrap();
            tx.rollback().await.unwrap();
            n += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let ager = async {
        while before(2) {
            sqlx::query(
                "UPDATE uploads SET created_at = now() - interval '25 hours' \
                 WHERE id IN (SELECT id FROM uploads WHERE state = 1 ORDER BY random() LIMIT 3)",
            )
            .execute(&env.db.app)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE media_assets SET created_at = now() - interval '25 hours' \
                 WHERE id IN (SELECT id FROM media_assets WHERE id NOT IN \
                 (SELECT id FROM media_assets ORDER BY id LIMIT 3) \
                 ORDER BY random() LIMIT 1)",
            )
            .execute(&env.db.app)
            .await
            .unwrap();
            env.age_zero_rows().await;
            for name in env.store.list_prefix("").await.unwrap() {
                if let Ok(file) = std::fs::File::options()
                    .write(true)
                    .open(env.blob_path(name))
                {
                    let _ = file.set_modified(
                        std::time::SystemTime::now() - Duration::from_secs(25 * 3600),
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let checker = async {
        while running() {
            env.check_invariant_live(&excused).await;
            RaceProgress::add(&progress.checks);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let collector = |kind: &'static str| {
        let (env, progress) = (&env, &progress);
        let counter = match kind {
            "upload.gc" => &progress.uploads_gc,
            "blob.gc" => &progress.blob_gc,
            _ => &progress.sweeps,
        };
        async move {
            while running() {
                if kind == "sweep" {
                    env.sweep().await.unwrap();
                } else {
                    env.run_periodic(kind).await.unwrap();
                }
                RaceProgress::add(counter);
            }
        }
    };
    tokio::join!(
        conductor,
        async {
            tokio::join!(
                uploader(users[0], 0),
                uploader(users[1], 1),
                image_uploader,
                processor,
                releaser,
                holder,
            )
        },
        async {
            tokio::join!(
                crasher,
                ager,
                checker,
                collector("upload.gc"),
                collector("blob.gc"),
                collector("sweep"),
            )
        },
    );
    let elapsed = start.elapsed();
    println!("race: {} in {elapsed:?}", progress.report());
    assert!(
        progress.enough(),
        "the race made too little progress in {elapsed:?} (limit {limit:?}): {}",
        progress.report()
    );
    env.check_invariant_allowing(true, &excused).await;
    env.check_storage().await;

    // Everything released is collected in the end, and nothing else.
    let open: Vec<i64> = sqlx::query_scalar("SELECT id FROM media_assets WHERE state <> 4")
        .fetch_all(&env.db.app)
        .await
        .unwrap();
    for id in open {
        let mut tx = env.db.app.begin().await.unwrap();
        env.media.release(&mut tx, Id::from_i64(id)).await.unwrap();
        tx.commit().await.unwrap();
    }
    sqlx::query("UPDATE evidence_holds SET until = now() - interval '1 second'")
        .execute(&env.db.app)
        .await
        .unwrap();
    sqlx::query("UPDATE uploads SET created_at = now() - interval '25 hours'")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    env.check_storage().await;
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    env.sweep().await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM blobs")
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(env.store.list_prefix("").await.unwrap().is_empty());
    env.check_invariant(true).await;
    assert_eq!(env.deadlocks().await, deadlocks, "no deadlock");
    env.assert_no_open_transaction().await;
}

/// Ends the transaction a completion holds open around its `put_file`, once: the commit that
/// follows fails as after a lost connection.
fn kill_the_commit_after_the_next_put(env: &Env) {
    let su = env.su.clone();
    let fired = Arc::new(AtomicBool::new(false));
    *env.hooks.after_put.lock().unwrap() = Some(Arc::new(move || {
        let su = su.clone();
        let fired = fired.clone();
        Box::pin(async move {
            if fired.swap(true, Ordering::SeqCst) {
                return;
            }
            sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE datname = current_database() AND state LIKE 'idle in transaction%' \
                 AND pid <> pg_backend_pid()",
            )
            .execute(&su)
            .await
            .unwrap();
        })
    }));
}

/// `POST /uploads/{id}/complete` with the raw answer, to compare answers byte for byte.
async fn complete_raw(env: &Env, user: Id, upload: &str) -> (StatusCode, Vec<u8>) {
    let (status, _, body) = env
        .call(
            Some(user),
            Method::POST,
            &format!("/uploads/{upload}/complete"),
            &[("content-type", "application/json".to_owned())],
            b"{}".to_vec(),
        )
        .await;
    (status, body)
}

fn young(_: BlobName, age: Duration) -> bool {
    age < Duration::from_secs(24 * 3600)
}

/// The commit of a ciphertext completion fails after its `put_file`: the staging part is still
/// there, the put file waits for the sweep, and a retried completion answers 201, the same
/// bytes on every later call, with the invariant and the storage counts intact.
#[tokio::test(flavor = "multi_thread")]
async fn commit_failure_after_put_then_retry_completes() {
    let Some(env) = Env::new("commit_failure_after_put").await else {
        return;
    };
    let user = env.user().await;
    let upload = filled_upload(&env, user, b"a commit that never lands").await;
    kill_the_commit_after_the_next_put(&env);
    let (status, body) = complete_raw(&env, user, &upload).await;
    assert!(
        status.is_server_error(),
        "{status} {}",
        String::from_utf8_lossy(&body)
    );
    assert!(
        env.store_staging(&upload).is_file(),
        "the part survives a failed commit"
    );
    env.check_invariant_allowing(true, young).await;
    let (status, first) = complete_raw(&env, user, &upload).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&first)
    );
    let (status, again) = complete_raw(&env, user, &upload).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(first, again, "a repeated complete answers byte for byte");
    assert!(
        !env.store_staging(&upload).exists(),
        "the part goes once the completion committed"
    );
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// The process stops between a completion's `put_file` and its commit (the request is dropped
/// there): a retried completion answers 201 and the invariant holds.
#[tokio::test(flavor = "multi_thread")]
async fn crash_between_put_and_commit_then_retry_completes() {
    let Some(env) = Env::new("crash_put_commit_retry").await else {
        return;
    };
    let user = env.user().await;
    let upload = filled_upload(&env, user, b"a completion cut short").await;
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel::<()>();
    let paused_tx = Arc::new(std::sync::Mutex::new(Some(paused_tx)));
    *env.hooks.after_put.lock().unwrap() = Some(Arc::new(move || {
        let first = paused_tx.lock().unwrap().take();
        Box::pin(async move {
            if let Some(paused) = first {
                let _ = paused.send(());
                std::future::pending::<()>().await;
            }
        })
    }));
    let call = env.spawn_call(
        user,
        Method::POST,
        &format!("/uploads/{upload}/complete"),
        &[("content-type", "application/json".to_owned())],
        axum::body::Body::from("{}"),
    );
    tokio::time::timeout(Duration::from_secs(10), paused_rx)
        .await
        .unwrap()
        .unwrap();
    call.abort();
    let _ = call.await;
    assert!(env.store_staging(&upload).is_file(), "the part survives");
    let (status, body) = complete_raw(&env, user, &upload).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// Eight completions of one ciphertext upload at once, the first put among them failing: the
/// failed one answers its error, every other answers 201 with one body or 409, and a later
/// completion answers that same 201.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_ciphertext_completes_with_a_failed_put_converge() {
    let Some(env) = Env::new("parallel_completes_failed_put").await else {
        return;
    };
    let user = env.user().await;
    let upload = filled_upload(&env, user, &vec![9u8; 1 << 20]).await;
    env.hooks.fail_next_put.store(true, Ordering::SeqCst);
    let answers =
        futures_util::future::join_all((0..8).map(|_| complete_raw(&env, user, &upload))).await;
    let (status, last) = complete_raw(&env, user, &upload).await;
    assert_eq!(status, StatusCode::CREATED);
    let failed = answers.iter().filter(|a| a.0.is_server_error()).count();
    assert!(failed <= 1, "only the failed put errs: {failed}");
    for (status, body) in &answers {
        assert!(
            *status == StatusCode::CREATED
                || *status == StatusCode::CONFLICT
                || status.is_server_error(),
            "{status}"
        );
        if *status == StatusCode::CREATED {
            assert_eq!(body, &last);
        }
    }
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// Twenty five replacements of a backup (claim the new blob, release the old one) leave the
/// owner's stored bytes at one blob.
#[tokio::test(flavor = "multi_thread")]
async fn release_blob_gives_the_storage_back() {
    let Some(env) = Env::new("release_blob_storage").await else {
        return;
    };
    let user = env.user().await;
    let mut previous: Option<(BlobName, u64)> = None;
    for cycle in 0..25u8 {
        let (status, body) = env
            .upload(
                user,
                "backup",
                "application/octet-stream",
                &vec![cycle; 1000],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let name = BlobName::parse(body["blob"].as_str().unwrap()).unwrap();
        let mut tx = env.db.app.begin().await.unwrap();
        let size = env
            .media
            .claim_ciphertext(&mut tx, user, name, UploadPurpose::Backup)
            .await
            .unwrap();
        assert_eq!(size, 1000);
        if let Some((old, old_size)) = previous.replace((name, size)) {
            let freed = env.media.release_blob(&mut tx, user, old).await.unwrap();
            assert_eq!(freed, old_size);
        }
        tx.commit().await.unwrap();
        env.check_storage().await;
    }
    let total: i64 = sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(total, 1000, "one backup is stored");
    env.check_invariant(false).await;
}

/// `upload.gc` decided to remove the part of an expired upload from a snapshot, while a
/// completion holding the upload's row was about to commit it into an asset: the collector
/// waits for the row and keeps the part the asset now needs.
#[tokio::test(flavor = "multi_thread")]
async fn staging_collection_waits_for_a_completion_in_flight() {
    let Some(env) = Env::new("staging_waits_for_completion").await else {
        return;
    };
    let user = env.user().await;
    let (status, body) = env.create(user, "post_image", 4, "image/jpeg").await;
    assert_eq!(status, StatusCode::CREATED);
    let upload = body["upload_id"].as_str().unwrap().to_owned();
    let id: i64 = upload.parse().unwrap();
    env.put(user, &upload, 0, b"jpeg").await;
    sqlx::query("UPDATE uploads SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&env.db.app)
        .await
        .unwrap();
    // The completion: it holds the row, makes the asset and marks the upload complete.
    let mut tx = env.db.app.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM uploads WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let media = env.ids.next_id().unwrap();
    sqlx::query(
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, staging_file) \
         VALUES ($1, $2, 1, 0, '\\x00', $3)",
    )
    .bind(media.as_i64())
    .bind(user.as_i64())
    .bind(format!("staging/{upload}.part"))
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE uploads SET state = 1, result_media = $2 WHERE id = $1")
        .bind(id)
        .bind(media.as_i64())
        .execute(&mut *tx)
        .await
        .unwrap();
    let handler = env.handler("upload.gc");
    let job = sn_jobs::ClaimedJob {
        id: env.ids.next_id().unwrap(),
        kind: "upload.gc".to_owned(),
        payload: serde_json::json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    let gc = tokio::spawn(async move { handler.run(&job).await.map_err(|e| format!("{e:?}")) });
    let deadline = Instant::now() + Duration::from_secs(20);
    while !gc.is_finished() && Instant::now() < deadline {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND wait_event_type = 'Lock'",
        )
        .fetch_one(&env.su)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tx.commit().await.unwrap();
    assert_eq!(gc.await.unwrap(), Ok(()));
    assert!(
        env.store_staging(&upload).is_file(),
        "the part the new asset needs is kept"
    );
}

/// Claims a ciphertext upload of `bytes` for `user` and answers its blob.
async fn claimed(env: &Env, user: Id, bytes: &[u8]) -> BlobName {
    let name = env.ciphertext(user, bytes).await;
    let mut tx = env.db.app.begin().await.unwrap();
    env.media
        .claim_ciphertext(&mut tx, user, name, UploadPurpose::ChatAttachment)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    name
}

async fn total_of(env: &Env, user: Id) -> i64 {
    sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// One release in a transaction of its own; the error code when it is refused.
async fn release(env: &Env, user: Id, name: BlobName) -> Result<u64, ErrorCode> {
    let mut tx = env.db.app.begin().await.unwrap();
    let freed = env.media.release_blob(&mut tx, user, name).await;
    tx.commit().await.unwrap();
    freed.map_err(|e| e.code)
}

/// `release_blob` takes nothing on the caller's word: a user who holds no registration of the
/// blob (another user's blob, a blob never claimed, a registration already released) gets
/// NotFound, and no counter or reference moves.
#[tokio::test(flavor = "multi_thread")]
async fn release_blob_refuses_what_the_owner_does_not_hold() {
    let Some(env) = Env::new("release_blob_owner").await else {
        return;
    };
    let alice = env.user().await;
    let bob = env.user().await;
    let hers = claimed(&env, alice, &[1u8; 18]).await;
    let his = claimed(&env, bob, &[2u8; 40]).await;
    let unclaimed = env.ciphertext(alice, &[3u8; 7]).await;
    env.check_storage().await;

    assert_eq!(
        release(&env, bob, hers).await,
        Err(ErrorCode::NotFound),
        "wrong owner"
    );
    assert_eq!(total_of(&env, alice).await, 25);
    assert_eq!(total_of(&env, bob).await, 40);
    assert_eq!(env.refcount(hers).await, Some(1));
    env.check_storage().await;

    assert_eq!(
        release(&env, alice, his).await,
        Err(ErrorCode::NotFound),
        "wrong blob"
    );
    assert_eq!(env.refcount(his).await, Some(1));
    assert_eq!(
        release(&env, alice, unclaimed).await,
        Err(ErrorCode::NotFound),
        "never registered"
    );
    assert_eq!(env.refcount(unclaimed).await, Some(1));
    env.check_storage().await;

    assert_eq!(release(&env, alice, hers).await, Ok(18));
    assert_eq!(total_of(&env, alice).await, 7);
    assert_eq!(env.refcount(hers).await, Some(0));
    env.check_storage().await;
    assert_eq!(
        release(&env, alice, hers).await,
        Err(ErrorCode::NotFound),
        "released twice"
    );
    assert_eq!(total_of(&env, alice).await, 7);
    assert_eq!(env.refcount(hers).await, Some(0));
    env.check_storage().await;
    env.check_invariant(true).await;
}

/// Sixteen parallel releases of one registration: exactly one frees the bytes.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_releases_of_one_registration_one_wins() {
    let Some(env) = Env::new("release_blob_parallel").await else {
        return;
    };
    let user = env.user().await;
    let name = claimed(&env, user, &[9u8; 1000]).await;
    let mut tries = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let media = env.media.clone();
        let pool = env.db.app.clone();
        tries.spawn(async move {
            let mut tx = pool.begin().await.unwrap();
            let freed = media.release_blob(&mut tx, user, name).await;
            tx.commit().await.unwrap();
            freed.map_err(|e| e.code)
        });
    }
    let mut won = 0;
    while let Some(outcome) = tries.join_next().await {
        match outcome.unwrap() {
            Ok(freed) => {
                assert_eq!(freed, 1000);
                won += 1;
            }
            Err(code) => assert_eq!(code, ErrorCode::NotFound),
        }
    }
    assert_eq!(won, 1, "one release of one registration");
    assert_eq!(total_of(&env, user).await, 0);
    assert_eq!(env.refcount(name).await, Some(0));
    env.check_storage().await;
    env.check_invariant(true).await;
}

/// A registered blob stays registered past the purge of finished upload rows, so its owner can
/// still release it a week later.
#[tokio::test(flavor = "multi_thread")]
async fn registration_survives_the_finished_upload_purge() {
    let Some(env) = Env::new("release_after_purge").await else {
        return;
    };
    let user = env.user().await;
    let name = claimed(&env, user, &[4u8; 30]).await;
    sqlx::query("UPDATE uploads SET created_at = now() - interval '8 days'")
        .execute(&env.db.app)
        .await
        .unwrap();
    env.run_periodic("upload.gc").await.unwrap();
    env.check_storage().await;
    assert_eq!(
        release(&env, user, name).await,
        Ok(30),
        "released after a week"
    );
    assert_eq!(total_of(&env, user).await, 0);
    env.check_storage().await;
    env.check_invariant(true).await;
}

/// One hourly run takes every candidate, however many a batch holds, so "within two hours" does
/// not depend on how many files were released at once.
#[tokio::test(flavor = "multi_thread")]
async fn one_blob_gc_run_collects_more_candidates_than_a_batch() {
    let Some(env) = Env::new("one_blob_gc_run_collects_more_candidates_than_a_batch").await else {
        return;
    };
    let user = env.user().await;
    let mut names = Vec::new();
    for n in 0..230 {
        names.push(released_blob(&env, user, format!("blob number {n}").as_bytes()).await);
    }
    env.age_zero_rows().await;
    env.run_periodic("blob.gc").await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM blobs")
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(names.iter().all(|n| !env.blob_path(*n).exists()));
    env.check_invariant(true).await;
    env.assert_no_open_transaction().await;
}
