#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The queue operations one by one: enqueue, claim, heartbeat, complete, fail, reap and purge.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{TestHandler, count, db_now, enqueue, expire, job, make_ready, owned, queue, row};
use sn_core::Id;
use sn_jobs::{EnqueueOutcome, JobError, LeaseStatus};
use sqlx::Connection;

const MIN: Duration = Duration::from_secs(60);

#[tokio::test]
async fn enqueue_dedup() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut conn = db.app.acquire().await.unwrap();

    let first = q.enqueue(&mut conn, job("test.a", "k1")).await.unwrap();
    assert!(matches!(first, EnqueueOutcome::Inserted(_)));
    let again = q.enqueue(&mut conn, job("test.a", "k1")).await.unwrap();
    assert_eq!(again, EnqueueOutcome::Duplicate);
    // The key is unique per kind only.
    let other_kind = q.enqueue(&mut conn, job("test.b", "k1")).await.unwrap();
    assert!(matches!(other_kind, EnqueueOutcome::Inserted(_)));
    assert_eq!(count(&db.app, "kind = 'test.a'").await, 1);

    // Outbox: a job enqueued in a transaction that rolls back does not exist, and the key is free.
    let mut tx = conn.begin().await.unwrap();
    let in_tx = q.enqueue(&mut tx, job("test.a", "k2")).await.unwrap();
    assert!(matches!(in_tx, EnqueueOutcome::Inserted(_)));
    tx.rollback().await.unwrap();
    assert_eq!(count(&db.app, "dedup_key = 'k2'").await, 0);
    let after = q.enqueue(&mut conn, job("test.a", "k2")).await.unwrap();
    assert!(matches!(after, EnqueueOutcome::Inserted(_)));

    // A finished job keeps its key until it is purged.
    let claimed = q.claim(&["test.b"], MIN, 10, i64::MAX).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(q.complete(&claimed[0]).await.unwrap(), LeaseStatus::Held);
    let while_done = q.enqueue(&mut conn, job("test.b", "k1")).await.unwrap();
    assert_eq!(while_done, EnqueueOutcome::Duplicate);
    sqlx::query("UPDATE jobs SET finished_at = now() - interval '8 days' WHERE kind = 'test.b'")
        .execute(&db.owner)
        .await
        .unwrap();
    assert_eq!(
        q.purge_finished(Duration::from_secs(7 * 86_400))
            .await
            .unwrap(),
        1
    );
    let after_purge = q.enqueue(&mut conn, job("test.b", "k1")).await.unwrap();
    assert!(matches!(after_purge, EnqueueOutcome::Inserted(_)));

    // A delay sets run_at ahead, so the job is not claimable yet.
    let before = db_now(&db.app).await;
    let delayed = enqueue(
        &q,
        &db.app,
        sn_jobs::NewJob {
            delay: Duration::from_secs(300),
            ..job("test.c", "later")
        },
    )
    .await;
    let after = db_now(&db.app).await;
    let r = row(&db.app, delayed).await;
    assert!(
        (before + 300.0..=after + 300.0).contains(&r.run_at_s),
        "{r:?}"
    );
    assert!(
        q.claim(&["test.c"], MIN, 10, i64::MAX)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claim_skip_locked_two_runners() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);

    // A row locked by another transaction is skipped, not waited for.
    let a = enqueue(&q, &db.app, job("test.a", "a")).await;
    let b = enqueue(&q, &db.app, job("test.a", "b")).await;
    let c = enqueue(&q, &db.app, job("test.a", "c")).await;
    let mut locker = db.owner.acquire().await.unwrap();
    let mut tx = locker.begin().await.unwrap();
    sqlx::query("SELECT id FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(b.as_i64())
        .execute(&mut *tx)
        .await
        .unwrap();
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        q.claim(&["test.a"], MIN, 10, i64::MAX),
    )
    .await
    .expect("claim does not wait for a locked row")
    .unwrap();
    let ids: HashSet<Id> = got.iter().map(|j| j.id).collect();
    assert_eq!(ids, HashSet::from([a, c]));
    tx.rollback().await.unwrap();
    let rest = q.claim(&["test.a"], MIN, 10, i64::MAX).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].id, b);

    // Two runners claiming at once share 200 jobs without overlap.
    let mut conn = db.app.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();
    for n in 0..200 {
        q.enqueue(&mut tx, job("test.b", &n.to_string()))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    // Each round starts both claims behind a barrier, and every claim's interval is recorded, so
    // the test can show the two drains really ran their statements at the same time.
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let drain = |q: sn_jobs::JobQueue, barrier: Arc<tokio::sync::Barrier>| async move {
        let mut mine = Vec::new();
        let mut spans = Vec::new();
        // 20 rounds of 7 per side cover the 200 jobs; both sides always run every round, so
        // neither waits at the barrier for a side that has stopped.
        for _ in 0..20 {
            barrier.wait().await;
            let start = Instant::now();
            let got = q.claim(&["test.b"], MIN, 7, i64::MAX).await.unwrap();
            spans.push((start, Instant::now()));
            mine.extend(got.into_iter().map(|j| j.id));
        }
        (mine, spans)
    };
    let (one, two) = tokio::join!(
        tokio::spawn(drain(q.clone(), barrier.clone())),
        tokio::spawn(drain(q.clone(), barrier.clone()))
    );
    let ((one, spans_one), (two, spans_two)) = (one.unwrap(), two.unwrap());
    let all: HashSet<Id> = one.iter().chain(two.iter()).copied().collect();
    assert_eq!(one.len() + two.len(), 200, "no job claimed twice");
    assert_eq!(all.len(), 200);
    assert_eq!(count(&db.app, "kind = 'test.b' AND state = 1").await, 200);
    let overlapping = spans_one
        .iter()
        .filter(|(s1, e1)| spans_two.iter().any(|(s2, e2)| s1 < e2 && s2 < e1))
        .count();
    assert!(
        overlapping > 0,
        "the two drains never claimed at the same time"
    );
}

