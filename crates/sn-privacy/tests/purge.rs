#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The purge (DESIGN 6.2, THREAT-MODEL T37): every crate's rows of the user go in the order the
//! design gives, the columns kept by design are the only ones left naming the user, the files
//! go with their last reference, and a purge that stops halfway is finished by the next run.

mod support;

use serde_json::json;
use sn_store::BlobStore as _;
use support::*;

/// What DESIGN 6.2 keeps on purpose, as table prefixes (a partitioned table's children share
/// its name as a prefix) and columns.
const RETAINED: &[(&str, &str)] = &[
    ("audit_log", "actor_id"),
    ("audit_log", "object_id"),
    ("moderation_actions", "moderator_id"),
    ("moderation_actions", "target_owner_id"),
    ("reports", "target_owner_id"),
    // A report or a moderation action about a user names them in target_id too, as it names
    // them in target_owner_id: legal records kept for the same 3 years (DESIGN 6.2). The
    // statement of reasons keeps it as the "target_id" key of its body, and only there: see
    // `named_in`.
    ("reports", "target_id"),
    ("moderation_actions", "target_id"),
    ("statements_of_reasons", "user_id"),
    ("feed_impressions", "author_id"),
    ("engagement_events", "author_id"),
];

async fn delete_and_expire(w: &World, user: &User) {
    step_up(w, user).await;
    let r = call(
        w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": user.name, "password": null})),
        user,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    expire(w, user).await;
}

/// The 30 days of grace pass.
async fn expire(w: &World, user: &User) {
    exec(
        w,
        &format!(
            "UPDATE users SET deletion_due_at = now() - interval '1 minute' WHERE id = {}",
            user.id
        ),
    )
    .await;
}

async fn exists(w: &World, user: &User) -> bool {
    scalar(
        w,
        &format!("SELECT count(*) FROM users WHERE id = {}", user.id),
    )
    .await
        == 1
}

/// Every (table, column, type) that can hold an id, whatever its name: bigint, a bigint array,
/// bytea (8 bytes big endian anywhere in the value), text and json or jsonb (as a number and as
/// a string).
async fn candidate_columns(w: &World) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT table_name::text, column_name::text, udt_name::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations' \
           AND udt_name IN ('int8', '_int8', 'bytea', 'text', 'varchar', 'citext', 'json', 'jsonb') \
         ORDER BY 1, 2",
    )
    .fetch_all(&w.db.owner)
    .await
    .unwrap()
}

/// The condition that says a column's value (a quoted name or an expression) holds `user`, by
/// the column's type.
fn holds(column: &str, udt: &str, user: i64) -> String {
    match udt {
        "int8" => format!("{column} = {user}"),
        "_int8" => format!("{user} = ANY({column})"),
        "bytea" => format!("position(decode('{user:016x}', 'hex') in {column}) > 0"),
        // Text, and json or jsonb as their text: the id as digits, as a number or in a string,
        // with no digit on either side.
        _ => format!("{column}::text ~ '(^|[^0-9]){user}([^0-9]|$)'"),
    }
}

/// The columns of the catalogue that still hold `user`, less the ones kept by design.
async fn named_in(w: &World, user: i64) -> Vec<(String, String, i64)> {
    let mut left = Vec::new();
    for (table, column, udt) in candidate_columns(w).await {
        let kept = RETAINED
            .iter()
            .any(|(t, c)| table.starts_with(t) && column == *c);
        if kept {
            continue;
        }
        // The statement of reasons body keeps `target_id` and nothing else of the user.
        let value = if table == "statements_of_reasons" && column == "body" {
            "(body - 'target_id')".to_owned()
        } else {
            format!("\"{column}\"")
        };
        let n = scalar(
            w,
            &format!(
                "SELECT count(*) FROM \"{table}\" WHERE {}",
                holds(&value, &udt, user)
            ),
        )
        .await;
        if n > 0 {
            left.push((table, column, n));
        }
    }
    left
}

