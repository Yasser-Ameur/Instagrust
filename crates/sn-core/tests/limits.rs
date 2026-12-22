#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use std::net::IpAddr;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use sn_core::{ErrorCode, Id, RateAction, RateKey, RateKeyKind, RateLimiter, RateRule};

fn rule(action: RateAction, key: RateKeyKind, per_hour: u32, burst: u32) -> RateRule {
    RateRule {
        action,
        key,
        per_hour,
        burst,
    }
}

/// Login by IP: one request per second, burst 3. Login by name: one per minute, burst 2.
/// Export by user: one per hour, burst 1.
fn limiter() -> RateLimiter {
    RateLimiter::new(&[
        rule(RateAction::Login, RateKeyKind::Ip, 3600, 3),
        rule(RateAction::Login, RateKeyKind::Name, 60, 2),
        rule(RateAction::Export, RateKeyKind::User, 1, 1),
    ])
}

fn ip(text: &str) -> RateKey {
    RateKey::Ip(text.parse::<IpAddr>().unwrap())
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn limiter_gcra() {
    let limiter = limiter();
    let t0 = Instant::now();
    let key = ip("203.0.113.9");

    // The burst passes at one instant, the next request does not.
    for _ in 0..3 {
        limiter.check_at(RateAction::Login, &key, t0).unwrap();
    }
    let denied = limiter.check_at(RateAction::Login, &key, t0).unwrap_err();
    assert_eq!(denied.code, ErrorCode::RateLimited);
    assert_eq!(denied.code.status(), 429);

    // One emission interval frees exactly one request, and not a nanosecond sooner.
    assert!(
        limiter
            .check_at(
                RateAction::Login,
                &key,
                t0 + secs(1) - Duration::from_nanos(1)
            )
            .is_err()
    );
    limiter
        .check_at(RateAction::Login, &key, t0 + secs(1))
        .unwrap();
    assert!(
        limiter
            .check_at(RateAction::Login, &key, t0 + secs(1))
            .is_err()
    );

    // A long idle period refills to the burst and no further.
    let later = t0 + secs(7200);
    for _ in 0..3 {
        limiter.check_at(RateAction::Login, &key, later).unwrap();
    }
    assert!(limiter.check_at(RateAction::Login, &key, later).is_err());

    // Keys, key kinds and actions are separate buckets.
    limiter
        .check_at(RateAction::Login, &ip("203.0.113.10"), later)
        .unwrap();
    let name = RateKey::Name("ana".to_owned());
    limiter.check_at(RateAction::Login, &name, later).unwrap();
    limiter.check_at(RateAction::Login, &name, later).unwrap();
    assert!(limiter.check_at(RateAction::Login, &name, later).is_err());
    assert!(
        limiter
            .check_at(RateAction::Login, &RateKey::Name("bob".to_owned()), later)
            .is_ok()
    );
    let user = RateKey::User(Id::from_i64(7));
    limiter.check_at(RateAction::Export, &user, later).unwrap();
    assert!(limiter.check_at(RateAction::Export, &user, later).is_err());
}

#[test]
fn limiter_real_clock_check() {
    let limiter = limiter();
    let user = RateKey::User(Id::from_i64(1));
    limiter.check(RateAction::Export, &user).unwrap();
    let denied = limiter.check(RateAction::Export, &user).unwrap_err();
    assert_eq!(denied.code, ErrorCode::RateLimited);
}

#[test]
fn limiter_retry_after() {
    let limiter = limiter();
    let t0 = Instant::now();
    let user = RateKey::User(Id::from_i64(7));
    limiter.check_at(RateAction::Export, &user, t0).unwrap();

    let wait = |at: Duration| {
        limiter
            .check_at(RateAction::Export, &user, t0 + at)
            .unwrap_err()
            .retry_after_s
    };
    assert_eq!(wait(Duration::ZERO), Some(3600));
    assert_eq!(wait(secs(1800)), Some(1800));
    // 1799.5 seconds left: a ceiling gives 1800, a floor would give 1799.
    assert_eq!(wait(secs(1800) + Duration::from_millis(500)), Some(1800));
    // A fraction of a second left rounds up to a whole second, never to zero.
    assert_eq!(wait(secs(3599) + Duration::from_millis(500)), Some(1));
    assert_eq!(wait(secs(3599)), Some(1));
    // Denials do not extend the wait.
    assert_eq!(wait(Duration::ZERO), Some(3600));
    limiter
        .check_at(RateAction::Export, &user, t0 + secs(3600))
        .unwrap();
}

#[test]
fn limiter_fractional_interval_rounds_up() {
    // 7 per hour is one request every 514.28 seconds.
    let limiter = RateLimiter::new(&[rule(RateAction::Export, RateKeyKind::User, 7, 1)]);
    let t0 = Instant::now();
    let user = RateKey::User(Id::from_i64(3));
    limiter.check_at(RateAction::Export, &user, t0).unwrap();
    let err = limiter.check_at(RateAction::Export, &user, t0).unwrap_err();
    assert_eq!(err.retry_after_s, Some(515));
    assert!(
        limiter
            .check_at(RateAction::Export, &user, t0 + secs(514))
            .is_err()
    );
    limiter
        .check_at(RateAction::Export, &user, t0 + secs(515))
        .unwrap();
}

#[test]
fn limiter_clock_steps_back_without_panic() {
    let limiter = limiter();
    let t0 = Instant::now();
    let far = t0 + secs(100_000);
    let key = ip("203.0.113.9");
    for _ in 0..3 {
        limiter.check_at(RateAction::Login, &key, far).unwrap();
    }
    // The clock goes back a long way, even before the limiter was built: no panic, and the
    // wait is the true time until the key is free again, as the state says.
    let before = t0.checked_sub(secs(5)).unwrap_or(t0);
    let behind = secs(100_000) + t0.duration_since(before);
    let err = limiter
        .check_at(RateAction::Login, &key, before)
        .unwrap_err();
    assert_eq!(
        err.retry_after_s,
        Some(u32::try_from(behind.as_secs() + 1).unwrap())
    );
    limiter
        .check_at(RateAction::Login, &key, far + secs(1))
        .unwrap();
}

#[test]
fn limiter_clock_returning_does_not_grant_a_fresh_burst() {
    for back in [Duration::from_secs(1), secs(60), secs(3600)] {
        let limiter = RateLimiter::new(&[rule(RateAction::Post, RateKeyKind::User, 10, 5)]);
        let at = Instant::now() + secs(7200);
        let user = RateKey::User(Id::from_i64(1));
        for _ in 0..5 {
            limiter.check_at(RateAction::Post, &user, at).unwrap();
        }
        // One call with the clock behind: denied, and it must change nothing.
        assert!(
            limiter
                .check_at(RateAction::Post, &user, at - back)
                .is_err()
        );
        let admitted = (0..5)
            .filter(|_| limiter.check_at(RateAction::Post, &user, at).is_ok())
            .count();
        assert_eq!(admitted, 0, "back {back:?}");
    }
}

#[test]
fn limiter_concurrent_one_key_admits_exactly_the_burst() {
    let limiter = RateLimiter::new(&[rule(RateAction::Like, RateKeyKind::User, 3600, 50)]);
    let t0 = Instant::now();
    let key = RateKey::User(Id::from_i64(9));
    let admitted: usize = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    (0..100)
                        .filter(|_| limiter.check_at(RateAction::Like, &key, t0).is_ok())
                        .count()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    });
    assert_eq!(admitted, 50);
}

