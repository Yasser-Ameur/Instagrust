//! Tests that need the crate's private parts: the hashing gate's counters, the code generator
//! and the age rule with a fixed date.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, FromRef};
use axum::http::{Request, header};
use axum::middleware::from_fn_with_state;
use sha2::{Digest, Sha256};
use sn_core::{Config, IdGen, RateLimiter, RateRule, SignupMode};
use time::{Date, Month};
use tower::ServiceExt;

use crate::{Accounts, age, codes, session_layer};

#[derive(Clone)]
struct State {
    accounts: Accounts,
    limiter: RateLimiter,
}

impl FromRef<State> for Accounts {
    fn from_ref(s: &State) -> Accounts {
        s.accounts.clone()
    }
}

impl FromRef<State> for RateLimiter {
    fn from_ref(s: &State) -> RateLimiter {
        s.limiter.clone()
    }
}

pub(crate) fn open_rules() -> Vec<RateRule> {
    Config::for_tests()
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 1_000_000,
            burst: 100_000,
            ..r
        })
        .collect()
}

fn setup(pool: sqlx::PgPool) -> (Accounts, Router) {
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    setup_with(pool, &cfg)
}

fn setup_with(pool: sqlx::PgPool, cfg: &sn_core::AuthConfig) -> (Accounts, Router) {
    setup_full(pool, cfg, &open_rules(), sn_core::Metrics::new())
}

pub(crate) fn setup_full(
    pool: sqlx::PgPool,
    cfg: &sn_core::AuthConfig,
    rules: &[RateRule],
    metrics: sn_core::Metrics,
) -> (Accounts, Router) {
    let limiter = RateLimiter::new(rules);
    let ids = Arc::new(IdGen::new(1000).unwrap());
    let accounts = Accounts::new(
        pool,
        ids,
        cfg,
        limiter.clone(),
        "http://localhost/m/",
        metrics,
    )
    .unwrap();
    let router = Router::new()
        .nest("/api/v1", crate::router::<State>())
        .layer(from_fn_with_state(accounts.clone(), session_layer))
        .with_state(State {
            accounts: accounts.clone(),
            limiter,
        });
    (accounts, router)
}

pub(crate) fn post(path: &str, body: &serde_json::Value, n: u32) -> Request<Body> {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let [a, b, c, d] = (0x0a00_0000u32 + n).to_be_bytes();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([a, b, c, d], 5000))));
    req
}

async fn signup(router: &Router, username: &str) {
    let body = signup_body(username, None);
    let resp = router
        .clone()
        .oneshot(post("/api/v1/auth/signup/password", &body, 1))
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
}

pub(crate) fn signup_body(username: &str, invite: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "username": username,
        "password": "a long enough password",
        "birth_month": "1990-01",
        "terms_version": 1,
        "invite_code": invite,
        "identity": {
            "identity_key": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            "escrow": "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJ",
            "escrow_salt": "BQUFBQUFBQUFBQUFBQUFBQ==",
        },
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_flood_bounded() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup(db.app.clone());
    signup(&router, "flooded").await;
    let stats = accounts.inner.hasher.stats();
    stats.reset_peaks();

    let start = Arc::new(tokio::sync::Barrier::new(200));
    let mut tasks = Vec::new();
    for n in 0..200u32 {
        let router = router.clone();
        let start = start.clone();
        tasks.push(tokio::spawn(async move {
            let body = serde_json::json!({ "username": "flooded", "password": format!("wrong password {n}") });
            let req = post("/api/v1/auth/login/password", &body, 1000 + n);
            start.wait().await;
            let resp = router.oneshot(req).await.unwrap();
            let retry_after = resp
                .headers()
                .get(header::RETRY_AFTER)
                .map(|v| v.to_str().unwrap().to_owned());
            (resp.status().as_u16(), retry_after)
        }));
    }
    let mut refused = 0;
    let mut checked = 0;
    for task in tasks {
        let (status, retry_after) = task.await.unwrap();
        match status {
            401 => checked += 1,
            429 => {
                refused += 1;
                assert_eq!(retry_after.as_deref(), Some("1"));
            }
            other => panic!("unexpected status {other}"),
        }
    }
    let peak_running = stats.peak_running.load(Ordering::SeqCst);
    let peak_admitted = stats.peak_admitted.load(Ordering::SeqCst);
    eprintln!(
        "login_flood_bounded: {checked} checked, {refused} refused, peak {peak_running} hashing, peak {peak_admitted} admitted"
    );
    assert!(peak_running <= 4, "{peak_running} hashes ran at once");
    assert!(
        peak_admitted <= 20,
        "{peak_admitted} held at once, more than 4 hashing and 16 waiting"
    );
    assert!(refused > 0, "the flood was never refused");
    assert_eq!(checked + refused, 200);
    // Every 429 came from the gate refusing a place at once, never from waiting in it.
    assert_eq!(stats.refused.load(Ordering::SeqCst), refused);
    // Every admitted login was checked against a hash; nothing is left held.
    assert_eq!(stats.verifications.load(Ordering::SeqCst), checked);
    assert_eq!(accounts.inner.hasher.held(), 0);
}