/// Chat as the purge order test builds it, by statements: a group of the user and another,
/// each with a device that is a leaf of it.
async fn seed_chat(w: &World, ana: &User, bob: &User) -> (i64, i64, i64) {
    let conversation = w.seeds.next_id().unwrap().as_i64();
    let key = |n: i64| format!("\\x{n:064x}");
    let device = |user: i64| (w.seeds.next_id().unwrap().as_i64(), user);
    let (da, _) = device(ana.id);
    let (db, _) = device(bob.id);
    exec(
        w,
        &format!(
            "INSERT INTO devices (id, user_id, name, signature_key) VALUES \
               ({da}, {a}, 'a', '{ka}'), ({db}, {b}, 'b', '{kb}'); \
             INSERT INTO conversations (id, group_id, is_direct, admin_user_id, created_by) \
               VALUES ({conversation}, '{g}', false, {a}, {a}); \
             INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
               VALUES ({conversation}, {a}, 1, {a}), ({conversation}, {b}, 1, {a}); \
             INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
               VALUES ({conversation}, {da}, 1), ({conversation}, {db}, 1)",
            a = ana.id,
            b = bob.id,
            ka = key(da),
            kb = key(db),
            g = key(conversation),
        ),
    )
    .await;
    (conversation, da, db)
}