#[test]
fn limiter_drops_idle_keys() {
    let limiter = RateLimiter::new(&[rule(RateAction::Notice, RateKeyKind::Ip, 20, 5)]);
    let t0 = Instant::now();
    let mut now = t0;
    // 200,000 distinct addresses, an hour apart in batches: state for the idle ones goes away.
    for batch in 0..40u32 {
        for n in 0..5000u32 {
            let addr = IpAddr::from(std::net::Ipv4Addr::from(batch * 5000 + n + 1));
            limiter
                .check_at(RateAction::Notice, &RateKey::Ip(addr), now)
                .unwrap();
        }
        now += secs(3600);
    }
    assert!(
        limiter.tracked_keys() <= 16 * 2048,
        "{} keys tracked",
        limiter.tracked_keys()
    );
}

proptest! {
    /// In any window that starts with an admitted request, the admitted count never exceeds
    /// the burst plus the rate times the window length.
    #[test]
    fn limiter_window_bound(
        per_hour in 1u32..=7200,
        burst in 1u32..=20,
        gaps_ms in proptest::collection::vec(0u64..4000, 1..200),
    ) {
        let limiter = RateLimiter::new(&[rule(RateAction::Like, RateKeyKind::User, per_hour, burst)]);
        let t0 = Instant::now();
        let key = RateKey::User(Id::from_i64(1));
        let mut at = Duration::ZERO;
        let mut admitted: Vec<Duration> = Vec::new();
        for gap in gaps_ms {
            at += Duration::from_millis(gap);
            if limiter.check_at(RateAction::Like, &key, t0 + at).is_ok() {
                admitted.push(at);
            }
        }
        for i in 0..admitted.len() {
            for j in i..admitted.len() {
                let count = (j - i + 1) as u128;
                let span = (admitted[j] - admitted[i]).as_nanos();
                let extra = count.saturating_sub(u128::from(burst));
                // extra requests at per_hour per hour need at least extra/per_hour hours, written
                // without dividing so no rounding of the interval hides an excess.
                prop_assert!(
                    extra * 3_600_000_000_000 <= span * u128::from(per_hour),
                    "{count} admitted in {span} ns"
                );
            }
        }
    }

    /// The first request after a denial that waits the stated time passes, and one that waits a
    /// whole second less does not.
    #[test]
    fn limiter_retry_after_is_the_exact_wait(
        per_hour in 1u32..=7200,
        burst in 1u32..=20,
        extra_ms in 0u64..5000,
    ) {
        let limiter = RateLimiter::new(&[rule(RateAction::Like, RateKeyKind::User, per_hour, burst)]);
        let t0 = Instant::now();
        let key = RateKey::User(Id::from_i64(1));
        let start = t0 + Duration::from_millis(extra_ms);
        let mut spent = 0;
        let denied = loop {
            match limiter.check_at(RateAction::Like, &key, start) {
                Ok(()) => spent += 1,
                Err(e) => break e,
            }
            prop_assert!(spent <= burst);
        };
        prop_assert_eq!(spent, burst);
        let wait = denied.retry_after_s.unwrap();
        prop_assert!(wait >= 1);
        if wait > 1 {
            prop_assert!(limiter.check_at(RateAction::Like, &key, start + secs(u64::from(wait) - 1)).is_err());
        }
        prop_assert!(limiter.check_at(RateAction::Like, &key, start + secs(u64::from(wait))).is_ok());
    }
}

