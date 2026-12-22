//! The open loop of PERFORMANCE section 4: request `i` is due at `start + i / rate`, whatever
//! the server did to the requests before it, and its latency runs from that due time, never
//! from the moment it was actually sent.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hdrhistogram::Histogram;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// The words every timeout error starts with, whichever clock ran out.
pub const TIMED_OUT: &str = "timed out";

/// One run: `rate` requests a second for `warmup` and then `duration`, at most `connections`
/// of them in flight, each given up on `timeout` after the moment it was due.
#[derive(Clone, Debug)]
pub struct Plan {
    pub rate: u64,
    pub warmup: Duration,
    pub duration: Duration,
    pub connections: usize,
    pub timeout: Duration,
}

/// What a run measured. Latencies are microseconds from the due time.
pub struct Outcome {
    /// The successful requests only.
    pub histogram: Histogram<u64>,
    /// The failed requests, each charged from its due time to the moment it failed, so a
    /// storm of timeouts shows as a pile at the timeout.
    pub failed: Histogram<u64>,
    pub ok: u64,
    pub errors: u64,
    /// How many of the errors were requests given up on at the timeout.
    pub timed_out: u64,
    pub first_errors: Vec<String>,
    pub warmup_requests: u64,
    pub max_dispatch_lag: Duration,
    /// Whether the run kept the rate it was asked for, and what it achieved.
    pub pace: Pace,
}

/// A request sent more than this after its due time means the schedule was not kept.
pub const SLIP_BOUND: Duration = Duration::from_secs(1);

/// A run that ends more than this after `warmup + duration` means the schedule was not kept:
/// the answers came in slower than the requests went out.
pub const GRACE: Duration = Duration::from_secs(5);

/// What the run achieved over its measured window, next to what it was asked for. A request
/// is sent when it takes a connection place and starts, so a wait for a place counts as late.
#[derive(Clone, Debug, PartialEq)]
pub struct Pace {
    pub asked_rate: u64,
    /// The requests of the measured window, the warm-up excluded.
    pub measured: u64,
    /// `measured` over the longer of the planned duration and the time the last of them took
    /// to leave: the planned rate when every request left on time, less when some left late.
    pub send_rate: f64,
    /// The same for the time the last of them took to finish.
    pub completion_rate: f64,
    /// From the start of the run, warm-up included, to the end of its last request.
    pub elapsed: Duration,
    pub planned: Duration,
    /// The latest any measured request left after its due time.
    pub max_send_lag: Duration,
    /// Why the schedule was not kept, in a sentence, or `None` when it was.
    pub behind: Option<String>,
}

/// The pace of a run from what it observed. `last_send` and `last_done` are the times the
/// last measured request left and finished, counted from the start of the measured window.
pub fn judge(
    plan: &Plan,
    measured: u64,
    last_send: Duration,
    last_done: Duration,
    elapsed: Duration,
    max_send_lag: Duration,
) -> Pace {
    let rate_over = |span: Duration| {
        let span = span.max(plan.duration).as_secs_f64();
        if span > 0.0 {
            measured as f64 / span
        } else {
            0.0
        }
    };
    let planned = plan.warmup + plan.duration;
    let mut reasons = Vec::new();
    if max_send_lag > SLIP_BOUND {
        reasons.push(format!(
            "requests left up to {:.1} s after their scheduled time, and more than {:.0} s is too late",
            max_send_lag.as_secs_f64(),
            SLIP_BOUND.as_secs_f64()
        ));
    }
    if elapsed > planned + GRACE {
        reasons.push(format!(
            "the run took {:.1} s for a plan of {:.1} s, and more than {:.0} s over is too long",
            elapsed.as_secs_f64(),
            planned.as_secs_f64(),
            GRACE.as_secs_f64()
        ));
    }
    Pace {
        asked_rate: plan.rate,
        measured,
        send_rate: rate_over(last_send),
        completion_rate: rate_over(last_done),
        elapsed,
        planned,
        max_send_lag,
        behind: (!reasons.is_empty()).then(|| reasons.join("; ")),
    }
}