#[tokio::test]
async fn purge_complete() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let mine = seed_everything(&w, &ana, &bob, "ANAMARK").await;
    let theirs = seed_everything(&w, &bob, &ana, "BOBMARK").await;
    let (conversation, ana_device, bob_device) = seed_chat(&w, &ana, &bob).await;
    // More rows that name Ana: a notification she caused, one about her, a follow request,
    // an upload, an export that is ready, a passkey and recovery codes, a statement about her
    // (kept), and a report about her (kept).
    exec(
        &w,
        &format!(
            "INSERT INTO notifications (id, user_id, kind, actor_id) VALUES \
               ({n1}, {b}, 1, {a}), ({n2}, {a}, 1, {b}); \
             INSERT INTO follow_requests (requester_id, target_id) VALUES ({a}, {b}); \
             INSERT INTO uploads (id, owner_id, purpose, declared_size, content_type, state, expires_at) \
               VALUES ({up}, {a}, 1, 10, 'image/jpeg', 2, now() + interval '1 day'); \
             INSERT INTO recovery_codes (user_id, code_hash) VALUES ({a}, '\\x01'); \
             INSERT INTO user_storage (user_id, total_bytes) VALUES ({a}, 3900); \
             INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, category, explanation) \
               VALUES ({rp}, 1, {b}, 3, {a}, {a}, 1, 'about ana')",
            a = ana.id,
            b = bob.id,
            n1 = w.seeds.next_id().unwrap().as_i64(),
            n2 = w.seeds.next_id().unwrap().as_i64(),
            up = w.seeds.next_id().unwrap().as_i64(),
            rp = w.seeds.next_id().unwrap().as_i64(),
        ),
    )
    .await;
    let r = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    let export_id = r.body["export_id"].as_str().unwrap().to_owned();
    run_job(&w, "user.export", json!({ "export_id": export_id }))
        .await
        .unwrap();
    let archive: Vec<u8> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT blob_key FROM exports WHERE id = {export_id}"
    )))
    .fetch_one(&w.db.owner)
    .await
    .unwrap();
    let archive_name = sn_store::BlobName {
        key: sn_store::BlobKey(archive.try_into().unwrap()),
        ext: sn_store::Ext::Tar,
    };
    assert!(w.root.join("blobs").join(archive_name.rel_path()).exists());
    assert!(
        !named_in(&w, ana.id).await.is_empty(),
        "the scene names Ana in many columns before the purge"
    );

    // Not yet due: the job leaves her alone.
    step_up(&w, &ana).await;
    let r = call(
        &w,
        "DELETE",
        "/me",
        Some(json!({"confirm_username": "ana", "password": null})),
        &ana,
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.body);
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(
        exists(&w, &ana).await,
        "a deletion inside its grace is not purged"
    );

    expire(&w, &ana).await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    assert!(
        !w.root.join("blobs").join(archive_name.rel_path()).exists(),
        "the archive file goes with the purge, not an hour later through blob.gc"
    );

    // No column that holds a user id holds Ana's, but the ones kept by design.
    let left = named_in(&w, ana.id).await;
    assert!(
        left.is_empty(),
        "rows still naming the purged user: {left:?}"
    );
    // Her leaf is named by a pending removal, which the other member's client acts on: chat
    // was purged before the devices (DESIGN 6.2 step 1).
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM pending_removals WHERE conversation_id = {conversation} AND device_id = {ana_device}")
        )
        .await,
        1,
        "chat was purged after the devices"
    );
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM devices WHERE id IN ({ana_device})")
        )
        .await,
        0
    );
    // The audit trail of the deletion stays, with the numeric id, and ends with the purge.
    let actions: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT action FROM audit_log WHERE object_id = {} AND action LIKE 'deletion.%' ORDER BY id",
        ana.id
    )))
    .fetch_all(&w.db.owner)
    .await
    .unwrap();
    assert_eq!(actions, ["deletion.scheduled", "deletion.purged"]);
    // Bob and what is his stay, down to his device and his leaf.
    assert!(exists(&w, &bob).await);
    for (what, sql) in [
        (
            "posts",
            format!("SELECT count(*) FROM posts WHERE author_id = {}", bob.id),
        ),
        (
            "devices",
            format!("SELECT count(*) FROM devices WHERE id = {bob_device}"),
        ),
        (
            "leaves",
            format!("SELECT count(*) FROM conversation_devices WHERE device_id = {bob_device}"),
        ),
        (
            "media",
            format!(
                "SELECT count(*) FROM media_assets WHERE owner_id = {}",
                bob.id
            ),
        ),
        (
            "reports",
            format!(
                "SELECT count(*) FROM reports WHERE reporter_id = {}",
                bob.id
            ),
        ),
    ] {
        assert!(scalar(&w, &sql).await >= 1, "Bob lost his {what}");
    }

    // Files: after blob.gc no file is left that no row holds, and none of Ana's survives.
    exec(
        &w,
        "UPDATE blobs SET zero_since = now() - interval '2 hours' WHERE refcount = 0",
    )
    .await;
    run_media_job(&w, "blob.gc", json!({})).await;
    for name in [mine.image, archive_name] {
        assert!(
            !w.root.join("blobs").join(name.rel_path()).exists(),
            "{} survived the purge and blob.gc",
            name.to_api()
        );
    }
    let held: Vec<(Vec<u8>, i16)> = sqlx::query_as("SELECT key, ext FROM blobs WHERE refcount > 0")
        .fetch_all(&w.db.owner)
        .await
        .unwrap();
    let files = w.store.list_prefix("").await.unwrap();
    for file in &files {
        assert!(
            held.iter()
                .any(|(k, e)| k.as_slice() == file.key.0 && *e == file.ext.as_i16()),
            "{} is in the store and no row holds it",
            file.to_api()
        );
    }
    assert!(
        files.contains(&theirs.image),
        "Bob's file stays: the purge took only what its owner held"
    );
    // A second run finds nothing and changes nothing.
    let audits = scalar(&w, "SELECT count(*) FROM audit_log").await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(scalar(&w, "SELECT count(*) FROM audit_log").await, audits);
}