#[test]
fn limiter_interval_rounds_up_never_down() {
    // 7 per hour is 514,285,714,285.7 ns apart. A rounded down interval would admit the second
    // request one nanosecond early.
    let limiter = RateLimiter::new(&[rule(RateAction::Export, RateKeyKind::User, 7, 1)]);
    let t0 = Instant::now();
    let user = RateKey::User(Id::from_i64(3));
    limiter.check_at(RateAction::Export, &user, t0).unwrap();
    assert!(
        limiter
            .check_at(
                RateAction::Export,
                &user,
                t0 + Duration::from_nanos(514_285_714_285)
            )
            .is_err()
    );
    limiter
        .check_at(
            RateAction::Export,
            &user,
            t0 + Duration::from_nanos(514_285_714_286),
        )
        .unwrap();
}

#[test]
fn limiter_instant_beyond_the_representable_range_does_not_admit_everything() {
    let limiter = limiter();
    let t0 = Instant::now();
    let key = ip("203.0.113.9");
    // About 35,000 years after the base: past what i64 nanoseconds can hold.
    let far = t0
        .checked_add(secs(1 << 40))
        .expect("Instant holds 2^40 seconds");
    let admitted = (0..100)
        .filter(|_| limiter.check_at(RateAction::Login, &key, far).is_ok())
        .count();
    assert_eq!(admitted, 3);
}