#[tokio::test]
async fn login_unknown_and_known_usernames_take_one_path() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup(db.app.clone());
    signup(&router, "known_one").await;
    let stats = accounts.inner.hasher.stats();
    let before = stats.verifications.load(Ordering::SeqCst);
    let mut statuses = Vec::new();
    for (i, name) in ["known_one", "unknown_one", "x", "KNOWN_ONE"]
        .iter()
        .enumerate()
    {
        let body = serde_json::json!({ "username": name, "password": "not the password" });
        let resp = router
            .clone()
            .oneshot(post(
                "/api/v1/auth/login/password",
                &body,
                50 + u32::try_from(i).unwrap(),
            ))
            .await
            .unwrap();
        statuses.push(resp.status().as_u16());
        // One password verification per login, whether or not the user exists.
        assert_eq!(
            stats.verifications.load(Ordering::SeqCst),
            before + i as u64 + 1,
            "{name}"
        );
    }
    assert_eq!(statuses, vec![401, 401, 401, 401]);
    // The dummy hash has the configured parameters, so its verification costs what a real one does.
    assert!(
        accounts
            .inner
            .hasher
            .dummy_phc()
            .starts_with("$argon2id$v=19$m=19456,t=2,p=1$")
    );
}

#[test]
fn invite_code_format() {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut seen = std::collections::HashSet::new();
    for _ in 0..500 {
        let code = codes::generate(codes::INVITE_LEN).unwrap();
        assert_eq!(code.len(), 16);
        assert!(code.bytes().all(|b| ALPHABET.contains(&b)), "{code}");
        assert!(seen.insert(code.clone()));
        let shown = codes::display(&code);
        let groups: Vec<&str> = shown.split('-').collect();
        assert_eq!(groups.len(), 4, "{shown}");
        assert!(groups.iter().all(|g| g.len() == 4));
        // Stored as SHA-256 of the uppercased characters without separators.
        let expected = Sha256::digest(code.as_bytes()).to_vec();
        assert_eq!(codes::hash(&code), expected);
        let typed = shown.to_lowercase();
        assert_eq!(
            codes::normalize(&typed, codes::INVITE_LEN).as_deref(),
            Some(code.as_str())
        );
        assert_eq!(
            codes::normalize(&format!(" {} ", shown.replace('-', " ")), codes::INVITE_LEN)
                .as_deref(),
            Some(code.as_str())
        );
    }
    // All 32 characters occur, so each carries 5 bits: 80 bits per invite code.
    let used: std::collections::HashSet<u8> = seen.iter().flat_map(|c| c.bytes()).collect();
    assert_eq!(used.len(), 32);
    for bad in [
        "ABCD0123EFGH456",
        "ABCD0123EFGH45678",
        "ABCD0123EFGH456I",
        "ABCD0123EFGH456L",
        "ABCD0123EFGH456O",
        "ABCD0123EFGH456U",
        "ABCD_0123EFGH4567",
        "ÀBCD0123EFGH4567",
    ] {
        assert_eq!(codes::normalize(bad, codes::INVITE_LEN), None, "{bad}");
    }
    let recovery = codes::generate(codes::RECOVERY_LEN).unwrap();
    assert_eq!(recovery.len(), 12);
    assert_eq!(codes::display(&recovery).split('-').count(), 3);
}

fn date(y: i32, m: Month, d: u8) -> Date {
    Date::from_calendar_date(y, m, d).unwrap()
}