#[tokio::test]
async fn a_purge_that_stops_halfway_is_finished_by_the_next_run() {
    let _slot = db_slot().await;
    // The event log is not wired, so the purge stops at step 7 with steps 1 to 6 done.
    let w = world_with(sn_db::db_or_skip!(), &open_rules(), false).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let cara = seed(&w, "cara").await;
    seed_everything(&w, &ana, &bob, "ANAMARK").await;
    seed_everything(&w, &cara, &bob, "CARAMARK").await;
    let (conversation, ana_device, _) = seed_chat(&w, &ana, &bob).await;
    delete_and_expire(&w, &ana).await;
    delete_and_expire(&w, &cara).await;

    let first = run_job(&w, "user.purge", json!({})).await;
    assert!(
        matches!(first, Err(sn_jobs::JobError::Retryable(_))),
        "an unfinished purge is retried: {first:?}"
    );
    for user in [&ana, &cara] {
        assert!(exists(&w, user).await, "the users row goes last");
        assert_eq!(
            scalar(
                &w,
                &format!("SELECT count(*) FROM posts WHERE author_id = {}", user.id)
            )
            .await,
            0,
            "the steps before the stop were done"
        );
    }
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'deletion.purged'"
        )
        .await,
        0,
        "the audit row comes last"
    );
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM pending_removals WHERE conversation_id = {conversation} AND device_id = {ana_device}")
        )
        .await,
        1
    );

    // The wiring is repaired and the next run finishes both, the first step again changing
    // nothing: a second pending removal is not made, a count is not lowered twice.
    w.privacy.set_events(w.events.clone());
    run_job(&w, "user.purge", json!({})).await.unwrap();
    for user in [&ana, &cara] {
        assert!(!exists(&w, user).await);
        let left = named_in(&w, user.id).await;
        assert!(left.is_empty(), "{left:?}");
    }
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'deletion.purged'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &w,
            &format!(
                "SELECT count(*) FROM pending_removals WHERE conversation_id = {conversation}"
            )
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM blobs WHERE refcount < 0").await,
        0
    );
}

#[tokio::test]
async fn a_hook_run_twice_before_the_job_changes_nothing_more() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    seed_everything(&w, &ana, &bob, "ANAMARK").await;
    seed_chat(&w, &ana, &bob).await;
    delete_and_expire(&w, &ana).await;
    // Someone else (an operator's script, a crashed earlier run) already ran the first steps,
    // some of them twice.
    for _ in 0..2 {
        w.chat.purge_user(ana.id()).await.unwrap();
        w.devices.purge_user(ana.id()).await.unwrap();
        w.social.purge_user(ana.id()).await.unwrap();
    }
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    let left = named_in(&w, ana.id).await;
    assert!(left.is_empty(), "{left:?}");
}

/// The rows of a device link and of a backup (DESIGN 4.10.9) go with the account: the backup
/// record, the comparison relay, the history transfer and the hello log name no one afterwards.
#[tokio::test]
async fn a_purge_takes_the_backup_and_the_device_link_rows() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let (_, ana_device, _) = seed_chat(&w, &ana, &bob).await;
    let new_device = w.seeds.next_id().unwrap().as_i64();
    exec(
        &w,
        &format!(
            "INSERT INTO devices (id, user_id, name, signature_key) \
               VALUES ({new_device}, {a}, 'new', '\\x{new_device:064x}'); \
             INSERT INTO backups (user_id, device_id, blob_key, byte_size, kdf_salt, format_version) \
               VALUES ({a}, {ana_device}, decode('00', 'hex'), 1, decode(repeat('00', 16), 'hex'), 1); \
             INSERT INTO link_sas (target_device_id, source_device_id, nonce_a, nonce_b, expires_at, commitment) \
               VALUES ({new_device}, {ana_device}, decode(repeat('01', 16), 'hex'), \
                       decode(repeat('02', 16), 'hex'), now() + interval '5 minutes', \
                       decode(repeat('03', 16), 'hex')); \
             INSERT INTO history_transfers (target_device_id, source_device_id, blob_key, byte_size, expires_at) \
               VALUES ({new_device}, {ana_device}, decode('00', 'hex'), 1, now() + interval '7 days'); \
             INSERT INTO link_hello_log (user_id) VALUES ({a})",
            a = ana.id,
        ),
    )
    .await;
    for table in ["backups", "link_sas", "history_transfers", "link_hello_log"] {
        assert_eq!(
            scalar(&w, &format!("SELECT count(*) FROM {table}")).await,
            1,
            "{table} seeded"
        );
    }
    delete_and_expire(&w, &ana).await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    for table in ["backups", "link_sas", "history_transfers", "link_hello_log"] {
        assert_eq!(
            scalar(&w, &format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table} after the purge"
        );
    }
    let left = named_in(&w, ana.id).await;
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn only_users_whose_grace_has_passed_are_purged() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let active = seed(&w, "active").await;
    let waiting = seed(&w, "waiting").await;
    let due = seed(&w, "due").await;
    let suspended_due = seed(&w, "suspended").await;
    let suspended = seed(&w, "stays").await;
    step_up(&w, &waiting).await;
    assert_eq!(
        call(
            &w,
            "DELETE",
            "/me",
            Some(json!({"confirm_username": "waiting", "password": null})),
            &waiting
        )
        .await
        .status,
        202
    );
    delete_and_expire(&w, &due).await;
    // A suspended user who asked for deletion keeps their state and gets the date, which the
    // purge honours; one who did not is never purged.
    exec(
        &w,
        &format!(
            "UPDATE users SET state = 1, deletion_due_at = now() - interval '1 day' WHERE id = {}",
            suspended_due.id
        ),
    )
    .await;
    exec(
        &w,
        &format!("UPDATE users SET state = 1 WHERE id = {}", suspended.id),
    )
    .await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(exists(&w, &active).await);
    assert!(exists(&w, &waiting).await);
    assert!(exists(&w, &suspended).await);
    assert!(!exists(&w, &due).await);
    assert!(!exists(&w, &suspended_due).await);
}