#[test]
fn limiter_ipv6_is_keyed_by_its_64_bit_prefix() {
    let limiter = RateLimiter::new(&[rule(RateAction::Notice, RateKeyKind::Ip, 20, 5)]);
    let t0 = Instant::now();
    let count = |prefix: &str, n: u32| {
        (0..n)
            .filter(|i| {
                let addr: IpAddr = format!("{prefix}{i:x}").parse().unwrap();
                limiter
                    .check_at(RateAction::Notice, &RateKey::Ip(addr), t0)
                    .is_ok()
            })
            .count()
    };
    // Ten thousand addresses of one /64 share one bucket.
    assert_eq!(count("2001:db8:1:2::", 10_000), 5);
    // Another /64 is independent, and so is the same low half under another prefix.
    assert_eq!(count("2001:db8:1:3::", 10_000), 5);
    // The prefix is the whole of the first 64 bits: 2001:db8:1:2 and 2001:db8:1:20 differ.
    assert_eq!(count("2001:db8:1:20::", 10), 5);
}

#[test]
fn limiter_mapped_ipv4_is_a_plain_ipv4_key() {
    let limiter = RateLimiter::new(&[rule(RateAction::Notice, RateKeyKind::Ip, 20, 5)]);
    let t0 = Instant::now();
    let spend = |text: &str| {
        (0..10)
            .filter(|_| limiter.check_at(RateAction::Notice, &ip(text), t0).is_ok())
            .count()
    };
    // Different mapped addresses do not share a prefix bucket.
    assert_eq!(spend("::ffff:203.0.113.1"), 5);
    assert_eq!(spend("::ffff:203.0.113.2"), 5);
    // A mapped address and its plain form are one client.
    assert_eq!(spend("203.0.113.1"), 0);
}

#[test]
fn limiter_names_are_case_insensitive_and_stored_by_hash() {
    let limiter = limiter();
    let t0 = Instant::now();
    let name = |n: &str| RateKey::Name(n.to_owned());
    limiter
        .check_at(RateAction::Login, &name("Ana"), t0)
        .unwrap();
    limiter
        .check_at(RateAction::Login, &name("ANA"), t0)
        .unwrap();
    assert!(
        limiter
            .check_at(RateAction::Login, &name("aNa"), t0)
            .is_err()
    );
    limiter
        .check_at(RateAction::Login, &name("ÄNA"), t0)
        .unwrap();
    limiter
        .check_at(RateAction::Login, &name("äna"), t0)
        .unwrap();
    assert!(
        limiter
            .check_at(RateAction::Login, &name("Äna"), t0)
            .is_err()
    );

    // Long names cost no more than short ones: one entry each, whatever the length.
    let long = |i: usize| name(&format!("{i:08}{}", "x".repeat(60 * 1024)));
    for i in 0..300 {
        limiter.check_at(RateAction::Login, &long(i), t0).unwrap();
    }
    assert_eq!(limiter.tracked_keys(), 2 + 300);
}

const BUDGET: usize = 100_000;

fn nth_ip(n: u32) -> RateKey {
    RateKey::Ip(IpAddr::from(std::net::Ipv4Addr::from(n + 1)))
}

#[test]
fn limiter_budget_constants() {
    assert_eq!(sn_core::MAX_KEYS_PER_RULE, BUDGET);
}

#[test]
fn limiter_key_count_is_capped_and_fails_closed() {
    let limiter = RateLimiter::new(&[rule(RateAction::Notice, RateKeyKind::Ip, 1, 1)]);
    let t0 = Instant::now();
    let mut denied = 0u32;
    for n in 0..(BUDGET as u32 + 5000) {
        if let Err(e) = limiter.check_at(RateAction::Notice, &nth_ip(n), t0) {
            assert_eq!(e.code, ErrorCode::RateLimited);
            denied += 1;
            assert_eq!(e.retry_after_s, Some(1));
        }
    }
    assert_eq!(limiter.tracked_keys(), BUDGET);
    assert_eq!(denied, 5000, "the rule's budget did not bind");

    // Everything is idle two hours later; a sweep without any insert frees it all.
    limiter.sweep_at(t0 + secs(7200));
    assert_eq!(limiter.tracked_keys(), 0);
    assert_eq!(limiter.tracked_capacity(), 0);
}

