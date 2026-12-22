//! Statements of reasons, a user's purge and export, and `reports.prune` (DESIGN 4.11, 6.2,
//! PRD R43, R48).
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
use support::*;

/// An action against `owner` made `days_ago` days back, and its statement when `statement` is
/// set; returns (action id, statement id).
async fn action(app: &App, owner: &User, days_ago: i32, statement: bool) -> (i64, Option<i64>) {
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO moderation_actions (id, moderator_id, target_type, target_id, \
         target_owner_id, action, ground, reference, facts, created_at) \
         VALUES ($1, 1, 3, $2, $2, 2, 2, 'terms 4.2', 'spam', now() - make_interval(days => $3))",
    )
    .bind(id)
    .bind(owner.id)
    .bind(days_ago)
    .execute(&app.db.owner)
    .await
    .unwrap();
    if !statement {
        return (id, None);
    }
    let sid = app.seeds.next_id().unwrap().as_i64();
    let body = json!({
        "id": sid.to_string(), "action": "restrict", "target_type": "user",
        "target_id": owner.id.to_string(), "ground": "terms", "reference": "terms 4.2",
        "facts": "spam", "automated": false, "redress": "Reply to appeal.",
        "created_at": "2026-12-13T00:00:00Z",
        // Never stored by moderation, and never answered if it were.
        "reporter_id": "123", "reporter_email": "ana@example.org",
    });
    sqlx::query(
        "INSERT INTO statements_of_reasons (id, action_id, user_id, body, created_at) \
         VALUES ($1, $2, $3, $4, now() - make_interval(days => $5))",
    )
    .bind(sid)
    .bind(id)
    .bind(owner.id)
    .bind(body)
    .bind(days_ago)
    .execute(&app.db.owner)
    .await
    .unwrap();
    (id, Some(sid))
}

#[tokio::test]
async fn statements_are_the_users_own_newest_first() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let mut mine = Vec::new();
    for _ in 0..3 {
        mine.push(action(&app, &ana, 0, true).await.1.unwrap());
    }
    let (_, bobs) = action(&app, &bob, 0, true).await;
    let bobs = bobs.unwrap();

    let first = get(&app, "/api/v1/me/statements?limit=2", &ana).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let ids = |r: &Resp| -> Vec<String> {
        r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(&first), [mine[2].to_string(), mine[1].to_string()]);
    let cursor = first.body["next_cursor"].as_str().unwrap().to_owned();
    assert_eq!(cursor, mine[1].to_string());
    let second = get(
        &app,
        &format!("/api/v1/me/statements?limit=2&cursor={cursor}"),
        &ana,
    )
    .await;
    assert_eq!(ids(&second), [mine[0].to_string()]);
    assert_eq!(second.body["next_cursor"], Value::Null);

    // The view's keys only: a reporter field stored beside them is never answered.
    let one = get(&app, &format!("/api/v1/me/statements/{}", mine[0]), &ana).await;
    assert_eq!(one.status, 200, "{}", one.body);
    let mut keys: Vec<&String> = one.body.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "action",
            "automated",
            "created_at",
            "facts",
            "ground",
            "id",
            "redress",
            "reference",
            "target_id",
            "target_type"
        ]
    );
    for page in [&first, &second] {
        assert!(!page.body.to_string().contains("reporter"), "{}", page.body);
    }

    // Another user's statement and a missing one look the same.
    for path in [
        format!("/api/v1/me/statements/{bobs}"),
        "/api/v1/me/statements/999".to_owned(),
        "/api/v1/me/statements/x".to_owned(),
    ] {
        let r = get(&app, &path, &ana).await;
        assert_eq!(r.status, 404, "{path}: {}", r.body);
    }
    assert!(!ids(&get(&app, "/api/v1/me/statements", &ana).await).contains(&bobs.to_string()));
    for bad in ["?cursor=x", "?limit=-1", "?cursor=01"] {
        let r = get(&app, &format!("/api/v1/me/statements{bad}"), &ana).await;
        assert_eq!(r.status, 400, "{bad}");
    }
    // Signed out: 401.
    assert_eq!(get_anon(&app, "/api/v1/me/statements").await.status, 401);
    assert_eq!(
        get_anon(&app, &format!("/api/v1/me/statements/{}", mine[0]))
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn purge_user_idempotent() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let p = post(&app, &bob).await;
    app.chat.join(ana.id, 7, 1);
    app.chat.sent(7, 1, None);
    let r1 = report(&app, &ana, &report_body("post", p)).await.id();
    let m = json!({
        "target_type": "message", "category": "terms_spam", "explanation": "",
        "conversation_id": "7", "message_seq": 1, "message_plaintext": "buy now",
    });
    let r2 = report(&app, &ana, &m).await.id();
    let theirs = report(&app, &bob, &report_body("user", ana.id)).await.id();
    action(&app, &ana, 0, true).await;

    app.safety.purge_user(ana.id()).await.unwrap();
    for id in [r1, r2] {
        let row = report_row(&app, id).await;
        assert_eq!(row["reporter_id"], Value::Null);
    }
    // Content stays, the plaintext included; reports about the user keep the numeric id.
    assert_eq!(report_row(&app, r2).await["message_plaintext"], "buy now");
    let row = report_row(&app, theirs).await;
    assert_eq!(row["reporter_id"], bob.id);
    assert_eq!(row["target_owner_id"], ana.id);
    assert_eq!(
        scalar_i64(
            &app,
            &format!(
                "SELECT count(*) FROM statements_of_reasons WHERE user_id = {}",
                ana.id
            )
        )
        .await,
        1
    );
    // Again, and for a user without a row: nothing changes, nothing fails.
    app.safety.purge_user(ana.id()).await.unwrap();
    app.safety
        .purge_user(sn_core::Id::from_i64(424_242))
        .await
        .unwrap();
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 3);
    // The users row's deletion afterwards leaves the reports in place.
    exec(&app, &format!("DELETE FROM users WHERE id = {}", ana.id)).await;
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 3);
    // Reports by others go on.
    assert_eq!(
        report(&app, &bob, &report_body("post", p)).await.status,
        201
    );
}