#[tokio::test]
async fn a_purge_failing_for_one_user_does_not_stop_the_others() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let a = seed(&w, "anna").await;
    let b = seed(&w, "bert").await;
    delete_and_expire(&w, &a).await;
    delete_and_expire(&w, &b).await;
    // A row that makes the first user's purge fail in the middle: a foreign key from a table
    // no crate purges names her row, with no cascade.
    exec(
        &w,
        &format!(
            "CREATE TABLE zz_pin (user_id BIGINT REFERENCES users(id)); INSERT INTO zz_pin VALUES ({})",
            a.id
        ),
    )
    .await;
    let run = run_job(&w, "user.purge", json!({})).await;
    assert!(run.is_err(), "the failure is reported to the runner");
    assert!(exists(&w, &a).await);
    assert!(
        !exists(&w, &b).await,
        "the other user was purged all the same"
    );
    exec(&w, "DROP TABLE zz_pin").await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &a).await);
}

#[tokio::test]
async fn an_export_queued_for_a_user_who_is_purged_builds_nothing() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let queued = call(&w, "POST", "/me/export", Some(json!({})), &ana).await;
    let id = queued.body["export_id"].as_str().unwrap().to_owned();
    let other = call(&w, "POST", "/me/export", Some(json!({})), &bob).await;
    let other_id = other.body["export_id"].as_str().unwrap().to_owned();
    delete_and_expire(&w, &ana).await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    // The row went with the user, and the job that was waiting for it ends at once.
    run_job(&w, "user.export", json!({ "export_id": id }))
        .await
        .unwrap();
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM blobs WHERE ext = 6").await,
        0
    );
    // The purge ended a queued export of its user before the cascade, so a build that was
    // already past its first read finds the row ended and publishes nothing: the same outcome
    // as the cascade, and no reference is left behind.
    exec(
        &w,
        &format!("UPDATE exports SET state = 3 WHERE id = {other_id}"),
    )
    .await;
    run_job(&w, "user.export", json!({ "export_id": other_id }))
        .await
        .unwrap();
    assert_eq!(
        scalar(&w, "SELECT count(*) FROM blobs WHERE ext = 6").await,
        0
    );
}