#[test]
fn age_rule_at_month_granularity() {
    assert_eq!(
        age::parse_birth_month("2008-02"),
        Some((2008, Month::February))
    );
    for bad in [
        "2008-2", "2008-13", "2008-00", "08-02", "2008/02", " 2008-02", "2008-02 ", "+008-02",
        "2008-0a",
    ] {
        assert_eq!(age::parse_birth_month(bad), None, "{bad}");
    }
    // Born in February 2008 counts as born on 2008-02-29; 16 years later is 2024-02-29.
    assert!(!age::old_enough(
        2008,
        Month::February,
        16,
        date(2024, Month::February, 28)
    ));
    assert!(age::old_enough(
        2008,
        Month::February,
        16,
        date(2024, Month::February, 29)
    ));
    assert!(age::old_enough(
        2008,
        Month::March,
        16,
        date(2024, Month::March, 31)
    ));
    assert!(!age::old_enough(
        2008,
        Month::March,
        16,
        date(2024, Month::March, 30)
    ));
    // A last day that does not exist 16 or 18 years later becomes that month's last day.
    assert!(age::old_enough(
        2008,
        Month::February,
        17,
        date(2025, Month::February, 28)
    ));
    assert_eq!(
        age::adult_from(2008, Month::February),
        date(2026, Month::March, 1)
    );
    assert_eq!(
        age::adult_from(2007, Month::December),
        date(2026, Month::January, 1)
    );
    assert_eq!(
        age::adult_from(2007, Month::June),
        date(2025, Month::July, 1)
    );
    assert!(age::is_minor(
        date(2026, Month::March, 1),
        date(2026, Month::February, 28)
    ));
    assert!(!age::is_minor(
        date(2026, Month::March, 1),
        date(2026, Month::March, 1)
    ));
}

/// Writes `rows` audit rows about other users straight into the table as its owner, then
/// refreshes the statistics, so the planner's choice does not depend on autovacuum timing. The
/// rows need not chain: only the security event count reads them.
async fn seed_audit(owner: &sqlx::PgPool, rows: i64) {
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT g, now() - interval '2 days' + g * interval '1 millisecond', NULL, \
                'auth.password_changed', 'user', 1000000 + g % 5000, '{}', \
                decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, $1) g",
    )
    .bind(rows)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("ANALYZE audit_log")
        .execute(owner)
        .await
        .unwrap();
}

/// Every plan node as (node type, relation, actual loops), and the top node's shared buffers.
fn plan_of(explain: &str) -> (Vec<(String, String, u64)>, u64) {
    fn walk(node: &serde_json::Value, out: &mut Vec<(String, String, u64)>) {
        let text = |k: &str| node[k].as_str().unwrap_or("").to_owned();
        out.push((
            text("Node Type"),
            text("Relation Name"),
            node["Actual Loops"].as_u64().unwrap_or(0),
        ));
        for child in node["Plans"].as_array().into_iter().flatten() {
            walk(child, out);
        }
    }
    let parsed: serde_json::Value = serde_json::from_str(explain).unwrap();
    let plan = &parsed[0]["Plan"];
    let mut nodes = Vec::new();
    walk(plan, &mut nodes);
    let buffers = plan["Shared Hit Blocks"].as_u64().unwrap_or(0)
        + plan["Shared Read Blocks"].as_u64().unwrap_or(0);
    (nodes, buffers)
}

async fn explain_me(
    pool: &sqlx::PgPool,
    user_id: i64,
    since: Option<time::OffsetDateTime>,
) -> String {
    use sqlx::Row;
    let sql = format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
        crate::routes::ME_SQL
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(user_id)
        .bind(since)
        .fetch_one(pool)
        .await
        .unwrap();
    row.try_get_unchecked::<String, _>(0).unwrap()
}

#[tokio::test]
async fn security_event_count_uses_index() {
    let db = sn_db::db_or_skip!();
    let (_, router) = setup(db.app.clone());
    signup(&router, "indexed_one").await;
    seed_audit(&db.owner, 100_000).await;
    let user_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'indexed_one'")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    let since = time::OffsetDateTime::now_utc() - time::Duration::days(30);
    let (nodes, buffers) = plan_of(&explain_me(&db.app, user_id, Some(since)).await);
    eprintln!("security_event_count_uses_index: {buffers} buffers, {nodes:?}");
    assert!(
        !nodes
            .iter()
            .any(|(kind, rel, _)| kind == "Seq Scan" && rel == "audit_log"),
        "{nodes:?}"
    );
    assert!(buffers < 100, "GET /me read {buffers} pages");

    // Without a time to count from, as for a session that has just started, no audit row is read.
    let (nodes, _) = plan_of(&explain_me(&db.app, user_id, None).await);
    assert!(
        nodes
            .iter()
            .filter(|(_, rel, _)| rel == "audit_log")
            .all(|(_, _, loops)| *loops == 0),
        "{nodes:?}"
    );
}