#[tokio::test]
async fn export_user_returns_only_own_data() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let p = post(&app, &bob).await;
    app.chat.join(ana.id, 7, 1);
    app.chat
        .sent(7, 1, Some(envelope(5, Some(bob.id), 1, vec![9, 9, 9])));
    let r1 = report(&app, &ana, &report_body("post", p)).await.id();
    let m = json!({
        "target_type": "message", "category": "terms_spam", "explanation": "see",
        "conversation_id": "7", "message_seq": 1, "message_plaintext": "buy now",
    });
    let r2 = report(&app, &ana, &m).await.id();
    report(&app, &bob, &report_body("user", ana.id)).await;
    let (_, mine) = action(&app, &ana, 0, true).await;
    action(&app, &bob, 0, true).await;

    let export = app.safety.export_user(ana.id()).await.unwrap();
    let reports = export["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 2, "{export}");
    assert_eq!(reports[0]["id"], r1.to_string());
    assert_eq!(reports[0]["target_type"], "post");
    assert_eq!(reports[0]["target_id"], p.to_string());
    assert_eq!(reports[0]["category"], "terms_harassment");
    assert_eq!(reports[0]["state"], "open");
    assert_eq!(reports[1]["id"], r2.to_string());
    assert_eq!(reports[1]["target_type"], "message");
    assert_eq!(reports[1]["message_plaintext"], "buy now");
    assert_eq!(reports[1]["conversation_id"], "7");
    let statements = export["statements"].as_array().unwrap();
    assert_eq!(statements.len(), 1);
    assert_eq!(statements[0]["id"], mine.unwrap().to_string());
    let text = export.to_string();
    // Not another reporter, not the owner of what was reported, not the ciphertext copy.
    let bob_id = bob.id.to_string();
    for absent in ["reporter", "target_owner", "ciphertext", bob_id.as_str()] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
    let empty = app
        .safety
        .export_user(sn_core::Id::from_i64(424_242))
        .await
        .unwrap();
    assert_eq!(empty, json!({"reports": [], "statements": []}));
}

