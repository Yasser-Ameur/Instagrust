#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! `rate_limits` (THREAT-MODEL section 9): every action of DESIGN 4.12 limits at
//! its numbers and sets Retry-After. The table below is written out from the design, so the
//! example configuration, the limiter and the mounted routes are each checked against the design
//! and not against each other.
//!
//! Two layers. The limiter layer drives `RateLimiter` from the example configuration with an
//! injected clock, for all 30 configured rows. The route layer sends real requests through the
//! mounted router with the production numbers, for every action that has a mounted route: the
//! first `burst` requests are not refused for the rate, the next one is 429 `rate_limited` with
//! the Retry-After of the design.
//!
//! Not reachable through a route, and so checked in the limiter layer only: `passkey_login` by
//! user, `passkey_finish` and `passkey_finish_ceiling` (each is spent only after a passkey
//! assertion verified or failed verification, which needs a registered authenticator).
//! `export` is also sent through the router, by `export_is_refused_past_its_burst_with_retry_after`.

mod common;
mod hard;

use std::time::{Duration, Instant};

use common::*;
use hard::*;
use serde_json::{Value, json};
use sn_core::{ErrorCode, Id, RateAction as A, RateKey, RateKeyKind as K, RateLimiter};

/// DESIGN 4.12 as written there: (action, key, rate per hour, burst).
const TABLE: [(A, K, u32, u32); 30] = [
    (A::Signup, K::Ip, 5, 2),
    (A::Login, K::Ip, 30, 10),
    (A::Login, K::Name, 10, 5),
    (A::PasskeyLogin, K::Ip, 120, 30),
    (A::PasskeyLogin, K::User, 30, 10),
    (A::PasskeyFinish, K::Ip, 240, 60),
    (A::PasskeyFinishCeiling, K::Ip, 36_000, 600),
    (A::Recover, K::Ip, 10, 3),
    (A::Recover, K::Name, 5, 2),
    (A::StepUp, K::User, 10, 5),
    (A::Post, K::User, 10, 10),
    (A::Comment, K::User, 60, 20),
    (A::Like, K::User, 300, 60),
    (A::Follow, K::User, 100, 30),
    (A::FollowNewUser, K::User, 50, 15),
    (A::Report, K::User, 30, 10),
    (A::Notice, K::Ip, 20, 5),
    (A::Upload, K::User, 60, 20),
    (A::ChatSend, K::User, 1200, 120),
    (A::ConversationCreate, K::User, 30, 10),
    (A::KeyPackageClaim, K::User, 120, 30),
    (A::KeyPackageClaim, K::Pair, 1, 5),
    (A::Search, K::User, 600, 60),
    (A::Feed, K::User, 3600, 120),
    (A::Export, K::User, 1, 1),
    (A::GraphRead, K::User, 600, 120),
    (A::PostDelete, K::User, 60, 20),
    (A::Device, K::User, 10, 10),
    (A::Block, K::User, 200, 60),
    (A::Note, K::User, 10, 10),
];

fn example_config() -> sn_core::Config {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/config.example.toml");
    sn_core::Config::load(&path).unwrap()
}

fn key_for(kind: K, n: i64) -> RateKey {
    match kind {
        K::User => RateKey::User(Id::from_i64(n)),
        K::Ip => RateKey::Ip(std::net::IpAddr::from([
            203,
            0,
            113,
            u8::try_from(n % 250).unwrap(),
        ])),
        K::Name => RateKey::Name(format!("name{n}")),
        K::Pair => RateKey::Pair(Id::from_i64(n), Id::from_i64(n + 1_000)),
    }
}

/// The wait the design gives a refused request: the emission interval, in whole seconds, rounded
/// up.
fn retry_after(per_hour: u32) -> u32 {
    3600u32.div_ceil(per_hour)
}

#[test]
fn the_example_configuration_holds_the_design_table() {
    let cfg = example_config();
    assert_eq!(cfg.limits.len(), TABLE.len(), "one rule for each row");
    for (action, key, per_hour, burst) in TABLE {
        let rule = cfg
            .limits
            .iter()
            .find(|r| r.action == action && r.key == key)
            .unwrap_or_else(|| panic!("no rule for {action:?} by {key:?}"));
        assert_eq!(
            (rule.per_hour, rule.burst),
            (per_hour, burst),
            "{action:?} by {key:?}"
        );
    }
}

