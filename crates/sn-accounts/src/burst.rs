//! The failed login burst alert (DESIGN 4.4.3, THREAT-MODEL T2).
//!
//! A login refused by the username key of the login rule puts the lowercased name into a bounded,
//! deduplicated set of pending names; that is all the request does, whether or not the user
//! exists. A fixed number of workers drain the set, one name at a time, through the audit
//! transaction of `Accounts::audit_failed_burst`. A name checked within the last hour, known or
//! unknown, is remembered in a bounded cache and does not enter the set again, so a flood for one
//! name costs one check per hour and decoy names cannot hold the workers away from a victim. When
//! the set is full a name is dropped and counted, so a flood of more distinct names than the set
//! holds within its drain time is visible.
//!
//! A check that fails (a database error, or an audit append that finds another node's row ahead
//! of its id and fails at once inside the transaction) is counted in
//! `sn_auth_burst_check_failed_total` and retried by the same worker after a short pause, while
//! the name stays pending so refusals stay no ops. After the last try the name leaves the set
//! unremembered, so the next refusal queues it again: a failed check never marks a name checked.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::{Accounts, Inner};

/// The most names pending at once.
pub(crate) const PENDING_CAPACITY: usize = 4096;
/// The most names remembered as checked within the window.
const RECENT_CAPACITY: usize = PENDING_CAPACITY;
/// Workers draining the pending names.
pub(crate) const WORKERS: usize = 4;
/// A name checked within this window does not enter the set again.
const WINDOW: Duration = Duration::from_secs(3600);
/// How often an idle worker looks whether its accounts service still exists.
const IDLE_POLL: Duration = Duration::from_secs(1);
/// Tries of one check, and the pause before the first retry, doubled for each later one.
const CHECK_TRIES: u32 = 5;
const FIRST_RETRY: Duration = Duration::from_millis(50);

pub(crate) struct BurstQueue {
    state: Mutex<State>,
    notify: Notify,
    pending_gauge: sn_core::Gauge,
    dropped: sn_core::Counter,
    checks: sn_core::Counter,
    failed: sn_core::Counter,
}

#[derive(Default)]
struct State {
    pending: VecDeque<String>,
    /// Names pending or being checked: a refusal for one of them is a no op.
    queued: HashSet<String>,
    recent: HashMap<String, Instant>,
    /// Names in the order they were remembered, with the time, so the oldest leave first.
    recent_order: VecDeque<(String, Instant)>,
}

impl BurstQueue {
    pub(crate) fn new(metrics: &sn_core::Metrics) -> BurstQueue {
        let queue = BurstQueue {
            state: Mutex::new(State::default()),
            notify: Notify::new(),
            pending_gauge: metrics.gauge("sn_auth_burst_pending", &[]),
            dropped: metrics.counter("sn_auth_burst_dropped_total", &[]),
            checks: metrics.counter("sn_auth_burst_checks_total", &[]),
            failed: metrics.counter("sn_auth_burst_check_failed_total", &[]),
        };
        queue.pending_gauge.set(0);
        queue
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The whole work of a refused login: an insert attempt into the pending set. A name checked
    /// within the hour, or already pending, is a no op; a full set drops the name and counts it.
    pub(crate) fn note(&self, username: &str) {
        let name = username.to_ascii_lowercase();
        let now = Instant::now();
        let mut state = self.lock();
        let recent = state
            .recent
            .get(&name)
            .is_some_and(|at| now.duration_since(*at) < WINDOW);
        if recent || state.queued.contains(&name) {
            return;
        }
        if state.pending.len() >= PENDING_CAPACITY {
            drop(state);
            self.dropped.inc();
            return;
        }
        state.queued.insert(name.clone());
        state.pending.push_back(name);
        self.publish(&state);
        drop(state);
        self.notify.notify_one();
    }

    /// Takes the oldest pending name. It stays in `queued` until `finish`, so refusals that
    /// arrive while it is being checked do not queue it again.
    fn pop(&self) -> Option<String> {
        let mut state = self.lock();
        let name = state.pending.pop_front()?;
        self.publish(&state);
        Some(name)
    }

    /// Ends the check of `name`. A completed check is remembered for the window; expired names
    /// leave the cache first, then the oldest while it is full, so it never holds more than its
    /// capacity. A failed check is not remembered, so the next refusal queues the name again.
    fn finish(&self, name: String, checked: bool) {
        let now = Instant::now();
        let mut state = self.lock();
        state.queued.remove(&name);
        if !checked {
            return;
        }
        while let Some((_, at)) = state.recent_order.front() {
            let expired = now.duration_since(*at) >= WINDOW;
            if !expired && state.recent_order.len() < RECENT_CAPACITY {
                break;
            }
            if let Some((old, at)) = state.recent_order.pop_front()
                && state.recent.get(&old) == Some(&at)
            {
                state.recent.remove(&old);
            }
        }
        state.recent.insert(name.clone(), now);
        state.recent_order.push_back((name, now));
    }

    fn publish(&self, state: &State) {
        self.pending_gauge
            .set(i64::try_from(state.pending.len()).unwrap_or(i64::MAX));
    }

    /// Forgets every remembered name, as if the hour had passed.
    #[cfg(test)]
    pub(crate) fn forget_recent(&self) {
        let mut state = self.lock();
        state.recent.clear();
        state.recent_order.clear();
    }
}

/// Starts the workers on the current Tokio runtime. Each holds only a weak reference to the
/// service, so they stop within `IDLE_POLL` once the last `Accounts` handle is dropped.
pub(crate) fn spawn_workers(
    runtime: &tokio::runtime::Handle,
    inner: &Arc<Inner>,
    queue: &Arc<BurstQueue>,
) {
    for _ in 0..WORKERS {
        runtime.spawn(worker(Arc::downgrade(inner), queue.clone()));
    }
}

async fn worker(inner: Weak<Inner>, queue: Arc<BurstQueue>) {
    loop {
        let Some(strong) = inner.upgrade() else {
            return;
        };
        match queue.pop() {
            Some(name) => {
                let accounts = Accounts { inner: strong };
                queue.checks.inc();
                let mut pause = FIRST_RETRY;
                let mut checked = false;
                for attempt in 1..=CHECK_TRIES {
                    match accounts.audit_failed_burst(&name).await {
                        Ok(()) => {
                            checked = true;
                            break;
                        }
                        Err(e) => {
                            queue.failed.inc();
                            tracing::warn!(error = %e, attempt, "a failed login burst could not be audited");
                            if attempt < CHECK_TRIES {
                                tokio::time::sleep(pause).await;
                                pause *= 2;
                            }
                        }
                    }
                }
                queue.finish(name, checked);
            }
            None => {
                drop(strong);
                let _ = tokio::time::timeout(IDLE_POLL, queue.notify.notified()).await;
            }
        }
    }
}