#[test]
fn clock_behind_is_unavailable() {
    use sn_core::{ErrorCode, IdError};
    let err = crate::routes::id_error(IdError::ClockBehind { by_ms: 5 });
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.code.status(), 503);
    assert_eq!(
        crate::routes::id_error(IdError::TimeExhausted).code,
        ErrorCode::Internal
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signup_holds_no_gate_place_during_invite_check() {
    let db = sn_db::db_or_skip!();
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Invite;
    let (accounts, router) = setup_with(db.app.clone(), &cfg);
    let code = "ABCD0123EFGH4567";
    sqlx::query("INSERT INTO invite_codes (code_hash) VALUES ($1)")
        .bind(Sha256::digest(code.as_bytes()).to_vec())
        .execute(&db.owner)
        .await
        .unwrap();
    // The invite table is locked, so the invite query waits as long as the test wants.
    let mut locker = db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE invite_codes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *locker)
        .await
        .unwrap();
    let body = signup_body("invited_one", Some(code));
    let task = tokio::spawn(
        router
            .clone()
            .oneshot(post("/api/v1/auth/signup/password", &body, 1)),
    );
    let mut waiting = false;
    for _ in 0..1000 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted \
             AND pid IN (SELECT pid FROM pg_stat_activity WHERE datname = current_database())",
        )
        .fetch_one(&db.owner)
        .await
        .unwrap();
        if n > 0 {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(waiting, "the invite query never waited");
    let held = accounts.inner.hasher.held();
    locker.commit().await.unwrap();
    let resp = task.await.unwrap().unwrap();
    assert_eq!(
        held, 0,
        "a gate place was held while the invite query waited"
    );
    assert_eq!(resp.status(), 201);
}

#[tokio::test]
async fn gate_metrics_rendered() {
    let mut cfg = Config::for_tests().auth;
    // Small parameters keep the dummy hash fast; the gate holds 1 running and 1 waiting.
    cfg.argon2_m_kib = 64;
    cfg.argon2_t = 1;
    cfg.argon2_max_concurrent = 1;
    cfg.argon2_queue = 1;
    let metrics = sn_core::Metrics::new();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let accounts = Accounts::new(
        pool,
        Arc::new(IdGen::new(1000).unwrap()),
        &cfg,
        RateLimiter::new(&open_rules()),
        "http://localhost/m/",
        metrics.clone(),
    )
    .unwrap();
    let gauge = |name: &str| {
        metrics
            .render()
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")).map(str::to_owned))
            .unwrap_or_else(|| panic!("{name} not rendered"))
    };
    assert_eq!(gauge("sn_auth_hash_running"), "0");
    assert_eq!(gauge("sn_auth_hash_waiting"), "0");
    assert_eq!(gauge("sn_auth_hash_refused_total"), "0");
    // Two admitted requests still looking up their user are neither running nor waiting.
    let first = accounts.inner.hasher.admit().unwrap();
    let second = accounts.inner.hasher.admit().unwrap();
    assert_eq!(gauge("sn_auth_hash_waiting"), "0");
    assert_eq!(gauge("sn_auth_hash_running"), "0");
    assert!(accounts.inner.hasher.admit().is_err());
    assert_eq!(gauge("sn_auth_hash_refused_total"), "1");
    drop(first);
    drop(second);
    assert_eq!(gauge("sn_auth_hash_waiting"), "0");
    assert_eq!(gauge("sn_auth_burst_dropped_total"), "0");
    let rendered = metrics.render();
    assert!(
        rendered.contains("# TYPE sn_auth_hash_running gauge"),
        "{rendered}"
    );
    assert!(
        rendered.contains("# TYPE sn_auth_hash_refused_total counter"),
        "{rendered}"
    );
}

// Failed login burst alert under load, and the hashing gate's gauges. They watch only the
// router, the database and Metrics::render.

/// The rules of these tests: logins by address are unlimited, a username admits one login, so
/// the next one is refused by the username key without hashing.
fn one_login_per_name() -> Vec<RateRule> {
    open_rules()
        .into_iter()
        .map(|r| {
            if r.action == sn_core::RateAction::Login && r.key == sn_core::RateKeyKind::Name {
                RateRule {
                    per_hour: 1,
                    burst: 1,
                    ..r
                }
            } else {
                r
            }
        })
        .collect()
}

/// The value of an unlabelled series in `metrics`, 0 when it is not rendered.
fn metric(metrics: &sn_core::Metrics, name: &str) -> i64 {
    let prefix = format!("{name} ");
    metrics
        .render()
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// Inserts `count` users named `<prefix><n>` straight into the table, so no password is hashed.
async fn bulk_users(owner: &sqlx::PgPool, prefix: &str, first_id: i64, count: i64) {
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         SELECT $1 + g, $2 || g, false, true, DATE '1990-01-01', 3, 3, 1 \
         FROM generate_series(1, $3) g",
    )
    .bind(first_id)
    .bind(prefix)
    .bind(count)
    .execute(owner)
    .await
    .unwrap();
}