/// Review finding M5: the process stops between the delete of the account and the audit
/// append. The failure is a trigger that refuses the `deletion.purged` row, as a crash would
/// leave it unwritten; the account is gone and the first run fails. The next run, with the
/// failure removed, writes the missing row once, and a third writes nothing.
#[tokio::test]
async fn a_purge_that_dies_before_its_audit_row_gets_the_row_on_the_next_run() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    delete_and_expire(&w, &ana).await;
    exec(
        &w,
        "CREATE FUNCTION refuse_purged_audit() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected: the process died before the audit row'; END $$; \
         CREATE TRIGGER refuse_purged_audit BEFORE INSERT ON audit_log \
         FOR EACH ROW WHEN (NEW.action = 'deletion.purged') EXECUTE FUNCTION refuse_purged_audit()",
    )
    .await;
    let first = run_job(&w, "user.purge", json!({})).await;
    assert!(
        matches!(first, Err(sn_jobs::JobError::Retryable(_))),
        "{first:?}"
    );
    assert!(!exists(&w, &ana).await, "the account went");
    let purged = format!(
        "SELECT count(*) FROM audit_log WHERE action = 'deletion.purged' AND object_id = {}",
        ana.id
    );
    assert_eq!(scalar(&w, &purged).await, 0, "the row is the one lost");

    exec(
        &w,
        "DROP TRIGGER refuse_purged_audit ON audit_log; DROP FUNCTION refuse_purged_audit()",
    )
    .await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(scalar(&w, &purged).await, 1, "the next run wrote it");
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert_eq!(scalar(&w, &purged).await, 1, "and only once");
    // Nobody else's deletion is invented: bob never asked, and a restored user is still there.
    assert_eq!(
        scalar(
            &w,
            "SELECT count(*) FROM audit_log WHERE action = 'deletion.purged'"
        )
        .await,
        1
    );
    assert!(exists(&w, &bob).await);
}

/// A media job names its user in `jobs.owner_id`, for the per
/// user caps, and the row outlives the purge (a finished job stays until its own retention). No
/// column that holds a user id may hold a purged user's, so the purge takes the id off the jobs.
/// The rows stay, ready ones included, and another user's keep their owner.
#[tokio::test]
async fn a_purge_leaves_no_job_naming_the_user() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    for (n, (state, owner)) in [(0, ana.id), (2, ana.id), (2, bob.id)]
        .into_iter()
        .enumerate()
    {
        exec(
            &w,
            &format!(
                "INSERT INTO jobs (id, kind, dedup_key, payload, owner_id, state) \
                 VALUES ({}, 'image.process', 'owned-{n}', '{{}}', {owner}, {state})",
                w.seeds.next_id().unwrap().as_i64()
            ),
        )
        .await;
    }
    delete_and_expire(&w, &ana).await;
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    let ana_owned = scalar(
        &w,
        &format!("SELECT count(*) FROM jobs WHERE owner_id = {}", ana.id),
    )
    .await;
    assert_eq!(ana_owned, 0, "jobs still name the purged user");
    let kept = scalar(
        &w,
        "SELECT count(*) FROM jobs WHERE dedup_key LIKE 'owned-%'",
    )
    .await;
    assert_eq!(kept, 3, "the job rows themselves stay");
    let bobs = scalar(
        &w,
        &format!("SELECT count(*) FROM jobs WHERE owner_id = {}", bob.id),
    )
    .await;
    assert_eq!(bobs, 1, "another user's job keeps its owner");
}

/// A direct conversation of the two, as `Chat::open_direct` makes it: the key is the smaller id
/// then the larger, 8 bytes each, big endian.
async fn seed_direct(w: &World, a: &User, b: &User) -> i64 {
    let conversation = w.seeds.next_id().unwrap().as_i64();
    let (low, high) = (a.id.min(b.id), a.id.max(b.id));
    exec(
        w,
        &format!(
            "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by) \
               VALUES ({conversation}, '\\x{conversation:064x}', true, \
                       decode('{low:016x}{high:016x}', 'hex'), {a}); \
             INSERT INTO conversation_members (conversation_id, user_id, state, added_by) \
               VALUES ({conversation}, {a}, 1, {a}), ({conversation}, {b}, 1, {a})",
            a = a.id,
            b = b.id,
        ),
    )
    .await;
    conversation
}