/// Every configured row admits exactly `burst` at once, refuses the next with the design's
/// Retry-After, admits one more after one emission interval, and holds `min(burst, rate)` after
/// an hour: the rate and the burst are each load bearing.
#[test]
fn every_action_limits_at_its_numbers() {
    let cfg = example_config();
    let limiter = RateLimiter::new(&cfg.limits);
    let t0 = Instant::now();
    for (n, (action, kind, per_hour, burst)) in TABLE.into_iter().enumerate() {
        let key = key_for(kind, i64::try_from(n).unwrap() + 1);
        for spent in 0..burst {
            limiter
                .check_at(action, &key, t0)
                .unwrap_or_else(|e| panic!("{action:?} request {spent} of {burst}: {e}"));
        }
        let err = limiter.check_at(action, &key, t0).unwrap_err();
        assert_eq!(err.code, ErrorCode::RateLimited, "{action:?} by {kind:?}");
        assert_eq!(
            err.retry_after_s,
            Some(retry_after(per_hour)),
            "{action:?} by {kind:?}"
        );
        // One emission interval later, exactly one more request passes.
        let interval = Duration::from_secs(3600) / per_hour;
        let later = t0 + interval + Duration::from_nanos(1);
        assert!(
            limiter.check_at(action, &key, later).is_ok(),
            "{action:?} by {kind:?} admits nothing after one interval"
        );
        assert!(
            limiter.check_at(action, &key, later).is_err(),
            "{action:?} by {kind:?} admits two after one interval"
        );
        // An hour later the budget is the rate, capped at the burst.
        let hour = t0 + Duration::from_secs(3600) + interval + Duration::from_nanos(1);
        let again = per_hour.min(burst);
        for i in 0..again {
            assert!(
                limiter.check_at(action, &key, hour).is_ok(),
                "{action:?} by {kind:?}: request {i} of {again} an hour later"
            );
        }
        assert!(
            limiter.check_at(action, &key, hour).is_err(),
            "{action:?} by {kind:?} admits more than min(rate, burst) an hour later"
        );
    }
}

/// A rule's budget belongs to its key: another user, address or name is not slowed by it.
#[test]
fn a_budget_is_per_key() {
    let cfg = example_config();
    let limiter = RateLimiter::new(&cfg.limits);
    let t0 = Instant::now();
    for (n, (action, kind, _, burst)) in TABLE.into_iter().enumerate() {
        let n = i64::try_from(n).unwrap() + 1;
        let (a, b) = (key_for(kind, n), key_for(kind, n + 100));
        for _ in 0..burst {
            limiter.check_at(action, &a, t0).unwrap();
        }
        assert!(limiter.check_at(action, &a, t0).is_err(), "{action:?}");
        assert!(
            limiter.check_at(action, &b, t0).is_ok(),
            "{action:?} by {kind:?}: a second key shares the first's budget"
        );
    }
}

// The route layer.

/// How a probe signs in.
#[derive(Clone, Copy)]
enum Who {
    /// No session.
    Nobody,
    /// A user created a moment ago (the `follow_new_user` rule applies to follows).
    Fresh,
    /// A user whose account is older than 24 hours.
    Aged,
}

/// Where a probe's requests come from.
#[derive(Clone, Copy)]
enum Addr {
    /// One address for all of them.
    One,
    /// A new address for each, so only a key that is not the address can run out.
    Each,
}

struct Probe {
    action: &'static str,
    who: Who,
    from: Addr,
    per_hour: u32,
    burst: u32,
    /// The request number `i` (from 0): method, path, body.
    make: fn(i: u32) -> (&'static str, String, Option<Value>),
    /// The status the first requests may answer, besides anything but 429; None for any.
    first: Option<&'static [u16]>,
}

fn p(
    action: &'static str,
    who: Who,
    from: Addr,
    (per_hour, burst): (u32, u32),
    make: fn(u32) -> (&'static str, String, Option<Value>),
) -> Probe {
    Probe {
        action,
        who,
        from,
        per_hour,
        burst,
        make,
        first: None,
    }
}

fn signup_request(i: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/signup/password".to_owned(),
        Some(signup_body(&format!("flood_{i}"))),
    )
}

fn login_unknown(i: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/login/password".to_owned(),
        Some(json!({"username": format!("nobody_{i}"), "password": PASSWORD})),
    )
}