#[tokio::test]
async fn reports_prune_deletes_past_the_retention() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let p = post(&app, &ana).await;
    let fresh = report(&app, &ana, &report_body("post", p)).await.id();
    let old = report(&app, &ana, &report_body("post", p)).await.id();
    let linked_old = report(&app, &ana, &report_body("post", p)).await.id();
    exec(
        &app,
        &format!(
            "UPDATE reports SET created_at = now() - interval '1096 days' WHERE id IN ({old}, {linked_old})"
        ),
    )
    .await;
    let (old_action, _) = action(&app, &ana, 1_096, true).await;
    action(&app, &ana, 1_100, false).await;
    let (new_action, new_statement) = action(&app, &ana, 1_094, true).await;
    for (a, r) in [
        (old_action, linked_old),
        (new_action, fresh),
        (new_action, linked_old),
    ] {
        exec(
            &app,
            &format!("INSERT INTO action_reports VALUES ({a}, {r})"),
        )
        .await;
    }

    let handlers = app.safety.handlers();
    let kinds: Vec<&str> = handlers.iter().map(|h| h.kind()).collect();
    assert_eq!(
        kinds,
        [
            "reports.prune",
            "audit.verify",
            "audit.prune",
            "moderation.decided"
        ]
    );
    let h = &handlers[0];
    assert_eq!(h.kind(), "reports.prune");
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    h.run(&job).await.unwrap();
    let reports: Vec<i64> = sqlx::query_scalar("SELECT id FROM reports ORDER BY id")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(reports, [fresh]);
    let actions: Vec<i64> = sqlx::query_scalar("SELECT id FROM moderation_actions")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(actions, [new_action]);
    let statements: Vec<i64> = sqlx::query_scalar("SELECT id FROM statements_of_reasons")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(statements, [new_statement.unwrap()]);
    let links: Vec<(i64, i64)> = sqlx::query_as("SELECT action_id, report_id FROM action_reports")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(links, [(new_action, fresh)]);
    // A second run finds nothing more.
    h.run(&job).await.unwrap();
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 1);
}

#[tokio::test]
async fn reports_prune_runs_past_one_batch() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    exec(
        &app,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, category, explanation, created_at) \
             SELECT g, 1, {}, 3, 13, '', now() - interval '1200 days' FROM generate_series(1, 10050) g; \
             INSERT INTO moderation_actions (id, moderator_id, target_type, target_id, target_owner_id, \
               action, ground, reference, facts, created_at) \
             SELECT g, 1, 3, 1, 1, 4, 2, 'r', 'f', now() - interval '1200 days' FROM generate_series(1, 10050) g; \
             INSERT INTO action_reports SELECT g, g FROM generate_series(1, 10050) g;",
            ana.id
        ),
    )
    .await;
    let h = app.safety.handlers().remove(0);
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    h.run(&job).await.unwrap();
    for table in ["reports", "moderation_actions", "action_reports"] {
        assert_eq!(
            scalar_i64(&app, &format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
}

/// Purges and the prune take report rows in one order, so a storm of both never deadlocks. The
/// reports are laid out with their ids falling along the table, so a scan in table order and one
/// in id order meet each other's rows in opposite orders.
#[tokio::test]
async fn purges_and_prune_never_deadlock() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let h = app.safety.handlers().remove(0);
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    let before = deadlocks(&app).await;
    let mut failures = Vec::new();
    for round in 0..4i64 {
        let mut users = Vec::new();
        for i in 0..16 {
            users.push(seed(&app, &format!("u{round}_{i}")).await);
        }
        let ids: Vec<String> = users.iter().map(|u| u.id.to_string()).collect();
        let base = 1_000_000 + round * 100_000;
        // 40,000 old reports, ids falling along the table, the sixteen users interleaved.
        exec(
            &app,
            &format!(
                "INSERT INTO reports (id, source, reporter_id, target_type, category, explanation, created_at) \
                 SELECT {base} + g, 1, (ARRAY[{}])[g % 16 + 1], 3, 13, '', now() - interval '1200 days' \
                 FROM generate_series(40000, 1, -1) g",
                ids.join(", ")
            ),
        )
        .await;
        let mut tasks = tokio::task::JoinSet::new();
        for u in &users {
            let safety = app.safety.clone();
            let id = u.id();
            tasks.spawn(async move { safety.purge_user(id).await.map_err(|e| e.to_string()) });
        }
        let prune = {
            let h = h.clone();
            let job = job.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                h.run(&job).await.map_err(|e| format!("{e:?}"))
            })
        };
        while let Some(done) = tasks.join_next().await {
            if let Err(e) = done.unwrap() {
                failures.push(e);
            }
        }
        if let Err(e) = prune.await.unwrap() {
            failures.push(e);
        }
        // Whatever the prune left is deleted before the next round.
        h.run(&job).await.unwrap();
    }
    assert_eq!(failures, Vec::<String>::new());
    assert_eq!(deadlocks(&app).await - before, 0);
}