#[test]
fn limiter_a_flooded_rule_does_not_lock_out_the_others() {
    let limiter = RateLimiter::new(&[
        rule(RateAction::Signup, RateKeyKind::Ip, 5, 2),
        rule(RateAction::Login, RateKeyKind::Ip, 30, 10),
        rule(RateAction::Export, RateKeyKind::User, 1, 1),
    ]);
    let t0 = Instant::now();
    // One key on signup is tracked early, with half its burst spent.
    let early = nth_ip(0);
    limiter.check_at(RateAction::Signup, &early, t0).unwrap();
    for n in 1..(BUDGET as u32 + 2000) {
        let _ = limiter.check_at(RateAction::Signup, &nth_ip(n), t0);
    }
    assert!(limiter.tracked_keys() <= BUDGET);
    // New signup keys are refused, with a wait of one second.
    let err = limiter
        .check_at(RateAction::Signup, &nth_ip(5_000_000), t0)
        .unwrap_err();
    assert_eq!(err.retry_after_s, Some(1));
    // A key already tracked gets its normal decision: its second request passes, its third not.
    limiter.check_at(RateAction::Signup, &early, t0).unwrap();
    assert!(limiter.check_at(RateAction::Signup, &early, t0).is_err());
    // Other rules take new keys as if nothing had happened, by address and by user.
    for n in 0..1000u32 {
        limiter
            .check_at(RateAction::Login, &nth_ip(6_000_000 + n), t0)
            .unwrap();
        limiter
            .check_at(
                RateAction::Export,
                &RateKey::User(Id::from_i64(i64::from(n) + 1)),
                t0,
            )
            .unwrap();
    }
    assert!(limiter.tracked_keys() <= BUDGET + 2000);
}

#[test]
fn limiter_user_keys_follow_the_same_budget() {
    let limiter = RateLimiter::new(&[rule(RateAction::Export, RateKeyKind::User, 1, 1)]);
    let t0 = Instant::now();
    let mut admitted = 0usize;
    for n in 0..(BUDGET as i64 + 100) {
        if limiter
            .check_at(RateAction::Export, &RateKey::User(Id::from_i64(n + 1)), t0)
            .is_ok()
        {
            admitted += 1;
        }
    }
    assert_eq!(admitted, BUDGET);
    // Idle keys make room again: after an hour the budget is free and the rule takes new keys.
    limiter
        .check_at(
            RateAction::Export,
            &RateKey::User(Id::from_i64(9_000_000)),
            t0 + secs(7200),
        )
        .unwrap();
}

#[test]
fn limiter_sweep_frees_idle_keys_without_new_inserts() {
    let limiter = RateLimiter::new(&[rule(RateAction::Notice, RateKeyKind::Ip, 20, 5)]);
    let t0 = Instant::now();
    for n in 0..5000u32 {
        let key = RateKey::Ip(IpAddr::from(std::net::Ipv4Addr::from(n + 1)));
        limiter.check_at(RateAction::Notice, &key, t0).unwrap();
    }
    assert_eq!(limiter.tracked_keys(), 5000);
    // Still within the interval: nothing may go.
    limiter.sweep_at(t0 + secs(60));
    assert_eq!(limiter.tracked_keys(), 5000);
    limiter.sweep_at(t0 + secs(3600));
    assert_eq!(limiter.tracked_keys(), 0);
    assert_eq!(limiter.tracked_capacity(), 0);
    limiter.sweep();
}