/// The purge leaves the user's id in no column of any type (bigint, bytea, text, json), but the
/// rows DESIGN 6.2 keeps: with a direct conversation whose partner stays, a group, reports both
/// ways, a moderation decision against the user's post and a purge that failed once first.
#[tokio::test]
async fn a_purge_leaves_the_id_in_no_column_of_any_type() {
    let _slot = db_slot().await;
    // The event log is not wired, so the first purge stops at step 7.
    let w = world_with(sn_db::db_or_skip!(), &open_rules(), false).await;
    let ana = seed(&w, "ana").await;
    let bob = seed(&w, "bob").await;
    let mine = seed_everything(&w, &ana, &bob, "ANAMARK").await;
    seed_everything(&w, &bob, &ana, "BOBMARK").await;
    seed_chat(&w, &ana, &bob).await;
    let direct = seed_direct(&w, &ana, &bob).await;
    // A decision that removed her post and suspended her, as `moderation.decided` carries it.
    let action = w.seeds.next_id().unwrap().as_i64();
    exec(
        &w,
        &format!(
            "INSERT INTO moderation_actions (id, moderator_id, target_type, target_id, \
                 target_owner_id, action, ground, reference, facts) \
               VALUES ({action}, {m}, 1, {post}, {a}, 1, 2, 'ref', 'facts'); \
             INSERT INTO jobs (id, kind, dedup_key, payload, state, finished_at) \
               VALUES ({job}, 'moderation.decided', '{action}', \
                 '{{\"action_id\": {action}, \"reports\": [], \"suspended\": {a}, \
                   \"post_gone\": {{\"post_id\": {post}, \"author_id\": {a}}}}}', 2, now())",
            m = w.seeds.next_id().unwrap().as_i64(),
            post = mine.post,
            a = ana.id,
            job = w.seeds.next_id().unwrap().as_i64(),
        ),
    )
    .await;
    // A decision against the user herself, made through the moderation route, so the statement of
    // reasons it sends her is the one `moderation.rs` writes: the scan then sees what production
    // code puts in its body (the user's id under `target_id` and under no other key).
    let moderator = seed(&w, "mod").await;
    exec(
        &w,
        &format!("UPDATE users SET role = 1 WHERE id = {}", moderator.id),
    )
    .await;
    let r = call(
        &w,
        "POST",
        "/mod/actions",
        Some(decision_against(&ana, "restrict")),
        &moderator,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let statements = scalar(
        &w,
        &format!(
            "SELECT count(*) FROM statements_of_reasons WHERE user_id = {} \
               AND body->>'target_id' = '{}'",
            ana.id, ana.id
        ),
    )
    .await;
    assert_eq!(statements, 1, "the route wrote her statement of reasons");
    delete_and_expire(&w, &ana).await;
    // The failed attempt as the runner records it: the purge job fails and its error is stored.
    let mut conn = w.db.app.acquire().await.unwrap();
    w.jobs
        .enqueue(
            &mut conn,
            sn_jobs::NewJob {
                kind: "user.purge",
                dedup_key: "a_purge_leaves_the_id".to_owned(),
                payload: json!({}),
                delay: std::time::Duration::ZERO,
                owner_id: None,
                max_attempts: 5,
            },
        )
        .await
        .unwrap();
    drop(conn);
    let claimed = w
        .jobs
        .claim(
            &["user.purge"],
            std::time::Duration::from_secs(60),
            1,
            i64::MAX,
        )
        .await
        .unwrap();
    let handlers = w.privacy.handlers();
    let handler = handlers.iter().find(|h| h.kind() == "user.purge").unwrap();
    let failure = handler.run(&claimed[0]).await.unwrap_err();
    assert!(
        matches!(failure, sn_jobs::JobError::Retryable(_)),
        "{failure:?}"
    );
    w.jobs
        .fail(&claimed[0], &failure, handler.as_ref())
        .await
        .unwrap();
    assert!(exists(&w, &ana).await, "the users row goes last");

    w.privacy.set_events(w.events.clone());
    run_job(&w, "user.purge", json!({})).await.unwrap();
    assert!(!exists(&w, &ana).await);
    let left = named_in(&w, ana.id).await;
    assert!(left.is_empty(), "columns still holding the id: {left:?}");
    // The conversation stays for Bob, under a key that names nobody.
    assert_eq!(
        scalar(
            &w,
            &format!("SELECT count(*) FROM conversations WHERE id = {direct}")
        )
        .await,
        1
    );
}

/// A user whose restore commits after the scan took them and before the purge checks the date
/// is not purged: the check is made again under the user's row lock. The row is held by another
/// connection so the purge waits at that check; the restore is written under the hold.
#[tokio::test]
async fn a_restore_between_the_scan_and_the_purge_keeps_the_user() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    delete_and_expire(&w, &ana).await;
    let mut holder = w.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(ana.id)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let purge = run_job(&w, "user.purge", json!({}));
    let restore = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query("UPDATE users SET state = 0, deletion_due_at = NULL WHERE id = $1")
            .bind(ana.id)
            .execute(&mut *holder)
            .await
            .unwrap();
        holder.commit().await.unwrap();
    };
    let (ran, ()) = tokio::join!(purge, restore);
    ran.unwrap();
    assert!(exists(&w, &ana).await, "a restored user was purged");
}