/// Time after the start at which request `index` is due, computed from the index so a rate
/// that does not divide a second collects no rounding error.
pub fn offset_of(index: u64, rate: u64) -> Duration {
    let nanos = u128::from(index) * 1_000_000_000 / u128::from(rate.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// How many requests a span at `rate` holds.
pub fn count_for(rate: u64, span: Duration) -> u64 {
    u64::try_from(u128::from(rate) * span.as_nanos() / 1_000_000_000).unwrap_or(u64::MAX)
}

/// A new histogram of microseconds, 1 us to one hour, three significant digits.
#[allow(clippy::expect_used, reason = "constant bounds that the crate accepts")]
pub fn new_histogram() -> Histogram<u64> {
    Histogram::new_with_bounds(1, 3_600_000_000, 3).expect("1 us to 1 h at 3 digits is valid")
}

/// The latency of a request: from the time it was due to the time it finished. The time it was
/// actually sent has no part in it, so a server that stalls pays for every request it held up.
pub fn charge(due: Instant, finished: Instant) -> Duration {
    finished.saturating_duration_since(due)
}

#[derive(Default)]
struct Tally {
    ok: u64,
    errors: u64,
    timed_out: u64,
    first_errors: Vec<String>,
    /// The latest moment a measured request left and finished, and the longest it waited to
    /// leave after its due time.
    last_send: Option<Instant>,
    last_done: Option<Instant>,
    max_send_lag: Duration,
}

const KEPT_ERRORS: usize = 5;

/// Runs the plan. `send(i)` makes request `i`; its latency is charged from the due time to the
/// moment it finished. A request that learns of its own end only afterwards, as a chat message
/// whose arrival at the other device is seen by another task, returns that moment as `Some`;
/// every other request returns `None` and ends when its future does.
///
/// The dispatcher sleeps until each due time and spawns a task for the request, so it never
/// waits on a response and stays on schedule however slow the server is. The task takes one of
/// `connections` places before it sends, and the wait for a place is part of its latency.
/// A request that has not finished `timeout` after its due time is an error charged that long,
/// the wait for a place included, so a server that never answers ends the run at `warmup`
/// plus `duration` plus `timeout`, never later.
pub async fn run<F, Fut>(plan: &Plan, send: F) -> Outcome
where
    F: Fn(u64) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<Instant>, String>> + Send + 'static,
{
    let warmup_requests = count_for(plan.rate, plan.warmup);
    let total = warmup_requests + count_for(plan.rate, plan.duration);
    let send = Arc::new(send);
    let places = Arc::new(Semaphore::new(plan.connections.max(1)));
    let histogram = Arc::new(Mutex::new(new_histogram()));
    let failed = Arc::new(Mutex::new(new_histogram()));
    let tally = Arc::new(Mutex::new(Tally::default()));
    let mut tasks = JoinSet::new();
    let mut max_lag = Duration::ZERO;
    let start = Instant::now();
    for i in 0..total {
        let due = start + offset_of(i, plan.rate);
        tokio::time::sleep_until(due).await;
        max_lag = max_lag.max(charge(due, Instant::now()));
        let (send, places, histogram, failed, tally) = (
            send.clone(),
            places.clone(),
            histogram.clone(),
            failed.clone(),
            tally.clone(),
        );
        let recorded = i >= warmup_requests;
        let timeout = plan.timeout;
        tasks.spawn(async move {
            let sent = std::sync::OnceLock::new();
            let attempt = async {
                match places.acquire_owned().await {
                    Ok(_place) => {
                        let _ = sent.set(Instant::now());
                        send(i).await
                    }
                    Err(e) => Err(e.to_string()),
                }
            };
            let result: Result<Option<Instant>, String> =
                match tokio::time::timeout_at(due + timeout, attempt).await {
                    Ok(result) => result,
                    Err(_) => Err(format!(
                        "{TIMED_OUT}: no answer {} ms after the request was due",
                        timeout.as_millis()
                    )),
                };
            let now = Instant::now();
            let finished = match &result {
                Ok(Some(at)) => *at,
                _ => now,
            };
            let latency = charge(due, finished);
            if !recorded {
                return;
            }
            // A request given up on while it waited for a place never left: it left late
            // by as much as it waited.
            let left = sent.get().copied().unwrap_or(now);
            let us = u64::try_from(latency.as_micros())
                .unwrap_or(u64::MAX)
                .max(1);
            let mut tally = tally.lock().unwrap_or_else(|e| e.into_inner());
            tally.last_send = tally.last_send.max(Some(left));
            tally.last_done = tally.last_done.max(Some(now));
            tally.max_send_lag = tally.max_send_lag.max(charge(due, left));
            match result {
                Ok(_) => {
                    tally.ok += 1;
                    let mut h = histogram.lock().unwrap_or_else(|e| e.into_inner());
                    h.saturating_record(us);
                }
                Err(e) => {
                    tally.errors += 1;
                    // The client and the socket give up on their own clocks, a moment before
                    // or after this one, so a timeout is told by its words, not by who fired.
                    tally.timed_out += u64::from(e.contains(TIMED_OUT));
                    let mut h = failed.lock().unwrap_or_else(|e| e.into_inner());
                    h.saturating_record(us);
                    if tally.first_errors.len() < KEPT_ERRORS {
                        tally.first_errors.push(e);
                    }
                }
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    let elapsed = start.elapsed();
    let tally = std::mem::take(&mut *tally.lock().unwrap_or_else(|e| e.into_inner()));
    let window = start + offset_of(warmup_requests, plan.rate);
    let since = |at: Option<Instant>| at.map_or(Duration::ZERO, |at| charge(window, at));
    let pace = judge(
        plan,
        tally.ok + tally.errors,
        since(tally.last_send),
        since(tally.last_done),
        elapsed,
        tally.max_send_lag,
    );
    let histogram = std::mem::replace(
        &mut *histogram.lock().unwrap_or_else(|e| e.into_inner()),
        new_histogram(),
    );
    let failed = std::mem::replace(
        &mut *failed.lock().unwrap_or_else(|e| e.into_inner()),
        new_histogram(),
    );
    Outcome {
        histogram,
        failed,
        ok: tally.ok,
        errors: tally.errors,
        timed_out: tally.timed_out,
        first_errors: tally.first_errors,
        warmup_requests,
        max_dispatch_lag: max_lag,
        pace,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;

    /// A timeout no test run reaches.
    const LONG: Duration = Duration::from_secs(3600);

    #[test]
    fn open_loop_schedule_correct() {
        // Request i is due at i / rate: the first at once, the next every 2 ms at 500 a second.
        assert_eq!(offset_of(0, 500), Duration::ZERO);
        assert_eq!(offset_of(1, 500), Duration::from_millis(2));
        assert_eq!(offset_of(60_000, 500), Duration::from_secs(120));
        // The offset is computed from the index, so a rate that does not divide a second
        // collects no rounding error: the third request at 3 a second is due at exactly 1 s.
        assert_eq!(offset_of(3, 3), Duration::from_secs(1));
        assert_eq!(offset_of(1, 3), Duration::from_nanos(333_333_333));
        assert_eq!(count_for(500, Duration::from_secs(120)), 60_000);
        assert_eq!(count_for(10, Duration::from_secs(60)), 600);
        assert_eq!(count_for(5, Duration::ZERO), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn open_loop_sends_on_schedule_whatever_the_handlers_do() {
        let base = Instant::now();
        let seen: Arc<Mutex<Vec<(u64, Duration)>>> = Arc::default();
        let log = seen.clone();
        let plan = Plan {
            rate: 100,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 1_000,
            timeout: LONG,
        };
        // Every handler takes a full second, ten times the gap between two requests.
        let out = run(&plan, move |i| {
            let log = log.clone();
            async move {
                log.lock()
                    .map_err(|e| e.to_string())?
                    .push((i, Instant::now() - base));
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(None)
            }
        })
        .await;
        assert_eq!(out.ok, 100);
        let mut seen = seen.lock().unwrap().clone();
        seen.sort();
        assert_eq!(seen.len(), 100);
        for (i, at) in seen {
            assert_eq!(at, offset_of(i, 100), "request {i} left off schedule");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn coordinated_omission_charged() {
        // One connection and a 500 ms stall in the first request. A closed loop would record
        // one slow request and 99 fast ones. The open loop owes the 55 requests that fell due
        // while the stall lasted, each from its own due time.
        let plan = Plan {
            rate: 100,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 1,
            timeout: LONG,
        };
        let out = run(&plan, |i| async move {
            let took = if i == 0 { 500 } else { 1 };
            tokio::time::sleep(Duration::from_millis(took)).await;
            Ok(None)
        })
        .await;
        assert_eq!(out.ok, 100);
        assert_eq!(out.histogram.len(), 100);
        let over_100ms = (1..100u64)
            .map(|q| out.histogram.value_at_quantile(q as f64 / 100.0))
            .filter(|us| *us > 100_000)
            .count();
        assert!(
            over_100ms >= 35,
            "only {over_100ms} percentiles over 100 ms"
        );
        // The second request was due at 10 ms and could not start before 500 ms.
        assert!(
            out.histogram.max() >= 500_000,
            "max {}",
            out.histogram.max()
        );
        assert!(out.histogram.value_at_quantile(0.90) >= 300_000);
        // A backlog this long is the generator's fault only if it fell behind itself.
        assert_eq!(out.max_dispatch_lag, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn warm_up_requests_are_sent_and_not_recorded() {
        let plan = Plan {
            rate: 10,
            warmup: Duration::from_secs(2),
            duration: Duration::from_secs(1),
            connections: 8,
            timeout: LONG,
        };
        let out = run(&plan, |_| async { Ok(None) }).await;
        assert_eq!(out.warmup_requests, 20);
        assert_eq!(out.ok, 10);
        assert_eq!(out.histogram.len(), 10);
    }

    #[tokio::test(start_paused = true)]
    async fn errors_are_counted_not_timed() {
        let plan = Plan {
            rate: 10,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 8,
            timeout: LONG,
        };
        let out = run(&plan, |i| async move {
            if i % 2 == 0 {
                Err(format!("request {i} refused"))
            } else {
                Ok(None)
            }
        })
        .await;
        assert_eq!((out.ok, out.errors), (5, 5));
        assert_eq!(out.histogram.len(), 5);
        assert_eq!(
            out.first_errors.first().map(String::as_str),
            Some("request 0 refused")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_never_answers_ends_the_run_at_duration_plus_the_timeout() {
        let base = Instant::now();
        let plan = Plan {
            rate: 10,
            warmup: Duration::from_secs(1),
            duration: Duration::from_secs(2),
            connections: 4,
            timeout: Duration::from_secs(3),
        };
        let out = run(&plan, |_| std::future::pending()).await;
        let took = Instant::now() - base;
        // 20 requests are measured and 10 are warm-up. The last was due at 2.9 s, so the run
        // ends at 5.9 s, however many connections were busy waiting.
        assert!(
            took <= Duration::from_millis(5_950),
            "the run took {took:?}"
        );
        assert_eq!((out.ok, out.errors, out.timed_out), (0, 20, 20));
        assert_eq!(out.failed.len(), 20);
        assert!(
            out.first_errors[0].contains("timed out"),
            "{:?}",
            out.first_errors
        );
        // Each is charged from its due time to the moment it was given up on.
        assert!(out.failed.min() >= 2_990_000, "min {}", out.failed.min());
        assert!(out.failed.max() <= 3_010_000, "max {}", out.failed.max());
        assert_eq!(out.histogram.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_request_is_charged_from_its_due_time_in_its_own_histogram() {
        let plan = Plan {
            rate: 10,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 8,
            timeout: LONG,
        };
        let out = run(&plan, |i| async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if i % 2 == 0 {
                Err("refused".to_owned())
            } else {
                Ok(None)
            }
        })
        .await;
        assert_eq!((out.ok, out.errors, out.timed_out), (5, 5, 0));
        assert_eq!(out.histogram.len(), 5);
        assert_eq!(out.failed.len(), 5);
        assert!(out.failed.min() >= 39_900, "min {}", out.failed.min());
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_that_keeps_its_schedule_says_so_and_names_the_rate_it_achieved() {
        let plan = Plan {
            rate: 100,
            warmup: Duration::from_secs(2),
            duration: Duration::from_secs(1),
            connections: 1_000,
            timeout: LONG,
        };
        let out = run(&plan, |_| async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            Ok(None)
        })
        .await;
        let pace = out.pace;
        assert_eq!(pace.behind, None);
        assert_eq!((pace.asked_rate, pace.measured), (100, 100));
        assert!(
            (99.0..=101.0).contains(&pace.send_rate),
            "{}",
            pace.send_rate
        );
        assert!(
            (99.0..=101.0).contains(&pace.completion_rate),
            "{}",
            pace.completion_rate
        );
        assert!(
            pace.elapsed <= Duration::from_millis(3_010),
            "{:?}",
            pace.elapsed
        );
        assert_eq!(pace.planned, Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_that_falls_behind_says_so_and_names_the_rate_it_achieved() {
        // One connection and 100 ms a request is a server of 10 a second asked for 100 a second.
        let plan = Plan {
            rate: 100,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 1,
            timeout: LONG,
        };
        let out = run(&plan, |_| async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(None)
        })
        .await;
        // The latencies are honest: the last request waited most of ten seconds.
        assert_eq!(out.ok, 100);
        assert!(
            out.histogram.max() >= 8_900_000,
            "max {}",
            out.histogram.max()
        );
        let pace = out.pace;
        assert!((9.5..=10.5).contains(&pace.send_rate), "{}", pace.send_rate);
        assert!(
            (9.5..=10.5).contains(&pace.completion_rate),
            "{}",
            pace.completion_rate
        );
        assert!(
            pace.elapsed >= Duration::from_millis(9_900),
            "{:?}",
            pace.elapsed
        );
        assert!(pace.max_send_lag >= Duration::from_millis(8_900));
        let why = pace.behind.expect("the run was behind");
        assert!(why.contains("after their scheduled time"), "{why}");
        assert!(why.contains("the run took"), "{why}");
    }

    #[test]
    fn the_bounds_of_a_schedule_that_was_kept() {
        let plan = Plan {
            rate: 10,
            warmup: Duration::from_secs(2),
            duration: Duration::from_secs(10),
            connections: 8,
            timeout: LONG,
        };
        let at = |lag: Duration, elapsed: Duration| {
            judge(
                &plan,
                100,
                Duration::from_secs(10),
                Duration::from_secs(10),
                elapsed,
                lag,
            )
        };
        let planned = Duration::from_secs(12);
        assert_eq!(at(SLIP_BOUND, planned + GRACE).behind, None);
        let slipped = at(SLIP_BOUND + Duration::from_millis(1), planned);
        assert!(
            slipped
                .behind
                .unwrap()
                .contains("after their scheduled time")
        );
        let late = at(Duration::ZERO, planned + GRACE + Duration::from_millis(1));
        assert!(late.behind.unwrap().contains("the run took"));
        // Sent in 20 s instead of 10: the rate achieved is half the one asked for.
        let slow = judge(
            &plan,
            100,
            Duration::from_secs(20),
            Duration::from_secs(25),
            Duration::from_secs(27),
            Duration::ZERO,
        );
        assert_eq!((slow.send_rate, slow.completion_rate), (5.0, 4.0));
        // Nothing measured is no rate, not a division by zero.
        let none = judge(
            &plan,
            0,
            Duration::ZERO,
            Duration::ZERO,
            planned,
            Duration::ZERO,
        );
        assert_eq!((none.send_rate, none.completion_rate), (0.0, 0.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_may_name_the_moment_it_finished() {
        // The chat run learns a message arrived from another task, so the future ends later
        // than the arrival; the latency runs to the arrival.
        let plan = Plan {
            rate: 10,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections: 8,
            timeout: LONG,
        };
        let out = run(&plan, |_| async {
            let arrived = Instant::now() + Duration::from_millis(7);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(Some(arrived))
        })
        .await;
        assert_eq!(out.histogram.len(), 10);
        assert!(out.histogram.max() < 7_100, "max {}", out.histogram.max());
        assert!(out.histogram.min() >= 6_900, "min {}", out.histogram.min());
    }
}