#[test]
fn limiter_check_all_spends_nothing_when_one_key_is_denied() {
    let limiter = limiter();
    let t0 = Instant::now();
    let ip_key = ip("203.0.113.9");
    let name_key = RateKey::Name("ana".to_owned());
    let both = [ip_key.clone(), name_key.clone()];
    limiter.check_all_at(RateAction::Login, &both, t0).unwrap();
    limiter.check_all_at(RateAction::Login, &both, t0).unwrap();
    // The name (burst 2) is spent; the address (burst 3) still has one left.
    let err = limiter
        .check_all_at(RateAction::Login, &both, t0)
        .unwrap_err();
    assert_eq!(err.retry_after_s, Some(60));
    limiter.check_at(RateAction::Login, &ip_key, t0).unwrap();
    assert!(limiter.check_at(RateAction::Login, &ip_key, t0).is_err());

    // The reverse: the address is spent, the name is not.
    let ip2 = ip("203.0.113.10");
    let name2 = RateKey::Name("bob".to_owned());
    for _ in 0..3 {
        limiter.check_at(RateAction::Login, &ip2, t0).unwrap();
    }
    let err = limiter
        .check_all_at(RateAction::Login, &[ip2, name2.clone()], t0)
        .unwrap_err();
    assert_eq!(err.retry_after_s, Some(1));
    limiter.check_at(RateAction::Login, &name2, t0).unwrap();
    limiter.check_at(RateAction::Login, &name2, t0).unwrap();
    assert!(limiter.check_at(RateAction::Login, &name2, t0).is_err());

    // The same key listed twice counts once; an empty list admits.
    let user = RateKey::User(Id::from_i64(5));
    limiter
        .check_all_at(RateAction::Export, &[user.clone(), user.clone()], t0)
        .unwrap();
    assert!(limiter.check_at(RateAction::Export, &user, t0).is_err());
    limiter.check_all_at(RateAction::Export, &[], t0).unwrap();
    limiter.check_all(RateAction::Export, &[]).unwrap();
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "no rate rule")]
fn limiter_missing_rule_is_a_programming_error() {
    let user = RateKey::User(Id::from_i64(1));
    let _ = limiter().check(RateAction::Feed, &user);
}

#[cfg(not(debug_assertions))]
#[test]
fn limiter_missing_rule_denies_in_release() {
    let t0 = Instant::now();
    let user = RateKey::User(Id::from_i64(1));
    // No rule for the action, and a rule for another key kind: both fail closed.
    let err = limiter().check_at(RateAction::Feed, &user, t0).unwrap_err();
    assert_eq!(err.code, ErrorCode::RateLimited);
    assert!(
        limiter()
            .check_at(RateAction::Export, &ip("203.0.113.9"), t0)
            .is_err()
    );
}

/// Twenty one rows of DESIGN 4.12, written out here so the example file is checked against the
/// design and not against itself.
const ROWS: [(RateAction, RateKeyKind, u32, u32); 21] = [
    (RateAction::Signup, RateKeyKind::Ip, 5, 2),
    (RateAction::Login, RateKeyKind::Ip, 30, 10),
    (RateAction::Login, RateKeyKind::Name, 10, 5),
    (RateAction::Recover, RateKeyKind::Ip, 10, 3),
    (RateAction::Recover, RateKeyKind::Name, 5, 2),
    (RateAction::StepUp, RateKeyKind::User, 10, 5),
    (RateAction::Post, RateKeyKind::User, 10, 10),
    (RateAction::Comment, RateKeyKind::User, 60, 20),
    (RateAction::Like, RateKeyKind::User, 300, 60),
    (RateAction::Follow, RateKeyKind::User, 100, 30),
    (RateAction::FollowNewUser, RateKeyKind::User, 50, 15),
    (RateAction::Report, RateKeyKind::User, 30, 10),
    (RateAction::Notice, RateKeyKind::Ip, 20, 5),
    (RateAction::Upload, RateKeyKind::User, 60, 20),
    (RateAction::ChatSend, RateKeyKind::User, 1200, 120),
    (RateAction::ConversationCreate, RateKeyKind::User, 30, 10),
    (RateAction::KeyPackageClaim, RateKeyKind::User, 120, 30),
    (RateAction::KeyPackageClaim, RateKeyKind::Pair, 1, 5),
    (RateAction::Search, RateKeyKind::User, 600, 60),
    (RateAction::Feed, RateKeyKind::User, 3600, 120),
    (RateAction::Export, RateKeyKind::User, 1, 1),
];