#[tokio::test]
async fn per_owner_cap_across_kinds() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let kinds = ["test.a", "test.b", "test.c"];

    // The owner gets one running job of each of two kinds.
    enqueue(&q, &db.app, owned("test.a", "a1", 42)).await;
    enqueue(&q, &db.app, owned("test.b", "b1", 42)).await;
    assert_eq!(q.claim(&["test.a"], MIN, 1, 2).await.unwrap().len(), 1);
    let b1 = q.claim(&["test.b"], MIN, 1, 2).await.unwrap();
    assert_eq!(b1.len(), 1);

    enqueue(&q, &db.app, owned("test.a", "a2", 42)).await;
    enqueue(&q, &db.app, owned("test.b", "b2", 42)).await;
    enqueue(&q, &db.app, owned("test.c", "c1", 42)).await;
    let free = enqueue(&q, &db.app, job("test.a", "no-owner")).await;

    // With per_owner 2 the owner gets nothing more, whichever kinds are asked for.
    let got = q.claim(&kinds, MIN, 10, 2).await.unwrap();
    assert_eq!(got.iter().map(|j| j.id).collect::<Vec<_>>(), vec![free]);
    assert!(q.claim(&["test.c"], MIN, 10, 2).await.unwrap().is_empty());

    // One finished job frees exactly one place.
    assert_eq!(q.complete(&b1[0]).await.unwrap(), LeaseStatus::Held);
    let got = q.claim(&kinds, MIN, 10, 2).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].owner_id, Some(Id::from_i64(42)));
    assert!(q.claim(&kinds, MIN, 10, 2).await.unwrap().is_empty());

    // One claim never takes more than the cap for one owner, however many are ready.
    for n in 0..5 {
        enqueue(&q, &db.app, owned("test.a", &format!("p{n}"), 7)).await;
    }
    let got = q.claim(&kinds, MIN, 10, 2).await.unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|j| j.owner_id == Some(Id::from_i64(7))));
}

