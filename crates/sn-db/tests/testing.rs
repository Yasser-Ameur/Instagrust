#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

mod common;

use sqlx::migrate::Migrator;
use sqlx::{Connection, PgConnection, PgPool};

use common::{
    capture_logs, child, describe, is_child, options, random_hex, run_child, sqlstate, su_pool,
    su_url,
};
use sn_db::testing::{test_db, test_db_with};
use sn_db::{MIGRATOR, migrations_fingerprint};

/// The base migration and one more that creates table `probe`: a second migration set, as
/// another worktree would have.
static EXTRA: Migrator = sqlx::migrate!("tests/fixtures/extra_migrations");
/// EXTRA with migration 1 edited under the same version: only its checksum differs.
static CHANGED: Migrator = sqlx::migrate!("tests/fixtures/changed_migrations");
/// A set used only by `parallel_test_processes`, which drops its template.
static RACE: Migrator = sqlx::migrate!("tests/fixtures/race_migrations");

/// The advisory lock key of DESIGN 6.5 step 1.
const TEST_LOCK_KEY: i64 = 727_001;

fn template_name(migrator: &Migrator) -> String {
    format!("sn_tmpl_{}", &migrations_fingerprint(migrator)[..12])
}

/// The oid and template flag of a database, if it exists.
async fn database_row(su: &PgPool, name: &str) -> Option<(i64, bool)> {
    sqlx::query_as::<_, (i64, bool)>(
        "SELECT oid::bigint, datistemplate FROM pg_database WHERE datname = $1",
    )
    .bind(name)
    .fetch_optional(su)
    .await
    .unwrap()
}

/// Twelve random hex digits, the shape of a template name's fingerprint part.
fn random_hex12() -> String {
    format!("{}{}", random_hex(), &random_hex()[..4])
}

async fn exec(pool: &PgPool, sql: String) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap();
}

/// Drops a template database this test made, whatever state it is in.
async fn drop_template(su: &PgPool, name: &str) {
    if database_row(su, name).await.is_some() {
        exec(su, format!("ALTER DATABASE \"{name}\" IS_TEMPLATE false")).await;
        exec(su, format!("DROP DATABASE \"{name}\" WITH (FORCE)")).await;
    }
}

async fn has_table(pool: &PgPool, table: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The child of `test_db_skips_loudly`: asks for a database with no URL in its environment.
#[tokio::test]
#[ignore = "helper: test_db_skips_loudly runs it in a child process"]
async fn skip_child() {
    if !is_child("skip") {
        return;
    }
    assert!(test_db("sn_db::skip_probe").await.is_none());
}

#[tokio::test]
async fn test_db_skips_loudly() {
    if is_child("skip") {
        return;
    }
    let out = child("skip_child", "skip", true).output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SKIPPED sn_db::skip_probe: SN_TEST_DATABASE_URL not set"),
        "{}",
        describe(&out)
    );

    // With SN_REQUIRE_DB=1 a missing database fails the test instead.
    let out = child("skip_child", "skip", true)
        .env("SN_REQUIRE_DB", "1")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("sn_db::skip_probe: SN_REQUIRE_DB=1 but SN_TEST_DATABASE_URL is not set"),
        "{}",
        describe(&out)
    );
}

#[tokio::test]
async fn test_db_template_reused() {
    let Some(first) = test_db(module_path!()).await else {
        return;
    };
    let su = su_pool("postgres").await;
    let tmpl = template_name(&MIGRATOR);
    let (oid, is_template) = database_row(&su, &tmpl).await.expect("template exists");
    assert!(is_template);

    let second = test_db(module_path!()).await.unwrap();
    assert_ne!(first.name, second.name);
    let (oid_again, _) = database_row(&su, &tmpl)
        .await
        .expect("template still exists");
    assert_eq!(oid, oid_again, "the second call rebuilt the template");

    let meta = su_pool("sn_test_meta").await;
    let used: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM templates WHERE name = $1 AND last_used > now() - interval '1 minute'",
    )
    .bind(&tmpl)
    .fetch_one(&meta)
    .await
    .unwrap();
    assert_eq!(used, 1);

    for db in [&first, &second] {
        assert!(has_table(&db.app, "audit_log").await);
    }
}