#[test]
fn rate_limits() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/config.example.toml");
    let cfg = sn_core::Config::load(&path).unwrap();
    let limiter = RateLimiter::new(&cfg.limits);
    let t0 = Instant::now();
    for (n, (action, kind, per_hour, burst)) in ROWS.into_iter().enumerate() {
        let row = cfg
            .limits
            .iter()
            .find(|r| r.action == action && r.key == kind)
            .unwrap_or_else(|| panic!("no row for {action:?} {kind:?}"));
        assert_eq!((row.per_hour, row.burst), (per_hour, burst), "{action:?}");
        let key = match kind {
            RateKeyKind::User => RateKey::User(Id::from_i64(i64::try_from(n).unwrap() + 1)),
            RateKeyKind::Ip => ip("203.0.113.77"),
            RateKeyKind::Name => RateKey::Name("someone".to_owned()),
            RateKeyKind::Pair => RateKey::Pair(Id::from_i64(1), Id::from_i64(2)),
        };
        for spent in 0..burst {
            limiter
                .check_at(action, &key, t0)
                .unwrap_or_else(|e| panic!("{action:?} request {spent} of {burst}: {e}"));
        }
        let err = limiter.check_at(action, &key, t0).unwrap_err();
        assert_eq!(err.code, ErrorCode::RateLimited, "{action:?}");
        assert_eq!(
            err.retry_after_s,
            Some(3600u32.div_ceil(per_hour)),
            "{action:?}"
        );
    }
}

#[test]
fn check_all_detailed_reports_the_refusing_kinds_and_spends_nothing() {
    use sn_core::RateRefusal;
    let limiter = limiter();
    let t0 = Instant::now();
    let refused = |keys: &[RateKey], at: Instant| -> RateRefusal {
        limiter
            .check_all_detailed_at(RateAction::Login, keys, at)
            .unwrap_err()
    };

    // Refused by the name alone: the name (burst 2) is spent, a fresh address is not touched.
    let name = RateKey::Name("Carol".to_owned());
    limiter
        .check_all_detailed_at(RateAction::Login, &[ip("198.51.100.1"), name.clone()], t0)
        .unwrap();
    limiter
        .check_all_detailed_at(RateAction::Login, &[ip("198.51.100.2"), name.clone()], t0)
        .unwrap();
    let fresh_ip = ip("198.51.100.3");
    let r = refused(&[fresh_ip.clone(), name.clone()], t0);
    assert_eq!(r.refused, vec![RateKeyKind::Name]);
    assert_eq!(r.error.code, ErrorCode::RateLimited);
    assert_eq!(r.error.retry_after_s, Some(60));
    for _ in 0..3 {
        limiter.check_at(RateAction::Login, &fresh_ip, t0).unwrap();
    }
    assert!(limiter.check_at(RateAction::Login, &fresh_ip, t0).is_err());

    // Refused by the address alone: the address (burst 3) is spent, a fresh name is not touched.
    let busy_ip = ip("198.51.100.4");
    for n in 0..3 {
        limiter
            .check_all_detailed_at(
                RateAction::Login,
                &[busy_ip.clone(), RateKey::Name(format!("n{n}"))],
                t0,
            )
            .unwrap();
    }
    let fresh_name = RateKey::Name("dave".to_owned());
    let r = refused(&[busy_ip.clone(), fresh_name.clone()], t0);
    assert_eq!(r.refused, vec![RateKeyKind::Ip]);
    assert_eq!(r.error.retry_after_s, Some(1));
    limiter
        .check_at(RateAction::Login, &fresh_name, t0)
        .unwrap();
    limiter
        .check_at(RateAction::Login, &fresh_name, t0)
        .unwrap();
    assert!(
        limiter
            .check_at(RateAction::Login, &fresh_name, t0)
            .is_err()
    );

    // Refused by both, in the order of the keys, each kind once; still nothing is spent: one
    // emission interval later each key admits exactly one more request.
    let r = refused(
        &[
            name.clone(),
            busy_ip.clone(),
            RateKey::Name("CAROL".to_owned()),
        ],
        t0,
    );
    assert_eq!(r.refused, vec![RateKeyKind::Name, RateKeyKind::Ip]);
    assert_eq!(r.error.retry_after_s, Some(60));
    let t1 = t0 + secs(1);
    limiter.check_at(RateAction::Login, &busy_ip, t1).unwrap();
    assert!(limiter.check_at(RateAction::Login, &busy_ip, t1).is_err());
    let t60 = t0 + secs(60);
    limiter.check_at(RateAction::Login, &name, t60).unwrap();
    assert!(limiter.check_at(RateAction::Login, &name, t60).is_err());

    // An admitted request reports nothing and spends every key, like check_all.
    let (a, b) = (ip("198.51.100.9"), RateKey::Name("erin".to_owned()));
    limiter
        .check_all_detailed_at(RateAction::Login, &[a.clone(), b.clone()], t0)
        .unwrap();
    limiter.check_at(RateAction::Login, &b, t0).unwrap();
    assert_eq!(refused(&[a, b], t0).refused, vec![RateKeyKind::Name]);
}