#[tokio::test]
async fn lease_lost_on_expiry() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let id = enqueue(&q, &db.app, job("test.a", "x")).await;

    let before = db_now(&db.app).await;
    let first = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    let after = db_now(&db.app).await;
    assert_eq!(first.attempt, 1);
    let r = row(&db.app, id).await;
    assert!(
        (before + 60.0..=after + 60.0).contains(&r.lease_until_s),
        "{r:?}"
    );
    let before = db_now(&db.app).await;
    assert_eq!(
        q.heartbeat(&first, Duration::from_secs(120)).await.unwrap(),
        LeaseStatus::Held
    );
    let after = db_now(&db.app).await;
    let r = row(&db.app, id).await;
    assert!(
        (before + 120.0..=after + 120.0).contains(&r.lease_until_s),
        "{r:?}"
    );

    // Once the lease has passed, a heartbeat cannot revive it, reaped or not.
    expire(&db.owner, id).await;
    assert_eq!(q.heartbeat(&first, MIN).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(q.reap_expired().await.unwrap(), 1);
    let second = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(second.id, id);
    assert_eq!(second.attempt, 2);
    assert_ne!(second.lease_token, first.lease_token);
    assert_eq!(q.heartbeat(&first, MIN).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(q.heartbeat(&second, MIN).await.unwrap(), LeaseStatus::Held);
}

#[tokio::test]
async fn complete_with_stale_token_is_lost() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let handler = TestHandler::idle("test.a");
    let id = enqueue(&q, &db.app, job("test.a", "x")).await;

    let stale = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    expire(&db.owner, id).await;
    assert_eq!(q.reap_expired().await.unwrap(), 1);
    let fresh = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);

    assert_eq!(q.complete(&stale).await.unwrap(), LeaseStatus::Lost);
    let failed = q
        .fail(&stale, &JobError::Permanent("late".into()), &handler)
        .await
        .unwrap();
    assert_eq!(failed, LeaseStatus::Lost);
    assert!(handler.dead().is_empty());
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.lease_token), (1, fresh.lease_token));

    assert_eq!(q.complete(&fresh).await.unwrap(), LeaseStatus::Held);
    let r = row(&db.app, id).await;
    assert_eq!(r.state, 2);
    assert!(r.finished && !r.locked);
    // A finished job cannot be completed again.
    assert_eq!(q.complete(&fresh).await.unwrap(), LeaseStatus::Lost);
}

#[tokio::test]
async fn retry_backoff_schedule() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let handler = TestHandler::idle("test.a");
    let err = JobError::Retryable("busy".into());

    // The backoff b = min(10 s * 2^(attempts - 1), 1 h); the delay is drawn from [b / 2, b]
    // (full jitter on the upper half), until max_attempts, then dead. fail() sets run_at from its
    // own now(), which lies between the clock readings taken just before and after it.
    let mut ratios = Vec::new();
    let id = enqueue(&q, &db.app, job("test.a", "walk")).await;
    for attempt in 1..=8 {
        let j = q
            .claim(&["test.a"], MIN, 1, i64::MAX)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(j.attempt, attempt);
        let before = db_now(&db.app).await;
        assert_eq!(q.fail(&j, &err, &handler).await.unwrap(), LeaseStatus::Held);
        let after = db_now(&db.app).await;
        let r = row(&db.app, id).await;
        if attempt < 8 {
            let expected = 10.0 * f64::powi(2.0, attempt - 1);
            assert_eq!(r.state, 0, "{r:?}");
            assert!(!r.locked);
            assert!(
                (before + expected / 2.0..=after + expected).contains(&r.run_at_s),
                "attempt {attempt}: {r:?}"
            );
            ratios.push((r.run_at_s - before) / expected);
            assert_eq!(r.last_error.as_deref(), Some("busy"));
            make_ready(&db.owner, id).await;
        } else {
            assert_eq!(r.state, 3, "retries exhausted: {r:?}");
            assert!(r.finished);
        }
    }
    assert_eq!(handler.dead().len(), 1);

    // The delay is capped at one hour, for any attempt count.
    let id = enqueue(
        &q,
        &db.app,
        sn_jobs::NewJob {
            max_attempts: i32::MAX,
            ..job("test.b", "cap")
        },
    )
    .await;
    for (attempts, expected) in [
        (9, 2560.0),
        (10, 3600.0),
        (11, 3600.0),
        (64, 3600.0),
        (100_000, 3600.0),
    ] {
        let j = q
            .claim(&["test.b"], MIN, 1, i64::MAX)
            .await
            .unwrap()
            .remove(0);
        sqlx::query("UPDATE jobs SET attempts = $2 WHERE id = $1")
            .bind(id.as_i64())
            .bind(attempts)
            .execute(&db.owner)
            .await
            .unwrap();
        let before = db_now(&db.app).await;
        assert_eq!(q.fail(&j, &err, &handler).await.unwrap(), LeaseStatus::Held);
        let after = db_now(&db.app).await;
        let r = row(&db.app, id).await;
        assert_eq!(r.state, 0);
        assert!(
            (before + expected / 2.0..=after + expected).contains(&r.run_at_s),
            "attempts {attempts}: {r:?}"
        );
        ratios.push((r.run_at_s - before) / expected);
        make_ready(&db.owner, id).await;
    }
    // Twelve draws from [0.5, 1] all at 0.95 or above has probability 0.1^12: the delays are
    // spread, not the bare backoff.
    assert!(ratios.iter().any(|&r| r < 0.95), "no jitter: {ratios:?}");
}