#[tokio::test]
async fn template_rebuilt_on_new_fingerprint() {
    let Some(base) = test_db(module_path!()).await else {
        return;
    };
    let extra = test_db_with(module_path!(), &EXTRA).await.unwrap();
    let changed = test_db_with(module_path!(), &CHANGED).await.unwrap();
    assert_ne!(
        migrations_fingerprint(&MIGRATOR),
        migrations_fingerprint(&EXTRA)
    );
    // Same versions, one edited file: a different fingerprint, so a template of its own.
    let versions = |m: &Migrator| m.iter().map(|x| x.version).collect::<Vec<_>>();
    assert_eq!(versions(&EXTRA), versions(&CHANGED));
    assert_ne!(
        migrations_fingerprint(&EXTRA),
        migrations_fingerprint(&CHANGED)
    );

    let su = su_pool("postgres").await;
    for migrator in [&MIGRATOR, &EXTRA, &CHANGED] {
        let (_, is_template) = database_row(&su, &template_name(migrator))
            .await
            .expect("one template per migration set");
        assert!(is_template);
    }

    assert!(has_table(&base.app, "audit_log").await);
    assert!(!has_table(&base.app, "probe").await);
    assert!(has_table(&extra.app, "audit_log").await);
    assert!(has_table(&extra.app, "probe").await);
    let changed_column = |db: &PgPool| {
        let db = db.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
                 WHERE table_name = 'probe' AND column_name = 'changed')",
            )
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert!(!changed_column(&extra.app).await);
    assert!(changed_column(&changed.app).await);
}

#[tokio::test]
async fn stale_template_dropped() {
    if su_url().is_none() {
        assert!(test_db(module_path!()).await.is_none());
        return;
    }
    let su = su_pool("postgres").await;
    // Makes sure sn_test_meta exists before writing to it.
    drop(test_db(module_path!()).await.unwrap());
    let meta = su_pool("sn_test_meta").await;

    let stale = format!("sn_tmpl_{}", random_hex12());
    let fresh = format!("sn_tmpl_{}", random_hex12());
    // A stale row naming a database that is not a template of ours is never dropped.
    let foreign = format!("sn_foreign_{}", random_hex());
    for (name, age) in [(&stale, "2 days"), (&fresh, "1 hour"), (&foreign, "2 days")] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{name}\" IS_TEMPLATE true ALLOW_CONNECTIONS false"
        )))
        .execute(&su)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO templates (name, fingerprint, last_used) \
             VALUES ($1, 'fake', now() - $2::interval)",
        )
        .bind(name)
        .bind(age)
        .execute(&meta)
        .await
        .unwrap();
    }

    let db = test_db(module_path!()).await.unwrap();
    let stale_gone = database_row(&su, &stale).await.is_none();
    let fresh_kept = database_row(&su, &fresh).await.is_some();
    let foreign_kept = database_row(&su, &foreign).await.is_some();
    let stale_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM templates WHERE name = $1")
        .bind(&stale)
        .fetch_one(&meta)
        .await
        .unwrap();
    let current_kept = database_row(&su, &template_name(&MIGRATOR)).await.is_some();

    // The fakes are this test's own; they go before the assertions can fail.
    for name in [&stale, &fresh, &foreign] {
        drop_template(&su, name).await;
        sqlx::query("DELETE FROM templates WHERE name = $1")
            .bind(name)
            .execute(&meta)
            .await
            .unwrap();
    }
    drop(db);

    assert!(stale_gone, "a template unused for two days is dropped");
    assert_eq!(stale_rows, 0, "its sn_test_meta row goes with it");
    assert!(fresh_kept, "a template used an hour ago is kept");
    assert!(
        foreign_kept,
        "a name not shaped like a template is never dropped"
    );
    assert!(current_kept, "the template in use is kept");
}