#[test]
fn forgetting_a_key_gives_back_its_own_budget_and_no_one_elses() {
    let limiter = limiter();
    let ana = RateKey::User(Id::from_i64(1));
    let bob = RateKey::User(Id::from_i64(2));
    limiter.check(RateAction::Export, &ana).unwrap();
    limiter.check(RateAction::Export, &bob).unwrap();
    limiter
        .check(RateAction::Login, &RateKey::Name("ana".to_owned()))
        .unwrap();
    assert_eq!(limiter.tracked_keys(), 3);

    limiter.forget(RateAction::Export, &ana);
    assert_eq!(
        limiter.tracked_keys(),
        2,
        "the key leaves the table and its count"
    );
    limiter.check(RateAction::Export, &ana).unwrap();
    assert!(
        limiter.check(RateAction::Export, &ana).is_err(),
        "the rule still holds"
    );
    assert!(
        limiter.check(RateAction::Export, &bob).is_err(),
        "bob keeps what he spent"
    );
    // A key that spent nothing, and an action with no rule for the key kind, are no-ops.
    limiter.forget(RateAction::Export, &RateKey::User(Id::from_i64(9)));
    limiter.forget(RateAction::Export, &ip("10.0.0.1"));
}

/// The note rule of the shipped configuration: a burst of ten, then one more every six minutes.
/// It is not "ten an hour": a clock that runs through the first hour admits twenty.
#[test]
fn the_note_rule_is_a_burst_of_ten_then_one_every_six_minutes() {
    let rule = sn_core::Config::for_tests()
        .limits
        .into_iter()
        .find(|r| r.action == RateAction::Note)
        .unwrap();
    assert_eq!((rule.per_hour, rule.burst), (10, 10));
    let limiter = RateLimiter::new(&[rule]);
    let user = RateKey::User(Id::from_i64(3));
    let t0 = Instant::now();
    let at = |s: u64| limiter.check_at(RateAction::Note, &user, t0 + secs(s));
    // Ten at once, the eleventh refused with the wait to the next slot.
    for _ in 0..10 {
        at(0).unwrap();
    }
    assert_eq!(at(0).unwrap_err().retry_after_s, Some(360));
    // Nothing before six minutes, one at six, and then again nothing until twelve.
    assert!(at(359).is_err());
    at(360).unwrap();
    assert!(at(361).is_err());
    // Counting from the start of the hour: ten in the burst, then one every six minutes.
    let limiter = RateLimiter::new(&[RateRule {
        action: RateAction::Note,
        key: RateKeyKind::User,
        per_hour: 10,
        burst: 10,
    }]);
    let mut admitted = 0;
    for minute in 0..=60u64 {
        for _ in 0..3 {
            if limiter
                .check_at(RateAction::Note, &user, t0 + secs(minute * 60))
                .is_ok()
            {
                admitted += 1;
            }
        }
    }
    assert_eq!(
        admitted, 20,
        "notes admitted in the first hour, both ends included"
    );
}