fn login_one_name(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/login/password".to_owned(),
        Some(json!({"username": "one_name", "password": PASSWORD})),
    )
}

fn passkey_start(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/login/passkey/start".to_owned(),
        Some(json!({})),
    )
}

fn recover_unknown(i: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/recover".to_owned(),
        Some(json!({
            "username": format!("nobody_{i}"),
            "recovery_code": "ABCD-EFGH-JKMN",
            "new_password": "a new password of twelve",
        })),
    )
}

fn recover_one_name(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/auth/recover".to_owned(),
        Some(json!({
            "username": "one_name",
            "recovery_code": "ABCD-EFGH-JKMN",
            "new_password": "a new password of twelve",
        })),
    )
}

fn step_up(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/me/recovery-codes".to_owned(),
        Some(json!({"password": "not the password at all"})),
    )
}

fn create_post(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/posts".to_owned(),
        Some(json!({"kind": "photo", "caption": "", "media_ids": ["1"]})),
    )
}

fn comment(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/posts/1/comments".to_owned(),
        Some(json!({"body": "hi", "request_id": null})),
    )
}

fn like(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "PUT",
        "/api/v1/posts/1/like".to_owned(),
        Some(json!({"request_id": null})),
    )
}

fn follow(_: u32) -> (&'static str, String, Option<Value>) {
    ("PUT", "/api/v1/users/1/follow".to_owned(), Some(json!({})))
}

fn report(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/reports".to_owned(),
        Some(json!({
            "target_type": "post", "target_id": "1",
            "category": "terms_spam", "explanation": "spam",
        })),
    )
}

fn notice(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/notices".to_owned(),
        Some(json!({
            "target_url": "https://elsewhere.example/a",
            "category": "terms_spam",
            "explanation": "This is spam.",
            "good_faith": true,
        })),
    )
}

fn upload(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/uploads".to_owned(),
        Some(json!({"purpose": "post_image", "byte_size": 1000, "content_type": "image/jpeg"})),
    )
}

fn chat_send(i: u32) -> (&'static str, String, Option<Value>) {
    // A PrivateMessage frame: version 1, wire format 2, group id, epoch, application content.
    let mut mls = vec![0, 1, 0, 2, 16];
    mls.extend_from_slice(&[0xAB; 16]);
    mls.extend_from_slice(&1u64.to_be_bytes());
    mls.push(1);
    mls.push(0);
    mls.push(24);
    mls.extend_from_slice(&[7; 24]);
    mls.push(4);
    mls.extend_from_slice(&[9; 4]);
    (
        "POST",
        "/api/v1/conversations/1/messages".to_owned(),
        Some(json!({
            "device_id": "1",
            "client_msg_id": format!("{:032x}", u64::from(i) + 1),
            "mls_message": b64(&mls),
        })),
    )
}

fn conversation_create(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/conversations".to_owned(),
        Some(json!({
            "device_id": "1", "member_user_ids": ["2"],
            "group_id": b64(&[5u8; 16]), "is_direct": true,
        })),
    )
}

fn claim_distinct_targets(i: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        format!("/api/v1/users/{}/key-packages/claim", 1000 + i),
        Some(json!({})),
    )
}

fn claim_one_target(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/users/4242/key-packages/claim".to_owned(),
        Some(json!({})),
    )
}

fn search(_: u32) -> (&'static str, String, Option<Value>) {
    ("GET", "/api/v1/search/users?q=a".to_owned(), None)
}

fn feed(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "GET",
        "/api/v1/feed/home?mode=chronological".to_owned(),
        None,
    )
}

fn graph_read(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "GET",
        "/api/v1/users/by-username/nobody_here".to_owned(),
        None,
    )
}