/// The child of `parallel_test_processes`: takes a few databases while its sibling does the
/// same, the first of them from a template that does not exist yet.
#[tokio::test]
#[ignore = "helper: parallel_test_processes runs two of it at once"]
async fn parallel_child() {
    if !is_child("parallel") {
        return;
    }
    for _ in 0..3 {
        let db = test_db_with(module_path!(), &RACE).await.unwrap();
        assert!(has_table(&db.app, "race").await);
    }
}

#[tokio::test]
async fn parallel_test_processes() {
    if su_url().is_none() {
        assert!(test_db(module_path!()).await.is_none());
        return;
    }
    // Drops the RACE template under the lock, so both children race to build it.
    let su = su_pool("postgres").await;
    let template = template_name(&RACE);
    {
        let mut lock = su.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(TEST_LOCK_KEY)
            .execute(&mut *lock)
            .await
            .unwrap();
        drop_template(&su, &template).await;
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(TEST_LOCK_KEY)
            .execute(&mut *lock)
            .await
            .unwrap();
    }
    assert!(database_row(&su, &template).await.is_none());

    let children: Vec<_> = (0..2)
        .map(|_| {
            child("parallel_child", "parallel", false)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outputs: Vec<_> = children
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();
    for out in &outputs {
        assert!(out.status.success(), "{}", describe(out));
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{}",
            describe(out)
        );
    }
}

#[tokio::test]
async fn roles_never_altered() {
    let Some(db) = test_db(module_path!()).await else {
        return;
    };
    let su = su_pool("postgres").await;
    let suffix = random_hex();
    let owner = format!("snd_owner_x{suffix}");
    let app = format!("snd_app_x{suffix}");

    sn_db::roles::ensure_roles(&su, &owner, "first_pw", &app, "first_pw")
        .await
        .unwrap();
    sn_db::roles::ensure_roles(&su, &owner, "second_pw", &app, "second_pw")
        .await
        .unwrap();

    let mut logins = Vec::new();
    for role in [&owner, &app] {
        for pw in ["first_pw", "second_pw"] {
            let ok = PgConnection::connect_with(&options(role, pw, &db.name))
                .await
                .is_ok();
            logins.push((role.clone(), pw, ok));
        }
    }
    let memberships: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.rolname::text, g.rolname::text FROM pg_auth_members a \
         JOIN pg_roles m ON m.oid = a.member JOIN pg_roles g ON g.oid = a.roleid \
         WHERE m.rolname = ANY($1) ORDER BY 1",
    )
    .bind([&app, &owner])
    .fetch_all(&su)
    .await
    .unwrap();

    for role in [&owner, &app] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP ROLE \"{role}\"")))
            .execute(&su)
            .await
            .unwrap();
    }

    for (role, pw, ok) in logins {
        assert_eq!(ok, pw == "first_pw", "{role} logging in with {pw}");
    }
    assert_eq!(
        memberships,
        vec![
            (app.clone(), "sn_app".to_owned()),
            (owner.clone(), "sn_owner".to_owned())
        ]
    );
}

#[tokio::test]
async fn app_role_cannot_touch_sqlx_migrations() {
    let Some(db) = test_db(module_path!()).await else {
        return;
    };
    let owners: Vec<(String, String)> = sqlx::query_as(
        "SELECT tablename::text, tableowner::text FROM pg_tables \
         WHERE schemaname = 'public' ORDER BY 1",
    )
    .fetch_all(&db.app)
    .await
    .unwrap();
    assert!(owners.iter().any(|(t, _)| t == "_sqlx_migrations"));
    assert!(owners.iter().any(|(t, _)| t == "audit_log"));
    for (table, owner) in &owners {
        assert_eq!(owner, "sn_owner", "owner of {table}");
    }

    for sql in [
        "SELECT count(*) FROM _sqlx_migrations",
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (999, 'x', true, '\\x00', 0)",
        "UPDATE _sqlx_migrations SET description = 'x'",
        "DELETE FROM _sqlx_migrations",
        "TRUNCATE _sqlx_migrations",
        "DROP TABLE _sqlx_migrations",
    ] {
        let err = sqlx::query(sql).execute(&db.app).await.unwrap_err();
        let code = sqlstate(&err);
        assert!(
            code.as_deref() == Some("42501"),
            "{sql}: expected insufficient_privilege, got {code:?}"
        );
    }

    // The owner pool acts as sn_owner, which may read it.
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
}