/// A purge and the prune that both stop at one report another transaction holds, then go on:
/// taken in one order, each waits for the other at most once and neither deadlocks.
#[tokio::test]
async fn a_purge_and_the_prune_meeting_on_a_held_report_never_deadlock() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let h = app.safety.handlers().remove(0);
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    let before = deadlocks(&app).await;
    let ana = seed(&app, "ana").await;
    // 1,000 old reports of one reporter, ids falling along the table.
    exec(
        &app,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, category, explanation, created_at) \
             SELECT 5000000 + g, 1, {}, 3, 13, '', now() - interval '1200 days' \
             FROM generate_series(1000, 1, -1) g; ANALYZE reports",
            ana.id
        ),
    )
    .await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM reports WHERE id = 5000500 FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let purge = {
        let safety = app.safety.clone();
        let id = ana.id();
        tokio::spawn(async move { safety.purge_user(id).await.map_err(|e| e.to_string()) })
    };
    waiters(&app, 1).await;
    let prune = tokio::spawn(async move { h.run(&job).await.map_err(|e| format!("{e:?}")) });
    waiters(&app, 2).await;
    holder.commit().await.unwrap();
    let results = [purge.await.unwrap(), prune.await.unwrap()];
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(deadlocks(&app).await - before, 0);
    assert_eq!(scalar_i64(&app, "SELECT count(*) FROM reports").await, 0);
}

/// A moderation action, its report links and its statement of reasons are never changed
/// (THREAT-MODEL section 6): the application's role may insert, read and, for the retention,
/// delete them, and update or truncate none.
#[tokio::test]
async fn actions_and_statements_are_never_changed_by_the_app() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let p = post(&app, &ana).await;
    let r = report(&app, &ana, &report_body("post", p)).await.id();
    let (a, s) = action(&app, &ana, 0, true).await;
    exec(
        &app,
        &format!("INSERT INTO action_reports VALUES ({a}, {r})"),
    )
    .await;
    for sql in [
        format!("UPDATE moderation_actions SET facts = 'x' WHERE id = {a}"),
        format!(
            "UPDATE statements_of_reasons SET user_id = 1 WHERE id = {}",
            s.unwrap()
        ),
        format!("UPDATE action_reports SET report_id = report_id WHERE action_id = {a}"),
        "TRUNCATE moderation_actions, action_reports, statements_of_reasons".to_owned(),
    ] {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
            .execute(&app.db.app)
            .await
            .expect_err(&sql);
        let code = err
            .as_database_error()
            .and_then(|e| e.code().map(|c| c.into_owned()));
        assert_eq!(code.as_deref(), Some("42501"), "{sql}: {err}");
    }
    // What the prune needs still works.
    for sql in [
        format!("DELETE FROM statements_of_reasons WHERE action_id = {a}"),
        format!("DELETE FROM action_reports WHERE action_id = {a}"),
        format!("DELETE FROM moderation_actions WHERE id = {a}"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
            .execute(&app.db.app)
            .await
            .expect(&sql);
    }
}