fn post_delete(_: u32) -> (&'static str, String, Option<Value>) {
    ("DELETE", "/api/v1/posts/1".to_owned(), None)
}

fn device_revoke(_: u32) -> (&'static str, String, Option<Value>) {
    ("DELETE", "/api/v1/me/devices/1".to_owned(), None)
}

fn block(_: u32) -> (&'static str, String, Option<Value>) {
    ("PUT", "/api/v1/me/blocks/1".to_owned(), Some(json!({})))
}

fn note(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "PUT",
        "/api/v1/me/note".to_owned(),
        Some(json!({"text": "hello"})),
    )
}

fn event_views(_: u32) -> (&'static str, String, Option<Value>) {
    (
        "POST",
        "/api/v1/events/views".to_owned(),
        Some(json!({"items": []})),
    )
}

fn probes() -> Vec<Probe> {
    use Addr::{Each, One};
    use Who::{Aged, Fresh, Nobody};
    vec![
        p("signup by address", Nobody, One, (5, 2), signup_request),
        p("login by address", Nobody, One, (30, 10), login_unknown),
        p("login by username", Nobody, Each, (10, 5), login_one_name),
        p(
            "passkey_login by address",
            Nobody,
            One,
            (120, 30),
            passkey_start,
        ),
        p("recover by address", Nobody, One, (10, 3), recover_unknown),
        p(
            "recover by username",
            Nobody,
            Each,
            (5, 2),
            recover_one_name,
        ),
        // One session spends two tries at once; the account behind it holds five (sn-accounts).
        p("step_up", Fresh, One, (10, 2), step_up),
        p("post", Fresh, One, (10, 10), create_post),
        p("comment", Fresh, One, (60, 20), comment),
        p("like", Fresh, One, (300, 60), like),
        p("follow", Aged, One, (100, 30), follow),
        p("follow_new_user", Fresh, One, (50, 15), follow),
        p("report", Fresh, One, (30, 10), report),
        p("notice by address", Nobody, One, (20, 5), notice),
        p("upload", Fresh, One, (60, 20), upload),
        p("chat_send", Fresh, One, (1200, 120), chat_send),
        p(
            "conversation_create",
            Fresh,
            One,
            (30, 10),
            conversation_create,
        ),
        p(
            "key_package_claim by user",
            Fresh,
            One,
            (120, 30),
            claim_distinct_targets,
        ),
        p(
            "key_package_claim by pair",
            Fresh,
            One,
            (1, 5),
            claim_one_target,
        ),
        p("search", Fresh, One, (600, 60), search),
        p("feed", Fresh, One, (3600, 120), feed),
        p("graph_read", Fresh, One, (600, 120), graph_read),
        p("post_delete", Fresh, One, (60, 20), post_delete),
        p("device", Fresh, One, (10, 10), device_revoke),
        p("block", Fresh, One, (200, 60), block),
        p("note", Fresh, One, (10, 10), note),
        p(
            "event_views by session",
            Fresh,
            One,
            (1800, 30),
            event_views,
        ),
    ]
}

/// The application with the production rate table.
async fn production_env(label: &str) -> Option<Env> {
    let limits = example_config().limits;
    Env::with(label, |cfg| cfg.limits = limits).await
}