#[tokio::test]
async fn connect_applies_pool_settings() {
    let Some(db) = test_db(module_path!()).await else {
        return;
    };
    let cluster = options("snd_app_test", "snd_test", &db.name);
    let url = format!(
        "postgres://snd_app_test:snd_test@{}:{}/{}",
        cluster.get_host(),
        cluster.get_port(),
        db.name
    );
    let cfg = sn_core::DatabaseConfig {
        url: url.clone(),
        migrate_url: None,
        max_connections: 3,
        statement_timeout_ms: 1234,
        idle_in_transaction_timeout_ms: 4321,
        acquire_timeout_ms: 500,
    };
    let pool = sn_db::connect(&url, &cfg).await.unwrap();
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(timeout, "1234ms");
    let idle: String = sqlx::query_scalar("SHOW idle_in_transaction_session_timeout")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(idle, "4321ms", "idle transactions are not ended");
    assert_eq!(pool.options().get_max_connections(), 3);
    pool.close().await;
}

#[tokio::test]
async fn ensure_roles_logs_no_password() {
    if su_url().is_none() {
        assert!(test_db(module_path!()).await.is_none());
        return;
    }
    run_child("roles_log_child", "roles_log");
}

/// The child of `ensure_roles_logs_no_password`, alone in its process with a global log capture.
#[tokio::test]
#[ignore = "helper: ensure_roles_logs_no_password runs it in a child process"]
async fn roles_log_child() {
    if !is_child("roles_log") {
        return;
    }
    let _db = test_db(module_path!()).await.unwrap();
    let su = su_pool("postgres").await;
    let suffix = random_hex();
    let owner = format!("snd_owner_l{suffix}");
    let app = format!("snd_app_l{suffix}");
    let password = format!("pw_secret_{}", random_hex12());

    let logs = capture_logs();
    let created = sn_db::roles::ensure_roles(&su, &owner, &password, &app, &password).await;
    for role in [&owner, &app] {
        exec(&su, format!("DROP ROLE IF EXISTS \"{role}\"")).await;
    }
    created.unwrap();

    let text = logs.text();
    assert!(
        text.contains("pg_roles"),
        "the capture saw sqlx's statement log:\n{text}"
    );
    assert!(
        !text.contains(&password),
        "a log line holds the password:\n{text}"
    );
}

#[tokio::test]
async fn stale_test_db_dropped_only_by_shape() {
    if su_url().is_none() {
        assert!(test_db(module_path!()).await.is_none());
        return;
    }
    let su = su_pool("postgres").await;
    let old = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 7200;
    let well_formed = format!("sn_test_{old}_{}", random_hex());
    // Old by their number, but not the shape step 5 creates: never dropped.
    let no_suffix = format!("sn_test_{old}");
    let short = format!("sn_test_1_{}", random_hex());
    let prod = "sn_test_1_prod".to_owned();
    for name in [&well_formed, &no_suffix, &short, &prod] {
        if database_row(&su, name).await.is_none() {
            exec(&su, format!("CREATE DATABASE \"{name}\"")).await;
        }
    }

    let db = test_db(module_path!()).await.unwrap();
    let gone = database_row(&su, &well_formed).await.is_none();
    let meta_kept = database_row(&su, "sn_test_meta").await.is_some();
    let kept: Vec<bool> = {
        let mut kept = Vec::new();
        for name in [&no_suffix, &short, &prod] {
            kept.push(database_row(&su, name).await.is_some());
        }
        kept
    };
    for name in [&well_formed, &no_suffix, &short, &prod] {
        exec(
            &su,
            format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
        )
        .await;
    }
    drop(db);

    assert!(gone, "an old database of the test shape is dropped");
    assert!(meta_kept, "sn_test_meta is kept");
    assert_eq!(kept, vec![true, true, true], "{no_suffix}, {short}, {prod}");
}