#[tokio::test]
async fn retry_once_uses_timeouts() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let handler = TestHandler::idle("test.a");
    let id = enqueue(&q, &db.app, job("test.a", "slow")).await;

    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    let timeout = JobError::RetryOnce("timed out".into());
    assert_eq!(
        q.fail(&j, &timeout, &handler).await.unwrap(),
        LeaseStatus::Held
    );
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.timeouts), (0, 1), "{r:?}");
    assert!(r.run_in_s <= 0.5, "ready again: {r:?}");
    assert!(handler.dead().is_empty());

    // The second RetryOnce is dead, with 2 attempts of 8 used.
    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(j.attempt, 2);
    assert_eq!(
        q.fail(&j, &timeout, &handler).await.unwrap(),
        LeaseStatus::Held
    );
    let r = row(&db.app, id).await;
    assert_eq!(r.state, 3, "{r:?}");
    let dead = handler.dead();
    assert_eq!(dead.len(), 1);
    assert_eq!((dead[0].0, dead[0].1.as_str()), (id, "timed out"));
}

/// A kind's least retry delay holds back both kinds of retry; a kind without one keeps the
/// backoff, whose first delay is at most 10 s, and a timeout's retry at once.
#[tokio::test]
async fn min_retry_delay_floors_every_retry() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let plain = TestHandler::idle("test.a");
    let floored = TestHandler {
        min_retry_delay: Duration::from_secs(30),
        ..TestHandler::idle("test.b")
    };
    for err in [
        JobError::Retryable("busy".into()),
        JobError::RetryOnce("timed out".into()),
    ] {
        for (handler, least, most) in [(&plain, 0.0, 10.0), (&floored, 30.0, 30.0)] {
            let id = enqueue(&q, &db.app, job(handler.kind, "floor")).await;
            let j = q
                .claim(&[handler.kind], MIN, 1, i64::MAX)
                .await
                .unwrap()
                .remove(0);
            let before = db_now(&db.app).await;
            assert_eq!(q.fail(&j, &err, handler).await.unwrap(), LeaseStatus::Held);
            let after = db_now(&db.app).await;
            let r = row(&db.app, id).await;
            assert_eq!(r.state, 0, "{r:?}");
            assert!(
                (before + least..=after + most).contains(&r.run_at_s),
                "{} {err:?}: {r:?}",
                handler.kind
            );
            sqlx::query("DELETE FROM jobs WHERE id = $1")
                .bind(id.as_i64())
                .execute(&db.owner)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn permanent_goes_dead() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let handler = TestHandler::idle("test.a");
    let id = enqueue(&q, &db.app, job("test.a", "bad")).await;

    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    let err = JobError::Permanent("unsupported format".into());
    assert_eq!(q.fail(&j, &err, &handler).await.unwrap(), LeaseStatus::Held);
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.attempts), (3, 1), "{r:?}");
    assert!(r.finished && !r.locked);
    assert_eq!(r.last_error.as_deref(), Some("unsupported format"));
    assert_eq!(handler.dead().len(), 1);
    assert!(
        q.claim(&["test.a"], MIN, 1, i64::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    // A dead job cannot be failed or completed again.
    assert_eq!(q.fail(&j, &err, &handler).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(q.complete(&j).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(handler.dead().len(), 1);
}

#[tokio::test]
async fn on_dead_runs_in_same_transaction() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut handler = TestHandler::idle("test.a");
    handler.follow_up = Some(q.clone());
    let id = enqueue(&q, &db.app, job("test.a", "one")).await;

    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    let err = JobError::Permanent("broken".into());
    assert_eq!(q.fail(&j, &err, &handler).await.unwrap(), LeaseStatus::Held);
    // on_dead saw the job already dead, so it ran after the update and before the commit.
    assert_eq!(handler.dead(), vec![(id, "broken".to_owned(), 3)]);
    assert_eq!(
        count(&db.app, "kind = 'test.settled' AND state = 0").await,
        1
    );

    // When on_dead fails, nothing of the failure is kept: the job is still running under its
    // lease, the follow-up job does not exist, and no lock is left behind.
    handler.dead_fails = true;
    let id = enqueue(&q, &db.app, job("test.a", "two")).await;
    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    assert!(q.fail(&j, &err, &handler).await.is_err());
    let r = row(&db.app, id).await;
    assert_eq!((r.state, r.lease_token), (1, j.lease_token), "{r:?}");
    assert!(r.last_error.is_none());
    assert_eq!(count(&db.app, "kind = 'test.settled'").await, 1);
    let mut conn = db.owner.acquire().await.unwrap();
    sqlx::query("SET lock_timeout = '1s'")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET last_error = 'probe' WHERE id = $1")
        .bind(id.as_i64())
        .execute(&mut *conn)
        .await
        .expect("the failed transaction released its row lock");
}

#[tokio::test]
async fn reap_expired() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let ids = [
        enqueue(&q, &db.app, job("test.a", "1")).await,
        enqueue(&q, &db.app, job("test.a", "2")).await,
        enqueue(&q, &db.app, job("test.a", "3")).await,
    ];
    let ready = enqueue(&q, &db.app, job("test.b", "ready")).await;
    assert_eq!(
        q.claim(&["test.a"], MIN, 10, i64::MAX).await.unwrap().len(),
        3
    );
    expire(&db.owner, ids[0]).await;
    expire(&db.owner, ids[2]).await;

    assert_eq!(q.reap_expired().await.unwrap(), 2);
    let states = [
        row(&db.app, ids[0]).await,
        row(&db.app, ids[1]).await,
        row(&db.app, ids[2]).await,
    ];
    assert_eq!(states.each_ref().map(|r| r.state), [0, 1, 0]);
    assert!(!states[0].locked && states[1].locked && !states[2].locked);
    assert!(states[0].run_in_s <= 0.5, "claimable at once");
    assert_eq!(row(&db.app, ready).await.state, 0);
    assert_eq!(q.reap_expired().await.unwrap(), 0);

    // Reaped jobs are claimed again with their attempt counted.
    let again = q.claim(&["test.a"], MIN, 10, i64::MAX).await.unwrap();
    assert_eq!(again.len(), 2);
    assert!(again.iter().all(|j| j.attempt == 2));
}

/// Two claims of different kinds for one owner, started together, never exceed the cap.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_owner_exact_under_race() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut worst = 0;
    for round in 0..20_i64 {
        let owner = 1000 + round;
        for n in 0..5 {
            enqueue(
                &q,
                &db.app,
                owned("test.a", &format!("a{round}-{n}"), owner),
            )
            .await;
            enqueue(
                &q,
                &db.app,
                owned("test.b", &format!("b{round}-{n}"), owner),
            )
            .await;
        }
        let claim = |kind: &'static str| {
            let (q, barrier) = (q.clone(), barrier.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                q.claim(&[kind], MIN, 10, 2).await.unwrap().len()
            })
        };
        let (a, b) = tokio::join!(claim("test.a"), claim("test.b"));
        worst = worst.max(a.unwrap() + b.unwrap());
    }
    assert!(
        worst <= 2,
        "one owner got {worst} running jobs with per_owner 2"
    );
    let over: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT owner_id FROM jobs WHERE state = 1 GROUP BY owner_id HAVING count(*) > 2) o",
    )
    .fetch_one(&db.app)
    .await
    .unwrap();
    assert_eq!(over, 0);
}