/// Runs one probe: `burst` requests that the rate does not refuse, then one it does.
async fn run_probe(env: &Env, probe: &Probe, n: u32) -> Result<(), String> {
    let app = env.app();
    let name = format!("probe_{n}");
    let sid = match probe.who {
        Who::Nobody => None,
        Who::Fresh | Who::Aged => {
            let sid = person(app, &name).await.sid;
            if matches!(probe.who, Who::Aged) {
                let id = env
                    .scalar(&format!("SELECT id FROM users WHERE username = '{name}'"))
                    .await;
                env.exec(&format!(
                    "UPDATE users SET created_at = now() - interval '3 days' WHERE id = {id}"
                ))
                .await;
            }
            Some(sid)
        }
    };
    let addr = |i: u32| match probe.from {
        Addr::One => peer(0x0100_0000 + n),
        Addr::Each => peer(0x0200_0000 + n * 1000 + i),
    };
    let started = Instant::now();
    for i in 0..probe.burst {
        let (method, path, body) = (probe.make)(i);
        let resp = send(app, addr(i), method, &path, sid.as_deref(), body).await;
        if resp.status == 429 {
            return Err(format!(
                "{}: request {} of {} was refused: {}",
                probe.action,
                i + 1,
                probe.burst,
                resp.text()
            ));
        }
        if let Some(allowed) = probe.first
            && !allowed.contains(&resp.status)
        {
            return Err(format!(
                "{}: request {} answered {}: {}",
                probe.action,
                i + 1,
                resp.status,
                resp.text()
            ));
        }
    }
    let (method, path, body) = (probe.make)(probe.burst);
    let resp = send(app, addr(probe.burst), method, &path, sid.as_deref(), body).await;
    let spent = started.elapsed().as_secs_f64();
    if resp.status != 429 || resp.code() != "rate_limited" {
        return Err(format!(
            "{}: request {} answered {} {}, not 429 rate_limited",
            probe.action,
            probe.burst + 1,
            resp.status,
            resp.text()
        ));
    }
    let want = f64::from(retry_after(probe.per_hour));
    let got: f64 = resp
        .header("retry-after")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{}: a 429 without Retry-After", probe.action))?;
    // The wait shrinks by the time the requests took, and is never longer than the interval.
    if got > want || got < (want - spent.ceil()).max(1.0) {
        return Err(format!(
            "{}: Retry-After {got}, the design says {want} (the run took {spent:.1} s)",
            probe.action
        ));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_routed_action_is_refused_past_its_burst_with_retry_after() {
    let Some(env) = production_env("rate_routes").await else {
        return;
    };
    let mut wrong = Vec::new();
    for (n, probe) in probes().iter().enumerate() {
        if let Err(e) = run_probe(&env, probe, u32::try_from(n).unwrap()).await {
            wrong.push(e);
        }
    }
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `key_package_claim` by pair is the caller and the target: another caller's first claim of
/// the same target passes, and so does the same caller's claim of another target.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_claim_pair_budget_is_the_caller_and_the_target() {
    let Some(env) = production_env("rate_pair").await else {
        return;
    };
    let app = env.app();
    let (a, b) = (
        person(app, "claimer_a").await.sid,
        person(app, "claimer_b").await.sid,
    );
    let claim = |sid: String, target: i64| async move {
        call(
            app,
            "POST",
            &format!("/api/v1/users/{target}/key-packages/claim"),
            Some(&sid),
            Some(json!({})),
        )
        .await
    };
    for _ in 0..5 {
        assert_ne!(claim(a.clone(), 4242).await.status, 429);
    }
    assert_eq!(claim(a.clone(), 4242).await.status, 429, "the sixth claim");
    assert_ne!(claim(b.clone(), 4242).await.status, 429, "another caller");
    assert_ne!(claim(a.clone(), 4243).await.status, 429, "another target");
    env.finish().await;
}

/// `notice_ceiling`: 30 notices at once from any number of addresses, then 60 an hour, together.
/// Each address is far under its own `notice` budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_notice_ceiling_holds_for_all_senders_together() {
    let Some(env) = production_env("rate_ceiling").await else {
        return;
    };
    let app = env.app();
    for i in 0..30 {
        let (method, path, body) = notice(i);
        let resp = send(app, peer(0x0300_0000 + i), method, &path, None, body).await;
        assert_eq!(resp.status, 201, "notice {} of 30: {}", i + 1, resp.text());
    }
    let (method, path, body) = notice(30);
    let resp = send(app, peer(0x0300_0000 + 30), method, &path, None, body).await;
    assert_eq!(
        (resp.status, resp.code().as_str()),
        (429, "rate_limited"),
        "{}",
        resp.text()
    );
    let wait: u32 = resp.header("retry-after").unwrap().parse().unwrap();
    assert!(
        (59..=60).contains(&wait),
        "Retry-After {wait}, the design says 60"
    );
    env.finish().await;
}

/// The `follow` rule counts a follow of a user older than a day, `follow_new_user` the first
/// day: a new user is stopped at 15 where an older one is stopped at 30.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_user_follows_at_the_new_user_rate() {
    let Some(env) = production_env("rate_new_user").await else {
        return;
    };
    let app = env.app();
    let newcomer = person(app, "newcomer").await.sid;
    for i in 0..15 {
        let resp = call(
            app,
            "PUT",
            "/api/v1/users/1/follow",
            Some(&newcomer),
            Some(json!({})),
        )
        .await;
        assert_ne!(resp.status, 429, "follow {} of 15", i + 1);
    }
    let resp = call(
        app,
        "PUT",
        "/api/v1/users/1/follow",
        Some(&newcomer),
        Some(json!({})),
    )
    .await;
    assert_eq!(resp.status, 429, "the 16th follow of a new user");
    env.finish().await;
}

