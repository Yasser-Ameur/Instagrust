#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Grants after every migration: no function of the owner role is executable by PUBLIC, and the
//! application role keeps what DESIGN 4.3.1 lets it call (migration 0003).

#[tokio::test]
async fn functions_not_executable_by_public() {
    let Some(db) = sn_db::testing::test_db("functions_not_executable_by_public").await else {
        return;
    };
    // A NULL proacl means the default privileges, which include EXECUTE for PUBLIC.
    let public: Vec<String> = sqlx::query_scalar(
        "SELECT p.oid::regprocedure::text FROM pg_proc p, \
           aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a \
         WHERE p.proowner = 'sn_owner'::regrole AND a.grantee = 0 AND a.privilege_type = 'EXECUTE'",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        public,
        Vec::<String>::new(),
        "functions executable by PUBLIC"
    );
    let owned: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_proc WHERE proowner = 'sn_owner'::regrole")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert!(owned >= 2, "the audit functions exist");

    // The global default of the owner drops PUBLIC for every function created from now on.
    sqlx::query("CREATE FUNCTION probe_later() RETURNS int LANGUAGE sql AS 'SELECT 1'")
        .execute(&db.owner)
        .await
        .unwrap();
    let later: bool =
        sqlx::query_scalar("SELECT has_function_privilege('public', 'probe_later()', 'EXECUTE')")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert!(
        !later,
        "a new function of the owner is not executable by PUBLIC"
    );

    // The application role still calls audit_prune and still appends through the trigger.
    let pruned: i64 = sqlx::query_scalar("SELECT audit_prune(now())")
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(pruned, 0);
    let refused = sqlx::query(
        "INSERT INTO audit_log (id, action, object_type, object_id, detail, prev_hash, hash) \
         VALUES (-1, 'x', 'y', 1, '{}', '\\x00', '\\x00')",
    )
    .execute(&db.app)
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains("is not positive"),
        "the trigger ran: {refused}"
    );
    let app_may: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('sn_app', 'audit_prune(timestamptz)', 'EXECUTE')",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(app_may);
    let app_trigger: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('sn_app', 'audit_log_refuse_future()', 'EXECUTE')",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(
        !app_trigger,
        "the trigger function is called by the trigger, never by the app"
    );
}