/// Spends the one login the rules give `name`, so the next login for it is refused.
fn spend(accounts: &Accounts, name: &str) {
    accounts
        .inner
        .limiter
        .check(
            sn_core::RateAction::Login,
            &sn_core::RateKey::Name(name.to_owned()),
        )
        .unwrap();
}

async fn refused_login(router: &Router, name: &str, n: u32) -> u16 {
    let body = serde_json::json!({ "username": name, "password": "wrong password!" });
    router
        .clone()
        .oneshot(post("/api/v1/auth/login/password", &body, n))
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn burst_rows(owner: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed_burst'")
        .fetch_one(owner)
        .await
        .unwrap()
}

/// Polls every 20 ms until `done` holds or `limit` passes; returns whether it held.
async fn eventually<F, Fut>(limit: Duration, mut done: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        if done().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

async fn chain_intact(owner: &sqlx::PgPool) {
    let status = sn_db::audit::verify_chain(owner).await.unwrap();
    assert!(
        matches!(status, sn_db::audit::ChainStatus::Intact { .. }),
        "{status:?}"
    );
}

pub(crate) fn open_cfg() -> sn_core::AuthConfig {
    let mut cfg = Config::for_tests().auth;
    cfg.signup_mode = SignupMode::Open;
    cfg
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_fifty_users_at_once() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        sn_core::Metrics::new(),
    );
    bulk_users(&db.owner, "fifty_", 7_000_000, 50).await;
    for n in 1..=50 {
        spend(&accounts, &format!("fifty_{n}"));
    }
    let start = Arc::new(tokio::sync::Barrier::new(50));
    let mut tasks = Vec::new();
    for n in 1..=50u32 {
        let (router, start) = (router.clone(), start.clone());
        tasks.push(tokio::spawn(async move {
            start.wait().await;
            refused_login(&router, &format!("fifty_{n}"), n).await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 429);
    }
    let all = eventually(Duration::from_secs(30), || async {
        burst_rows(&db.owner).await >= 50
    })
    .await;
    assert!(all, "{} of 50 users audited", burst_rows(&db.owner).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(burst_rows(&db.owner).await, 50);
    chain_intact(&db.owner).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_victim_not_starved_by_decoys() {
    let db = sn_db::db_or_skip!();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        sn_core::Metrics::new(),
    );
    bulk_users(&db.owner, "decoy_", 7_100_000, 8).await;
    bulk_users(&db.owner, "victim_", 7_200_000, 1).await;
    for n in 1..=8 {
        spend(&accounts, &format!("decoy_{n}"));
    }
    spend(&accounts, "victim_1");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The flood comes from 16 clients of their own: each loop runs on its own thread and
    // runtime, as separate connections would, so it needs no yield and leaves this runtime free.
    let mut flood = Vec::new();
    for t in 0..16u32 {
        let (router, stop) = (router.clone(), stop.clone());
        flood.push(std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let mut i = 0u32;
                while !stop.load(Ordering::SeqCst) {
                    let name = format!("decoy_{}", (i + t) % 8 + 1);
                    assert_eq!(refused_login(&router, &name, 100 + t).await, 429);
                    i += 1;
                }
            });
        }));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let first = std::time::Instant::now();
    let victim: i64 = 7_200_001;
    let mut seen_after = None;
    for _ in 0..30 {
        assert_eq!(refused_login(&router, "victim_1", 900).await, 429);
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed_burst' AND object_id = $1",
        )
        .bind(victim)
        .fetch_one(&db.owner)
        .await
        .unwrap();
        if rows > 0 {
            seen_after = Some(first.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop.store(true, Ordering::SeqCst);
    for thread in flood {
        thread.join().unwrap();
    }
    let seen_after = seen_after.expect("the victim was never audited under the decoy flood");
    eprintln!("burst_victim_not_starved_by_decoys: victim audited after {seen_after:?}");
    assert!(seen_after <= Duration::from_secs(2), "{seen_after:?}");
    chain_intact(&db.owner).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_ten_thousand_users_bounded() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    bulk_users(&db.owner, "many_", 8_000_000, 10_000).await;
    for n in 1..=10_000 {
        spend(&accounts, &format!("many_{n}"));
    }
    // The pending gauge is sampled continuously while the refusals arrive and drain.
    let sampling = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sampler = {
        let (metrics, sampling) = (metrics.clone(), sampling.clone());
        tokio::spawn(async move {
            let mut peak = 0;
            while sampling.load(Ordering::SeqCst) {
                peak = peak.max(metric(&metrics, "sn_auth_burst_pending"));
                tokio::task::yield_now().await;
            }
            peak
        })
    };
    let began = std::time::Instant::now();
    let mut tasks = Vec::new();
    for n in 1..=10_000u32 {
        let router = router.clone();
        tasks.push(tokio::spawn(async move {
            refused_login(&router, &format!("many_{n}"), n).await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 429);
    }
    let answered = began.elapsed();
    let settled = eventually(Duration::from_secs(300), || async {
        let rows = burst_rows(&db.owner).await;
        rows + metric(&metrics, "sn_auth_burst_dropped_total") >= 10_000
            && metric(&metrics, "sn_auth_burst_pending") == 0
    })
    .await;
    sampling.store(false, Ordering::SeqCst);
    let peak = sampler.await.unwrap();
    let rows = burst_rows(&db.owner).await;
    let dropped = metric(&metrics, "sn_auth_burst_dropped_total");
    eprintln!(
        "burst_ten_thousand_users_bounded: 10,000 refusals answered in {answered:?}, \
         {rows} audited, {dropped} dropped, pending peak {peak}, drained in {:?}",
        began.elapsed()
    );
    assert!(settled, "{rows} audited and {dropped} dropped of 10,000");
    assert!(peak <= 4096, "pending reached {peak}");
    assert_eq!(rows + dropped, 10_000);
    assert_eq!(metric(&metrics, "sn_auth_burst_checks_total"), rows);
    chain_intact(&db.owner).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_one_name_many_times_one_check() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    bulk_users(&db.owner, "single_", 7_300_000, 1).await;
    spend(&accounts, "single_1");
    for chunk in 0..20u32 {
        let mut tasks = Vec::new();
        for n in 0..500u32 {
            let router = router.clone();
            tasks.push(tokio::spawn(async move {
                refused_login(&router, "SINGLE_1", chunk * 500 + n).await
            }));
        }
        for task in tasks {
            assert_eq!(task.await.unwrap(), 429);
        }
    }
    let one = eventually(Duration::from_secs(10), || async {
        burst_rows(&db.owner).await >= 1
    })
    .await;
    assert!(one);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(burst_rows(&db.owner).await, 1);
    assert_eq!(metric(&metrics, "sn_auth_burst_checks_total"), 1);
    chain_intact(&db.owner).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_unknown_names_checked_once() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    for n in 1..=5 {
        spend(&accounts, &format!("ghost_{n}"));
    }
    for round in 0..200u32 {
        for n in 1..=5u32 {
            assert_eq!(
                refused_login(&router, &format!("ghost_{n}"), round * 5 + n).await,
                429
            );
        }
    }
    let checked = eventually(Duration::from_secs(10), || async {
        metric(&metrics, "sn_auth_burst_checks_total") >= 5
    })
    .await;
    assert!(
        checked,
        "{} checks",
        metric(&metrics, "sn_auth_burst_checks_total")
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(metric(&metrics, "sn_auth_burst_checks_total"), 5);
    assert_eq!(burst_rows(&db.owner).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_gauges_bounded_under_flood() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (_, router) = setup_full(db.app.clone(), &open_cfg(), &open_rules(), metrics.clone());
    signup(&router, "gauged").await;
    let cfg = open_cfg();
    let sampling = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sampler = {
        let (metrics, sampling) = (metrics.clone(), sampling.clone());
        tokio::spawn(async move {
            let (mut running, mut waiting, mut samples) = (0, 0, 0u64);
            while sampling.load(Ordering::SeqCst) {
                running = running.max(metric(&metrics, "sn_auth_hash_running"));
                waiting = waiting.max(metric(&metrics, "sn_auth_hash_waiting"));
                samples += 1;
                tokio::task::yield_now().await;
            }
            (running, waiting, samples)
        })
    };
    let start = Arc::new(tokio::sync::Barrier::new(300));
    let mut tasks = Vec::new();
    for n in 0..300u32 {
        let (router, start) = (router.clone(), start.clone());
        tasks.push(tokio::spawn(async move {
            let body =
                serde_json::json!({ "username": "gauged", "password": format!("wrong {n}") });
            let req = post("/api/v1/auth/login/password", &body, 2000 + n);
            start.wait().await;
            router.oneshot(req).await.unwrap().status().as_u16()
        }));
    }
    for task in tasks {
        assert!(matches!(task.await.unwrap(), 401 | 429));
    }
    sampling.store(false, Ordering::SeqCst);
    let (running, waiting, samples) = sampler.await.unwrap();
    eprintln!(
        "gate_gauges_bounded_under_flood: {samples} samples, peak running {running}, peak waiting {waiting}"
    );
    assert!(
        running <= i64::try_from(cfg.argon2_max_concurrent).unwrap(),
        "running {running}"
    );
    assert!(
        waiting <= i64::try_from(cfg.argon2_queue).unwrap(),
        "waiting {waiting}"
    );
    assert_eq!(metric(&metrics, "sn_auth_hash_running"), 0);
    assert_eq!(metric(&metrics, "sn_auth_hash_waiting"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_again_after_the_hour() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (accounts, router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    bulk_users(&db.owner, "hourly_", 7_400_000, 1).await;
    spend(&accounts, "hourly_1");
    assert_eq!(refused_login(&router, "hourly_1", 1).await, 429);
    assert!(
        eventually(Duration::from_secs(10), || async {
            burst_rows(&db.owner).await == 1
        })
        .await
    );
    // The hour passes: the row moves back and the cache of checked names is forgotten.
    sqlx::query("UPDATE audit_log SET at = at - interval '61 minutes' WHERE action = 'auth.login_failed_burst'")
        .execute(&db.owner)
        .await
        .unwrap();
    accounts.inner.burst.forget_recent();
    assert_eq!(refused_login(&router, "hourly_1", 2).await, 429);
    assert!(
        eventually(Duration::from_secs(10), || async {
            burst_rows(&db.owner).await == 2
        })
        .await
    );
    assert_eq!(metric(&metrics, "sn_auth_burst_checks_total"), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_checks_retry_after_a_failure() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    // Two services on one database with their own id nodes, as the server and the command line
    // are: an append can find the other node's row ahead of its own id and fail at once inside
    // the burst check's transaction. Every user must still get a row.
    let (first, first_router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    let limiter = RateLimiter::new(&one_login_per_name());
    let second = Accounts::new(
        db.app.clone(),
        Arc::new(IdGen::new(1001).unwrap()),
        &open_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        // The same registry, so a failure in either service counts.
        metrics.clone(),
    )
    .unwrap();
    let second_router = Router::new()
        .nest("/api/v1", crate::router::<State>())
        .layer(from_fn_with_state(second.clone(), session_layer))
        .with_state(State {
            accounts: second.clone(),
            limiter,
        });
    // A fault the first check of one user cannot pass: the trigger refuses that user's first
    // burst row once, so only a retry writes it. A sequence counts the tries, because a rollback
    // does not undo it.
    sqlx::query("CREATE SEQUENCE burst_fault")
        .execute(&db.owner)
        .await
        .unwrap();
    sqlx::query(
        "CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.action = 'auth.login_failed_burst' AND NEW.object_id = 7500001 \
            AND nextval('burst_fault') = 1 THEN \
           RAISE EXCEPTION 'refused once by the test'; \
         END IF; RETURN NEW; END $$",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER refuse_once BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION refuse_once()")
        .execute(&db.owner)
        .await
        .unwrap();
    bulk_users(&db.owner, "retry_", 7_500_000, 50).await;
    for n in 1..=50 {
        let name = format!("retry_{n}");
        spend(&first, &name);
        spend(&second, &name);
    }
    let mut tasks = Vec::new();
    for n in 1..=50u32 {
        for k in 0..30u32 {
            let router = if n % 2 == 0 {
                first_router.clone()
            } else {
                second_router.clone()
            };
            tasks.push(tokio::spawn(async move {
                refused_login(&router, &format!("retry_{n}"), n * 100 + k).await
            }));
        }
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 429);
    }
    let all = eventually(Duration::from_secs(30), || async {
        burst_rows(&db.owner).await >= 50
    })
    .await;
    let distinct: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT object_id) FROM audit_log WHERE action = 'auth.login_failed_burst'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(all, "{distinct} of 50 users audited");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(burst_rows(&db.owner).await, 50);
    assert!(metric(&metrics, "sn_auth_burst_check_failed_total") >= 1);
    chain_intact(&db.owner).await;
}

/// 50 users each refused 30 times at once, `BURST_ROUNDS` times (300 by default), through two
/// services with their own id nodes on one database: every round must audit all 50. Run with:
/// `cargo test -p sn-accounts --lib burst_fifty_users_many_rounds -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a stress run of several minutes, run with --ignored"]
async fn burst_fifty_users_many_rounds() {
    let db = sn_db::db_or_skip!();
    let metrics = sn_core::Metrics::new();
    let (first, first_router) = setup_full(
        db.app.clone(),
        &open_cfg(),
        &one_login_per_name(),
        metrics.clone(),
    );
    let limiter = RateLimiter::new(&one_login_per_name());
    let second = Accounts::new(
        db.app.clone(),
        Arc::new(IdGen::new(1001).unwrap()),
        &open_cfg(),
        limiter.clone(),
        "http://localhost/m/",
        metrics.clone(),
    )
    .unwrap();
    let second_router = Router::new()
        .nest("/api/v1", crate::router::<State>())
        .layer(from_fn_with_state(second.clone(), session_layer))
        .with_state(State {
            accounts: second.clone(),
            limiter,
        });
    let rounds: i64 = std::env::var("BURST_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mut misses = 0;
    for round in 0..rounds {
        let prefix = format!("round{round}_");
        let first_id = 20_000_000 + round * 100;
        bulk_users(&db.owner, &prefix, first_id, 50).await;
        for n in 1..=50 {
            spend(&first, &format!("{prefix}{n}"));
            spend(&second, &format!("{prefix}{n}"));
        }
        let mut tasks = Vec::new();
        for n in 1..=50u32 {
            for k in 0..30u32 {
                let router = if (n + k) % 2 == 0 {
                    first_router.clone()
                } else {
                    second_router.clone()
                };
                let name = format!("{prefix}{n}");
                tasks.push(tokio::spawn(async move {
                    refused_login(&router, &name, n * 100 + k).await
                }));
            }
        }
        for task in tasks {
            assert_eq!(task.await.unwrap(), 429);
        }
        let audited = || async {
            let users: i64 = sqlx::query_scalar(
                "SELECT count(DISTINCT object_id) FROM audit_log \
                 WHERE action = 'auth.login_failed_burst' AND object_id > $1 AND object_id <= $1 + 50",
            )
            .bind(first_id)
            .fetch_one(&db.owner)
            .await
            .unwrap();
            users
        };
        if !eventually(Duration::from_secs(20), || async { audited().await >= 50 }).await {
            misses += 1;
            eprintln!("round {round}: {} of 50 audited", audited().await);
        }
    }
    eprintln!(
        "burst_fifty_users_many_rounds: {misses} misses in {rounds} rounds, {} failed checks retried",
        metric(&metrics, "sn_auth_burst_check_failed_total")
    );
    assert_eq!(misses, 0);
    chain_intact(&db.owner).await;
}

#[tokio::test]
async fn me_count_saturates_with_bounded_reads() {
    let db = sn_db::db_or_skip!();
    let (_, router) = setup(db.app.clone());
    signup(&router, "unseen_1").await;
    let user: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'unseen_1'")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    // 100,000 security events about the user, none seen yet.
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor_id, action, object_type, object_id, detail, prev_hash, hash) \
         SELECT 50000000 + g, now() - interval '1 day' + g * interval '1 millisecond', NULL, \
                'auth.password_changed', 'user', $1, '{}', decode('00', 'hex'), decode('00', 'hex') \
         FROM generate_series(1, 100000) g",
    )
    .bind(user)
    .execute(&db.owner)
    .await
    .unwrap();
    seed_audit(&db.owner, 100_000).await;
    let since = time::OffsetDateTime::now_utc() - time::Duration::days(2);
    let since_text = since
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    use sqlx::Row;
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let mut conn = db.app.acquire().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
            .execute(&mut *conn)
            .await
            .unwrap();
        let name = format!("me_{}", mode.len());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "PREPARE {name} AS {}",
            crate::routes::ME_SQL
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        let args = format!("{user}, '{since_text}'::timestamptz");
        let count: i64 = sqlx::query(sqlx::AssertSqlSafe(format!("EXECUTE {name}({args})")))
            .fetch_one(&mut *conn)
            .await
            .unwrap()
            .try_get(13)
            .unwrap();
        // The count saturates at 100: the banner needs no more.
        assert_eq!(count, 100, "{mode}");
        let explain: String = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE {name}({args})"
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        .try_get_unchecked::<String, _>(0)
        .unwrap();
        let (nodes, buffers) = plan_of(&explain);
        eprintln!("me_count_saturates_with_bounded_reads, {mode}: {buffers} buffers, {nodes:?}");
        assert!(
            !nodes.iter().any(|(kind, rel, _)| rel == "audit_log"
                && (kind.starts_with("Bitmap") || kind == "Seq Scan")),
            "{mode}: {nodes:?}"
        );
        assert!(buffers < 50, "{mode}: {buffers} buffers");
    }
}