/// An owner with a backlog at the head of the queue does not shrink a claim: the places it
/// cannot take go to the next owner.
#[tokio::test]
async fn per_owner_does_not_starve_others() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    for n in 0..50 {
        enqueue(&q, &db.app, owned("test.a", &format!("first{n}"), 1)).await;
    }
    for n in 0..5 {
        enqueue(&q, &db.app, owned("test.a", &format!("second{n}"), 2)).await;
    }
    let got = q.claim(&["test.a"], MIN, 4, 2).await.unwrap();
    let owners: Vec<i64> = got.iter().map(|j| j.owner_id.unwrap().as_i64()).collect();
    assert_eq!(got.len(), 4, "owners {owners:?}");
    assert_eq!(owners.iter().filter(|&&o| o == 1).count(), 2);
    assert_eq!(owners.iter().filter(|&&o| o == 2).count(), 2);
}

/// An on_dead that always fails cannot keep a job alive: after three failed tries the job is
/// dead anyway, with the hook failure in last_error.
#[tokio::test]
async fn on_dead_failing_ends_dead() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut handler = TestHandler::idle("test.a");
    handler.dead_fails = true;
    let id = enqueue(&q, &db.app, job("test.a", "x")).await;
    let err = JobError::Permanent("bad input".into());

    for tries in 1..=3 {
        let j = q
            .claim(&["test.a"], MIN, 1, i64::MAX)
            .await
            .unwrap()
            .remove(0);
        let outcome = q.fail(&j, &err, &handler).await;
        let r = row(&db.app, id).await;
        if tries < 3 {
            assert!(outcome.is_err(), "try {tries}");
            assert_eq!(
                r.state, 1,
                "try {tries}: still running until its lease passes"
            );
            expire(&db.owner, id).await;
            assert_eq!(q.reap_expired().await.unwrap(), 1);
        } else {
            assert_eq!(
                outcome.unwrap(),
                LeaseStatus::Held,
                "the third failure ends it"
            );
            assert_eq!(r.state, 3, "{r:?}");
            assert!(r.finished && !r.locked);
            let last = r.last_error.unwrap();
            assert!(last.starts_with("dead hook failed"), "{last}");
        }
    }
    assert_eq!(handler.dead().len(), 3);
}