/// One run deletes at most 10 batches of each table, well inside its lease; the next run goes on
/// with what is left.
#[tokio::test]
async fn reports_prune_stops_at_ten_batches_a_run() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    exec(
        &app,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, category, explanation, created_at) \
             SELECT g, 1, {}, 3, 13, '', now() - interval '1200 days' FROM generate_series(1, 100050) g; \
             INSERT INTO moderation_actions (id, moderator_id, target_type, target_id, target_owner_id, \
               action, ground, reference, facts, created_at) \
             SELECT g, 1, 3, 1, 1, 4, 2, 'r', 'f', now() - interval '1200 days' FROM generate_series(1, 100050) g;",
            ana.id
        ),
    )
    .await;
    let h = app.safety.handlers().remove(0);
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    h.run(&job).await.unwrap();
    for table in ["reports", "moderation_actions"] {
        assert_eq!(
            scalar_i64(&app, &format!("SELECT count(*) FROM {table}")).await,
            50,
            "{table}"
        );
    }
    h.run(&job).await.unwrap();
    for table in ["reports", "moderation_actions"] {
        assert_eq!(
            scalar_i64(&app, &format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
}

/// The retention ends at an instant: a report or an action a little younger than
/// `safety.report_retention_days` stays, one a little older goes. The margin, 900 ms either side
/// of the instant, is far below a second or a day, so the cut cannot move by either unseen.
#[tokio::test]
async fn reports_prune_cuts_at_the_retention_instant() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let ana = seed(&app, "ana").await;
    let days = sn_core::Config::for_tests().safety.report_retention_days;
    let h = app.safety.handlers().remove(0);
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    exec(
        &app,
        &format!(
            "INSERT INTO reports (id, source, reporter_id, target_type, category, explanation, created_at) \
             VALUES (1, 1, {ana}, 3, 13, '', clock_timestamp() - interval '{days} days' + interval '900 ms'), \
                    (2, 1, {ana}, 3, 13, '', clock_timestamp() - interval '{days} days' - interval '900 ms'); \
             INSERT INTO moderation_actions (id, moderator_id, target_type, target_id, target_owner_id, \
               action, ground, reference, facts, created_at) \
             VALUES (1, 1, 3, 1, 1, 4, 2, 'r', 'f', clock_timestamp() - interval '{days} days' + interval '900 ms'), \
                    (2, 1, 3, 1, 1, 4, 2, 'r', 'f', clock_timestamp() - interval '{days} days' - interval '900 ms');",
            ana = ana.id
        ),
    )
    .await;
    h.run(&job).await.unwrap();
    for table in ["reports", "moderation_actions"] {
        let left: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM {table} ORDER BY id"
        )))
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
        assert_eq!(left, [1], "{table}");
    }
}

/// A report of a note keeps the text it was about, like the plaintext of a reported message: the
/// erasure of the note's author and of the reporter leave the row, and with it that text, for the
/// report retention, and `reports.prune` deletes the row and the text together.
#[tokio::test]
async fn a_reported_notes_text_follows_the_retention_of_its_report() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!()).await;
    let author = seed(&app, "ana").await;
    let reporter = seed(&app, "bob").await;
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, \
         category, explanation, target_text) VALUES ($1, 1, $2, 5, 77, $3, 1, 'x', 'Out for a run')",
    )
    .bind(id)
    .bind(reporter.id)
    .bind(author.id)
    .execute(&app.db.owner)
    .await
    .unwrap();
    for who in [&author, &reporter] {
        app.safety.purge_user(who.id()).await.unwrap();
    }
    let kept: Option<String> = sqlx::query_scalar("SELECT target_text FROM reports WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(kept.as_deref(), Some("Out for a run"));
    exec(
        &app,
        &format!("UPDATE reports SET created_at = now() - interval '1096 days' WHERE id = {id}"),
    )
    .await;
    let handlers = app.safety.handlers();
    let job = sn_jobs::ClaimedJob {
        id: sn_core::Id::from_i64(1),
        kind: "reports.prune".to_owned(),
        payload: json!({}),
        attempt: 1,
        max_attempts: 8,
        lease_token: 0,
        owner_id: None,
    };
    handlers[0].run(&job).await.unwrap();
    assert_eq!(
        scalar_i64(
            &app,
            &format!("SELECT count(*) FROM reports WHERE id = {id}")
        )
        .await,
        0
    );
}