/// A moderator's decision against the user, as `POST /mod/actions` takes it.
fn decision_against(user: &User, action: &str) -> serde_json::Value {
    json!({
        "target_type": "user",
        "target_id": user.id.to_string(),
        "action": action,
        "ground": "terms",
        "reference": "Terms 4.2",
        "facts": "Spam",
        "report_ids": [],
        "block_reupload": false,
        "preserve": false,
    })
}

/// A moderator decides against a user during the purge, after the steps that scrub the decided
/// jobs ran and before the row goes: the job the decision queues names the user, so the scrub
/// is made again in the transaction that deletes the row, under the row's lock. The purge is held
/// at its step that clears `jobs.owner_id` by a lock on a job row; the decision is made under
/// the hold, then the lock is released.
#[tokio::test]
async fn a_decision_made_during_the_purge_leaves_no_id_on_its_job() {
    let _slot = db_slot().await;
    let w = world(sn_db::db_or_skip!()).await;
    let ana = seed(&w, "ana").await;
    let moderator = seed(&w, "mod").await;
    exec(
        &w,
        &format!("UPDATE users SET role = 1 WHERE id = {}", moderator.id),
    )
    .await;
    exec(
        &w,
        &format!(
            "INSERT INTO jobs (id, kind, dedup_key, payload, owner_id, state) \
             VALUES ({}, 'image.process', 'purge-hold', '{{}}', {}, 2)",
            w.seeds.next_id().unwrap().as_i64(),
            ana.id
        ),
    )
    .await;
    delete_and_expire(&w, &ana).await;
    let mut holder = w.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs WHERE dedup_key = 'purge-hold' FOR UPDATE")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    let purge = run_job(&w, "user.purge", json!({}));
    let decide = async {
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        assert!(
            exists(&w, &ana).await,
            "the purge is held before its last step"
        );
        let r = call(
            &w,
            "POST",
            "/mod/actions",
            Some(decision_against(&ana, "suspend_user")),
            &moderator,
        )
        .await;
        assert_eq!(r.status, 201, "{}", r.body);
        holder.commit().await.unwrap();
    };
    let (ran, ()) = tokio::join!(purge, decide);
    ran.unwrap();
    assert!(!exists(&w, &ana).await);
    let named = scalar(
        &w,
        &format!(
            "SELECT count(*) FROM jobs WHERE payload::text ~ '(^|[^0-9]){id}([^0-9]|$)' \
                OR last_error ~ '(^|[^0-9]){id}([^0-9]|$)'",
            id = ana.id
        ),
    )
    .await;
    assert_eq!(named, 0, "a job still names the purged user");
}