/// A panic inside on_dead is caught and counts as an on_dead failure.
#[tokio::test]
async fn on_dead_panic_is_a_failure() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut handler = TestHandler::idle("test.a");
    handler.dead_panics = true;
    let id = enqueue(&q, &db.app, job("test.a", "x")).await;
    let j = q
        .claim(&["test.a"], MIN, 1, i64::MAX)
        .await
        .unwrap()
        .remove(0);
    let outcome = q
        .fail(&j, &JobError::Permanent("bad".into()), &handler)
        .await;
    assert!(outcome.is_err());
    let failures: i32 = sqlx::query_scalar("SELECT dead_hook_failures FROM jobs WHERE id = $1")
        .bind(id.as_i64())
        .fetch_one(&db.app)
        .await
        .unwrap();
    assert_eq!(failures, 1);
    assert_eq!(row(&db.app, id).await.state, 1);
}

/// Purging deletes in batches, each its own statement: while one batch waits on a locked row,
/// the batches before it are already gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_runs_in_batches() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    sqlx::query(
        "INSERT INTO jobs (id, kind, dedup_key, payload, state, finished_at) \
         SELECT 10000000 + g, 'test.old', g::text, '{}', 2, \
                now() - interval '8 days' + g * interval '1 millisecond' \
         FROM generate_series(1, 25000) g",
    )
    .execute(&db.owner)
    .await
    .unwrap();
    // The newest row is in the last batch; holding it makes that batch wait.
    let mut locker = db.owner.acquire().await.unwrap();
    let mut tx = locker.begin().await.unwrap();
    sqlx::query("SELECT id FROM jobs WHERE id = 10025000 FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let purging = tokio::spawn({
        let q = q.clone();
        async move { q.purge_finished(Duration::from_secs(7 * 86_400)).await }
    });
    let watch = db.owner.clone();
    common::wait_until(
        Duration::from_secs(20),
        "the first batches to commit",
        || async { count(&watch, "kind = 'test.old'").await <= 10_000 },
    )
    .await;
    assert!(!purging.is_finished());
    tx.rollback().await.unwrap();
    assert_eq!(purging.await.unwrap().unwrap(), 25_000);
    assert_eq!(count(&db.app, "kind = 'test.old'").await, 0);
}

/// Fairness: an owner flooding the head of the queue cannot hold back other owners. With one
/// owner's 500 jobs first and 80 owners with one job each behind them, every one of the 80 gets
/// a job within 3 claims, the flooding owner never more than its cap.
#[tokio::test]
async fn capped_claims_reach_every_owner() {
    let db = sn_db::db_or_skip!();
    let q = queue(&db);
    let mut conn = db.app.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();
    for n in 0..500 {
        q.enqueue(&mut tx, owned("test.f", &format!("flood{n}"), 1))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let mut tx = conn.begin().await.unwrap();
    for owner in 100..180 {
        q.enqueue(&mut tx, owned("test.f", &format!("o{owner}"), owner))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    let mut served = HashSet::new();
    let mut flood = 0;
    for _ in 0..3 {
        for j in q.claim(&["test.f"], MIN, 100, 2).await.unwrap() {
            match j.owner_id.unwrap().as_i64() {
                1 => flood += 1,
                o => {
                    served.insert(o);
                }
            }
        }
    }
    assert_eq!(flood, 2);
    assert_eq!(served.len(), 80, "served {served:?}");
}