/// `export` (one an hour, burst 1) through the mounted route. The day rule of DESIGN 4.4.3
/// answers 409 before the rate rule is spent (DECISIONS Revision 60, P6), so the same user's
/// second request meets the rate only once the first export's row is gone, as it is after the
/// 7 days of its retention.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_is_refused_past_its_burst_with_retry_after() {
    let Some(env) = production_env("rate_export").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "exporter").await;
    let ask = || async {
        call(
            app,
            "POST",
            "/api/v1/me/export",
            Some(&ana.sid),
            Some(json!({})),
        )
        .await
    };
    let first = ask().await;
    assert_eq!(first.status, 202, "{}", first.text());
    let day = ask().await;
    assert_eq!(day.status, 409, "the day rule comes first: {}", day.text());
    env.exec(&format!("DELETE FROM exports WHERE user_id = {}", ana.id))
        .await;
    let limited = ask().await;
    assert_eq!(limited.status, 429, "{}", limited.text());
    assert_eq!(limited.code(), "rate_limited");
    let wait: u32 = limited.header("retry-after").unwrap().parse().unwrap();
    assert!(
        (3500..=retry_after(1)).contains(&wait),
        "Retry-After {wait}, the design says {}",
        retry_after(1)
    );
    // Another user has a budget of their own.
    let bob = person(app, "exporter2").await;
    let other = call(
        app,
        "POST",
        "/api/v1/me/export",
        Some(&bob.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(other.status, 202, "{}", other.text());
    env.finish().await;
}

/// DECISIONS Revision 66 (L5) promises that a person whose export a deletion request refused or
/// released asks for a new one at once after the restore. The export rule spent by the request
/// and the day rule that counts the released row must not stand in the way, and a refusal for
/// anyone else stays what it was (`export_is_refused_past_its_burst_with_retry_after`).
async fn delete_and_restore(env: &Env, name: &str) -> String {
    let app = env.app();
    let sid = login(app, name).await;
    let r = call(
        app,
        "DELETE",
        "/api/v1/me",
        Some(&sid),
        Some(json!({"confirm_username": name, "password": PASSWORD})),
    )
    .await;
    assert_eq!(r.status, 202, "{}", r.text());
    let sid = login(app, name).await;
    let r = call(
        app,
        "POST",
        "/api/v1/me/restore",
        Some(&sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text());
    sid
}

async fn ask_export(env: &Env, sid: &str) -> Resp {
    call(
        env.app(),
        "POST",
        "/api/v1/me/export",
        Some(sid),
        Some(json!({})),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_export_refused_by_a_deletion_request_does_not_block_the_next_one_after_a_restore() {
    let Some(env) = production_env("rate_export_refused").await else {
        return;
    };
    let ana = person(env.app(), "refused").await;
    let first = ask_export(&env, &ana.sid).await;
    assert_eq!(first.status, 202, "{}", first.text());
    // What a build refused for the deletion leaves: its row is gone, the request's token is spent.
    env.exec(&format!("DELETE FROM exports WHERE user_id = {}", ana.id))
        .await;
    let sid = delete_and_restore(&env, "refused").await;
    let again = ask_export(&env, &sid).await;
    assert_eq!(again.status, 202, "{}", again.text());
    // The rule holds for the same person afterwards: the day rule answers the next one.
    let third = ask_export(&env, &sid).await;
    assert_eq!(third.status, 409, "{}", third.text());
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ready_export_released_by_a_deletion_request_does_not_block_the_next_one_after_a_restore()
{
    let Some(env) = production_env("rate_export_released").await else {
        return;
    };
    let app = env.app();
    let ana = person(app, "released").await;
    let first = ask_export(&env, &ana.sid).await;
    assert_eq!(first.status, 202, "{}", first.text());
    let id = first.json()["export_id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/me/export/{id}");
    let mut ready = false;
    for _ in 0..300 {
        let r = call(app, "GET", &path, Some(&ana.sid), None).await;
        if r.json()["state"] == "ready" {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the export was not built in 30 s");
    let sid = delete_and_restore(&env, "released").await;
    let again = ask_export(&env, &sid).await;
    assert_eq!(again.status, 202, "{}", again.text());
    // A person who never asked for a deletion keeps the day rule after another's restore.
    let cara = person(app, "bystander").await;
    assert_eq!(ask_export(&env, &cara.sid).await.status, 202);
    assert_eq!(ask_export(&env, &cara.sid).await.status, 409);
    env.finish().await;
}

/// Waits until the export a 202 answered with is built, so a deletion releases it.
async fn wait_ready(env: &Env, sid: &str, accepted: &Resp) {
    let id = accepted.json()["export_id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/me/export/{id}");
    for _ in 0..300 {
        let r = call(env.app(), "GET", &path, Some(sid), None).await;
        if r.json()["state"] == "ready" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the export was not built in 30 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_and_restore_cycles_never_allow_a_third_export_build_in_24_hours() {
    let Some(env) = production_env("rate_export_cycles").await else {
        return;
    };
    let ana = person(env.app(), "cycles").await;
    // Build 1, then a restore: the one fresh export Revision 66 L5 promises is allowed at once.
    let first = ask_export(&env, &ana.sid).await;
    assert_eq!(first.status, 202, "{}", first.text());
    wait_ready(&env, &ana.sid, &first).await;
    let sid = delete_and_restore(&env, "cycles").await;
    let second = ask_export(&env, &sid).await;
    assert_eq!(second.status, 202, "{}", second.text());
    wait_ready(&env, &sid, &second).await;
    // Build 3 inside the same 24 hours is refused however many cycles came between (Revision 80).
    let sid = delete_and_restore(&env, "cycles").await;
    let third = ask_export(&env, &sid).await;
    assert_eq!(third.status, 409, "{}", third.text());
    let at = third.json()["error"]["extra"]["available_at"].clone();
    assert!(
        at.as_str().is_some_and(|s| s.contains('T')),
        "the refusal says when the next export is possible: {}",
        third.text()
    );
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_ends_only_the_exports_the_deletion_released() {
    let Some(env) = production_env("rate_export_only_released").await else {
        return;
    };
    let ana = person(env.app(), "onlyreleased").await;
    // A ready export of the last day (the deletion releases it), an old expired one, and a failed
    // one of the last day: only the first may be gone after the restore.
    for (state, age) in [(1, "2 hours"), (3, "3 days"), (2, "5 hours")] {
        env.exec(&format!(
            "INSERT INTO exports (id, user_id, state, created_at) \
             VALUES ({}, {}, {state}, now() - interval '{age}')",
            env.next_id(),
            ana.id
        ))
        .await;
    }
    let count = |state: i16| {
        format!(
            "SELECT count(*) FROM exports WHERE user_id = {} AND state = {state}",
            ana.id
        )
    };
    delete_and_restore(&env, "onlyreleased").await;
    assert_eq!(env.scalar(&count(3)).await, 1, "the old expired row stays");
    assert_eq!(env.scalar(&count(2)).await, 1, "the failed row stays");
    assert_eq!(env.scalar(&count(1)).await, 0, "the ready row is not ready");
    let all = format!("SELECT count(*) FROM exports WHERE user_id = {}", ana.id);
    assert_eq!(env.scalar(&all).await, 2, "the released row is gone");
    env.finish().await;
}
