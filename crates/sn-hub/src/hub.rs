//! The registry of open sockets: whose each one is, the caps, the bounded queue each socket
//! drains once it has said hello, and the one clock that checks every socket's session.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv6Addr};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use futures_util::FutureExt;
use sn_core::{BoxFut, Counter, Gauge, Id, Metrics};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Utf8Bytes;

use crate::{
    CloseCode, HELLO_ALONE, HELLO_CHECK_WINDOW, MAX_CONNECTIONS_PER_ADDRESS,
    MAX_CONNECTIONS_PER_USER, MAX_SOCKETS_PER_SESSION, MAX_WAITING_PER_USER, PING_EVERY,
    QUEUE_BYTES, QUEUE_FRAMES, SERVER_FRAME_MAX_BYTES, SESSION_CHECK_TIMEOUT, ServerFrame,
    UNCONFIRMED_SPREAD,
};

/// Given session ids, answers those that have ended and why, in one query with `= ANY`. The hub
/// asks it for the sessions of the hellos of each [`crate::HELLO_CHECK_WINDOW`] before their
/// `ready` (a lone hello after [`crate::HELLO_ALONE`]), one hello check at a time, then every
/// [`PING_EVERY`] for the sessions of all sockets past hello, in one call. An `Err`, a panic, or no answer within
/// [`SESSION_CHECK_TIMEOUT`] closes nobody: it is counted, warned about at most once a minute, and
/// the next answered check covers the sockets it missed. While the clock's check fails, a socket
/// no answered check has confirmed for `hub.unconfirmed_close_minutes` is closed with 1013, at
/// a moment of its own (see [`HubConfig`]).
pub type SessionCheck =
    Arc<dyn Fn(Vec<Id>) -> BoxFut<'static, Result<Vec<(Id, EndReason)>, String>> + Send + Sync>;

/// Why the session check found a session ended, which picks the socket's close code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Ended, expired, idle, gone or its user not active: 4002, the client signs in.
    Ended,
    /// Its account is pending deletion: 4005, the client goes to the restore page.
    AccountPending,
}

impl EndReason {
    fn code(self) -> CloseCode {
        match self {
            EndReason::Ended => CloseCode::SESSION_ENDED,
            EndReason::AccountPending => CloseCode::ACCOUNT_PENDING,
        }
    }
}

/// The sessions an answered check found ended, with the reason of each.
type Ended = HashMap<Id, EndReason>;

/// A frame serialized once, whatever the number of sockets it goes to, with its `t`.
#[derive(Clone)]
pub(crate) struct Out {
    pub(crate) text: Utf8Bytes,
    pub(crate) t: &'static str,
}

impl Out {
    fn encode(frame: &ServerFrame) -> Option<Out> {
        match serde_json::to_string(frame) {
            Ok(text) => Some(Out {
                text: Utf8Bytes::from(text),
                t: frame.name(),
            }),
            Err(e) => {
                tracing::error!(error = %e, t = frame.name(), "a server frame did not serialize");
                None
            }
        }
    }
}

/// What the wiring configures, checked: 1 to 1,000,000 sockets, 1 minute to 24 hours.
#[derive(Clone, Copy, Debug)]
pub struct HubConfig {
    max_connections: usize,
    unconfirmed_close: Duration,
}

impl HubConfig {
    /// `max_connections`: sockets in the whole hub, past which the upgrade answers 503; one
    /// client address may hold a tenth of it. `unconfirmed_close_minutes`
    /// (`hub.unconfirmed_close_minutes`): how long a socket stays open while no answered check
    /// confirms its session. Zero for either is refused (no socket could open, or every healthy
    /// socket would close at once), and so is more than a million sockets or a day.
    pub fn new(
        max_connections: usize,
        unconfirmed_close_minutes: u64,
    ) -> Result<HubConfig, String> {
        if !(1..=MAX_HUB_CONNECTIONS).contains(&max_connections) {
            return Err("hub max_connections must be between 1 and 1,000,000".to_owned());
        }
        if !(1..=MAX_UNCONFIRMED_CLOSE_MINUTES).contains(&unconfirmed_close_minutes) {
            return Err(
                "hub.unconfirmed_close_minutes must be between 1 and 1,440 (24 hours)".to_owned(),
            );
        }
        Ok(HubConfig {
            max_connections,
            unconfirmed_close: Duration::from_secs(unconfirmed_close_minutes * 60),
        })
    }

    pub fn max_connections(&self) -> usize {
        self.max_connections
    }

    pub fn unconfirmed_close(&self) -> Duration {
        self.unconfirmed_close
    }
}

/// The most sockets [`HubConfig::new`] takes.
const MAX_HUB_CONNECTIONS: usize = 1_000_000;
/// The longest unconfirmed limit [`HubConfig::new`] takes: a day.
const MAX_UNCONFIRMED_CLOSE_MINUTES: u64 = 24 * 60;

impl Default for HubConfig {
    fn default() -> HubConfig {
        HubConfig {
            max_connections: crate::DEFAULT_MAX_CONNECTIONS,
            unconfirmed_close: crate::DEFAULT_UNCONFIRMED_CLOSE,
        }
    }
}

/// The sockets of this process. Cloning shares them.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

struct Inner {
    public_origin: String,
    max_connections: usize,
    unconfirmed_close: Duration,
    /// Sockets one client address may hold in all, a tenth of `max_connections`.
    max_per_address: usize,
    check: SessionCheck,
    metrics: Metrics,
    queue_full: Counter,
    too_big: Counter,
    check_failed: Counter,
    check_panicked: Counter,
    /// Warnings about failed checks, at most one a minute.
    check_warned: Counter,
    /// Whether the clock's last check, which covers every active session, failed: only then
    /// are unconfirmed sockets closed, each at its own moment, and its next answer stops the
    /// closes. A hello's check confirms the sessions it asked about and leaves this alone, so a
    /// database that answers small queries only never bunches the closes.
    failing: AtomicBool,
    /// Rounds of the clock a test asks to panic.
    #[cfg(test)]
    tick_panics: AtomicUsize,
    /// Hello checks after which a test asks the checker to panic.
    #[cfg(test)]
    hello_panics: AtomicUsize,
    connections: Gauge,
    registry: Mutex<Registry>,
    /// Socket tasks not yet ended, `on_disconnect` included; `close_all` waits for zero.
    tasks: watch::Sender<usize>,
    ticking: AtomicBool,
    /// Whether a check of the clock is in flight: at most one is.
    clock_checking: AtomicBool,
    /// Times the clock ended while its hub lived and was started again.
    clock_restarts: Counter,
    /// The hellos waiting for the next shared check, and whether a task runs the checks.
    hellos: Mutex<Hellos>,
    /// When a failed check was last warned about.
    warned: Mutex<Option<Instant>>,
}

/// A check's answer: the ended sessions, or None when it failed or took too long.
type Answer = Arc<Option<Ended>>;

/// The hellos not yet in a check, and whether the one task that runs hello checks, one at a
/// time, is alive: waiting out a window, checking, or about to take the next batch.
#[derive(Default)]
struct Hellos {
    next: Option<HelloBatch>,
    checking: bool,
}

/// The sessions of the hellos waiting for one check, and the sender of its answer.
type HelloBatch = (BTreeSet<Id>, watch::Sender<Option<Answer>>);

#[derive(Default)]
struct Registry {
    next: u64,
    closing: bool,
    conns: HashMap<u64, Conn>,
    /// Every socket of a user, and of a session, oldest first; the caps count those past
    /// `on_connect` and those not yet past hello apart.
    users: HashMap<Id, Vec<u64>>,
    sessions: HashMap<Id, Vec<u64>>,
    /// The sockets that said hello with a device and are not told to close, from the hello on:
    /// `close_device` reaches a socket whose `on_connect` is still running.
    devices: HashMap<Id, Vec<u64>>,
    /// Sockets per address key: all of them, and those not yet past `on_connect`.
    addresses: HashMap<IpAddr, AddressCount>,
}

#[derive(Default)]
struct AddressCount {
    total: usize,
    waiting: usize,
}

struct Conn {
    user_id: Id,
    session_id: Id,
    /// The address key it counts toward, None when the client address is unknown.
    address: Option<IpAddr>,
    /// Past `on_connect`: it counts toward the user's and the session's caps from then on, and no
    /// longer toward the caps on sockets that wait.
    activated: bool,
    /// 0 while the socket may stay open, else the code its task is to close with.
    close: watch::Sender<u16>,
    /// The device its hello named.
    device_id: Option<Id>,
    /// When a check last confirmed its session; the session layer did at the upgrade.
    confirmed: Instant,
    /// Set by hello, cleared when the socket is told to close.
    active: Option<Active>,
}

struct Active {
    tx: mpsc::Sender<Out>,
    queued: Arc<AtomicUsize>,
}

/// A socket's side of its queue: the frames, and the bytes of those not yet written.
pub(crate) struct Queue {
    pub(crate) rx: mpsc::Receiver<Out>,
    queued: Arc<AtomicUsize>,
}

impl Queue {
    /// Called once a frame taken from the queue has been written or dropped.
    pub(crate) fn done(&self, out: &Out) {
        self.queued.fetch_sub(out.text.len(), Ordering::Relaxed);
    }
}

/// Why an upgrade was refused before it happened.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// `close_all` has run, or the hub holds its maximum of sockets: 503.
    Unavailable,
    /// A per user or per address cap: 429.
    Full,
}

/// A socket's place in the registry. Dropping it removes the socket from every index, so a task
/// that ends any way at all, a panic included, leaves no trace.
pub(crate) struct Slot {
    hub: Hub,
    id: u64,
    pub(crate) close: watch::Receiver<u16>,
    task: Option<TaskGuard>,
}

impl Slot {
    /// Leaves the registry and keeps only the count of the task, for its `on_disconnect`.
    pub(crate) fn leave(mut self) -> Option<TaskGuard> {
        self.task.take()
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.hub.remove(self.id);
    }
}

/// One socket task in `Hub::close_all`'s count, until it is dropped.
pub(crate) struct TaskGuard {
    hub: Hub,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.hub
            .inner
            .tasks
            .send_modify(|n| *n = n.saturating_sub(1));
    }
}

fn lock(m: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The address a cap counts against: an IPv6 address counts as its /64, because one subscriber
/// holds a whole /64.
pub(crate) fn address_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

fn unlink(index: &mut HashMap<Id, Vec<u64>>, key: Id, id: u64) {
    if let Some(ids) = index.get_mut(&key) {
        ids.retain(|x| *x != id);
        if ids.is_empty() {
            index.remove(&key);
        }
    }
}

impl Registry {
    /// Tells a socket to close with `code` and stops its deliveries at once. The first code wins.
    fn kill(&mut self, id: u64, code: CloseCode) -> bool {
        let Some(conn) = self.conns.get_mut(&id) else {
            return false;
        };
        let first = conn.close.send_if_modified(|c| {
            let first = *c == 0;
            if first {
                *c = code.0;
            }
            first
        });
        conn.active = None;
        if let Some(device) = conn.device_id {
            unlink(&mut self.devices, device, id);
        }
        first
    }

    /// The sockets among `ids` past `on_connect` and not told to close, oldest first.
    fn active(&self, ids: Option<&Vec<u64>>) -> Vec<u64> {
        ids.map(|ids| {
            ids.iter()
                .copied()
                .filter(|id| self.conns.get(id).is_some_and(|c| c.active.is_some()))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Makes room for one more active socket of `session` of `user`: a session at its share
    /// gives up its own oldest. With the user at the cap, a session takes a place from another
    /// session only while that one holds at least two more than its own; otherwise it closes
    /// its own oldest; a session holding none takes from the largest. The largest holds the
    /// most, a tie going to the session whose newest socket is the most recent.
    fn make_room(&mut self, user: Id, session: Id) {
        let own = self.active(self.sessions.get(&session));
        let victim = if own.len() >= MAX_SOCKETS_PER_SESSION {
            own.first().copied()
        } else {
            let all = self.active(self.users.get(&user));
            if all.len() < MAX_CONNECTIONS_PER_USER {
                return;
            }
            let mut by_session: HashMap<Id, Vec<u64>> = HashMap::new();
            for id in all {
                if let Some(c) = self.conns.get(&id) {
                    by_session.entry(c.session_id).or_default().push(id);
                }
            }
            // The most sockets, then the most recent newest socket; ids grow with time.
            let largest = by_session
                .into_values()
                .max_by_key(|ids| (ids.len(), ids.last().copied()))
                .unwrap_or_default();
            if own.is_empty() || largest.len() > own.len() + 1 {
                largest.first().copied()
            } else {
                own.first().copied()
            }
        };
        if let Some(victim) = victim {
            self.kill(victim, CloseCode::SUPERSEDED);
        }
    }

    /// Takes a socket out of the address counts: all of it when it leaves, the waiting part when
    /// it becomes active.
    fn uncount_address(&mut self, id: u64, leaving: bool) {
        let Some(conn) = self.conns.get(&id) else {
            return;
        };
        let (Some(address), waiting) = (conn.address, !conn.activated) else {
            return;
        };
        if let Some(n) = self.addresses.get_mut(&address) {
            if waiting {
                n.waiting = n.waiting.saturating_sub(1);
            }
            if leaving {
                n.total = n.total.saturating_sub(1);
            }
            if n.total == 0 {
                self.addresses.remove(&address);
            }
        }
    }

    fn kill_where(&mut self, code: CloseCode, mut pick: impl FnMut(&Conn) -> bool) -> usize {
        let ids: Vec<u64> = self
            .conns
            .iter()
            .filter(|(_, c)| pick(c))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter().filter(|id| self.kill(*id, code)).count()
    }
}

impl Hub {
    /// `session_check` is required: without it a socket would outlive the session it was opened
    /// with.
    pub fn new(
        metrics: Metrics,
        public_origin: &str,
        session_check: SessionCheck,
        config: HubConfig,
    ) -> Hub {
        let max_connections = config.max_connections;
        let connections = metrics.gauge("sn_ws_connections", &[]);
        connections.set(0);
        Hub {
            inner: Arc::new(Inner {
                public_origin: public_origin.to_owned(),
                max_connections,
                unconfirmed_close: config.unconfirmed_close,
                max_per_address: (max_connections / 10).max(1),
                check: session_check,
                queue_full: metrics.counter("sn_ws_queue_full_total", &[]),
                too_big: metrics.counter("sn_ws_frames_too_big_total", &[]),
                check_failed: metrics.counter("sn_ws_session_check_failures_total", &[]),
                check_panicked: metrics.counter("sn_ws_session_check_panics_total", &[]),
                check_warned: metrics.counter("sn_ws_session_check_warnings_total", &[]),
                clock_restarts: metrics.counter("sn_ws_clock_restarts_total", &[]),
                failing: AtomicBool::new(false),
                #[cfg(test)]
                tick_panics: AtomicUsize::new(0),
                #[cfg(test)]
                hello_panics: AtomicUsize::new(0),
                metrics,
                connections,
                registry: Mutex::new(Registry::default()),
                tasks: watch::Sender::new(0),
                ticking: AtomicBool::new(false),
                clock_checking: AtomicBool::new(false),
                hellos: Mutex::new(Hellos::default()),
                warned: Mutex::new(None),
            }),
        }
    }

    /// Queues `frame` on every socket of the device; false when none took it: offline, queue
    /// full and the socket closed, or a frame over [`SERVER_FRAME_MAX_BYTES`].
    pub fn send_to_device(&self, device_id: Id, frame: ServerFrame) -> bool {
        let Some(out) = self.encode(&frame) else {
            return false;
        };
        let mut reg = lock(&self.inner.registry);
        let ids = reg.devices.get(&device_id).cloned().unwrap_or_default();
        let mut reached = false;
        for id in ids {
            reached |= self.deliver(&mut reg, id, &out);
        }
        reached
    }

    /// Queues `frame` on every socket of the user that has said hello; returns how many took it.
    pub fn send_to_user(&self, user_id: Id, frame: ServerFrame) -> usize {
        let Some(out) = self.encode(&frame) else {
            return 0;
        };
        let mut reg = lock(&self.inner.registry);
        let ids = reg.users.get(&user_id).cloned().unwrap_or_default();
        ids.into_iter()
            .filter(|id| self.deliver(&mut reg, *id, &out))
            .count()
    }

    /// True when the user holds a socket that has said hello and is not closing.
    pub fn online(&self, user_id: Id) -> bool {
        let reg = lock(&self.inner.registry);
        reg.users.get(&user_id).is_some_and(|ids| {
            ids.iter()
                .any(|id| reg.conns.get(id).is_some_and(|c| c.active.is_some()))
        })
    }

    pub fn device_online(&self, device_id: Id) -> bool {
        let reg = lock(&self.inner.registry);
        reg.devices.get(&device_id).is_some_and(|ids| {
            ids.iter()
                .any(|id| reg.conns.get(id).is_some_and(|c| c.active.is_some()))
        })
    }

    /// Every socket upgraded and not yet out of the registry, whether or not it has said hello.
    pub fn connection_count(&self) -> usize {
        lock(&self.inner.registry).conns.len()
    }

    /// Closes at once, with 4002, every socket opened with the session; for the places the
    /// server ends a session itself. Returns the sockets told.
    pub fn close_session(&self, session_id: Id) -> usize {
        lock(&self.inner.registry)
            .kill_where(CloseCode::SESSION_ENDED, |c| c.session_id == session_id)
    }

    /// Closes at once, with 4002, every socket of the user (all their sessions ended).
    pub fn close_user(&self, user_id: Id) -> usize {
        self.close_user_with(user_id, CloseCode::SESSION_ENDED)
    }

    /// Closes at once, with `code`, every socket of the user, waiting ones included; a deletion
    /// request passes [`CloseCode::ACCOUNT_PENDING`].
    pub fn close_user_with(&self, user_id: Id, code: CloseCode) -> usize {
        lock(&self.inner.registry).kill_where(code, |c| c.user_id == user_id)
    }

    /// Closes every socket that said hello with the device, with `code`, whether or not its
    /// `on_connect` has answered.
    pub fn close_device(&self, device_id: Id, code: CloseCode) -> usize {
        let mut reg = lock(&self.inner.registry);
        let ids = reg.devices.get(&device_id).cloned().unwrap_or_default();
        ids.into_iter().filter(|id| reg.kill(*id, code)).count()
    }

    /// For shutdown, before the server's drain: refuses new upgrades (503), tells every socket
    /// to close with 1001, and waits until every socket task has ended, `on_disconnect`
    /// included, or `grace` has passed. A task ends at most [`crate::CLOSE_GRACE`] plus
    /// [`crate::DRAIN_LIMIT`] plus [`crate::ON_DISCONNECT_TIMEOUT`] after it is told. Returns the
    /// tasks still running.
    pub async fn close_all(&self, grace: Duration) -> usize {
        {
            let mut reg = lock(&self.inner.registry);
            reg.closing = true;
            reg.kill_where(CloseCode::GOING_AWAY, |_| true);
        }
        let mut tasks = self.inner.tasks.subscribe();
        let _ = tokio::time::timeout(grace, tasks.wait_for(|n| *n == 0)).await;
        drop(tasks);
        *self.inner.tasks.borrow()
    }

    pub(crate) fn public_origin(&self) -> &str {
        &self.inner.public_origin
    }

    /// Counts and logs a panic a handler call made, which the socket's task caught.
    pub(crate) fn handler_panicked(&self, handler: &'static str, user_id: Id) {
        self.inner
            .metrics
            .counter("sn_ws_handler_panics_total", &[("handler", handler)])
            .inc();
        tracing::error!(user_id = %user_id, handler, "a WebSocket handler panicked");
    }

    pub(crate) fn sent(&self, t: &'static str) {
        self.inner
            .metrics
            .counter("sn_ws_frames_sent_total", &[("t", t)])
            .inc();
    }

    pub(crate) fn encode(&self, frame: &ServerFrame) -> Option<Out> {
        let out = Out::encode(frame)?;
        if out.text.len() > SERVER_FRAME_MAX_BYTES {
            self.inner.too_big.inc();
            tracing::warn!(
                t = out.t,
                bytes = out.text.len(),
                "a server frame over 1 MiB was refused"
            );
            return None;
        }
        Some(out)
    }

    /// Takes a place for a socket under every cap. `address` is None when the client address is
    /// not known (a proxy that sent none), and then no per address cap applies.
    pub(crate) fn reserve(
        &self,
        user_id: Id,
        session_id: Id,
        address: Option<IpAddr>,
    ) -> Result<Slot, Refusal> {
        let address = address.map(address_key);
        let mut reg = lock(&self.inner.registry);
        if reg.closing || reg.conns.len() >= self.inner.max_connections {
            return Err(Refusal::Unavailable);
        }
        if let Some(address) = address
            && let Some(n) = reg.addresses.get(&address)
            && (n.waiting >= MAX_CONNECTIONS_PER_ADDRESS || n.total >= self.inner.max_per_address)
        {
            return Err(Refusal::Full);
        }
        // Sockets that wait for hello or on_connect evict nobody and are bounded apart; the
        // user's cap is kept when one of them becomes active.
        let waiting = |ids: Option<&Vec<u64>>| {
            ids.map_or(0, |ids| {
                ids.iter()
                    .filter(|id| reg.conns.get(id).is_some_and(|c| !c.activated))
                    .count()
            })
        };
        if waiting(reg.sessions.get(&session_id)) >= MAX_SOCKETS_PER_SESSION
            || waiting(reg.users.get(&user_id)) >= MAX_WAITING_PER_USER
        {
            return Err(Refusal::Full);
        }
        reg.next += 1;
        let id = reg.next;
        let (close, close_rx) = watch::channel(0);
        reg.conns.insert(
            id,
            Conn {
                user_id,
                session_id,
                address,
                activated: false,
                close,
                device_id: None,
                confirmed: Instant::now(),
                active: None,
            },
        );
        reg.users.entry(user_id).or_default().push(id);
        reg.sessions.entry(session_id).or_default().push(id);
        if let Some(address) = address {
            let n = reg.addresses.entry(address).or_default();
            n.total += 1;
            n.waiting += 1;
        }
        self.counted(&reg);
        self.inner.tasks.send_modify(|n| *n += 1);
        Ok(Slot {
            hub: self.clone(),
            id,
            close: close_rx,
            task: Some(TaskGuard { hub: self.clone() }),
        })
    }

    /// Asks whether one socket's session is live before `ready`, in the check shared by the
    /// hellos of one [`HELLO_CHECK_WINDOW`]. The close code when it has ended: 4002, or 4005 for
    /// an account pending deletion. A failed or slow check lets the socket in: the session layer
    /// read the session at the upgrade, and the next answered check covers it.
    pub(crate) async fn check_one(&self, session_id: Id) -> Option<CloseCode> {
        let mut answer = {
            let mut hellos = self
                .inner
                .hellos
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match hellos.next.as_mut() {
                Some((sessions, tx)) => {
                    sessions.insert(session_id);
                    tx.subscribe()
                }
                None => {
                    let (tx, rx) = watch::channel(None);
                    hellos.next = Some((BTreeSet::from([session_id]), tx));
                    if !hellos.checking {
                        hellos.checking = true;
                        tokio::spawn(self.clone().check_hellos());
                    }
                    rx
                }
            }
        };
        // None when the check failed, took too long or its answer was lost: the socket is let
        // in, and the clock's next answered check covers it.
        let answer = answer
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|answer| answer.clone());
        match answer.as_deref() {
            Some(Some(ended)) => ended.get(&session_id).map(|why| why.code()),
            _ => None,
        }
    }

    /// Runs the hello checks, one at a time. The first batch is asked after [`HELLO_ALONE`] when
    /// its first hello's session is still the only one waiting, else once the window has
    /// passed. Hellos that come while a check runs make the next batch, asked as soon as that
    /// check ends, answered or not, so a stalled database holds one hello check, never one per
    /// window.
    async fn check_hellos(self) {
        // Should this task end any way but by finding no batch, the batch it left queued is
        // dropped unanswered, which lets its hellos in as on a failed check (see `check_one`),
        // and the next hello starts another task.
        struct Done(Hub, bool);
        impl Drop for Done {
            fn drop(&mut self) {
                if self.1 {
                    let stranded = {
                        let mut hellos = self.0.lock_hellos();
                        hellos.checking = false;
                        hellos.next.take()
                    };
                    drop(stranded);
                }
            }
        }
        let mut done = Done(self.clone(), true);
        tokio::time::sleep(HELLO_ALONE).await;
        let alone = self
            .lock_hellos()
            .next
            .as_ref()
            .is_some_and(|(sessions, _)| sessions.len() == 1);
        if !alone {
            tokio::time::sleep(HELLO_CHECK_WINDOW.saturating_sub(HELLO_ALONE)).await;
        }
        loop {
            let taken = {
                let mut hellos = self.lock_hellos();
                let taken = hellos.next.take();
                if taken.is_none() {
                    hellos.checking = false;
                }
                taken
            };
            let Some((sessions, tx)) = taken else {
                done.1 = false;
                return;
            };
            let answer = self.run_check(sessions.iter().copied().collect()).await;
            if let Some(ended) = &answer {
                self.confirm(&sessions, ended);
            }
            tx.send_replace(Some(Arc::new(answer)));
            #[cfg(test)]
            injected_panic(&self.inner.hello_panics, "the hello checker");
        }
    }

    fn lock_hellos(&self) -> MutexGuard<'_, Hellos> {
        self.inner
            .hellos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells a socket its own task decided to end to close with `code`, so it takes no frame
    /// and counts as offline from now on, not only once it has left.
    pub(crate) fn stop(&self, slot: &Slot, code: CloseCode) {
        lock(&self.inner.registry).kill(slot.id, code);
    }

    /// Records the device a socket's hello named, before `on_connect` runs.
    pub(crate) fn hello(&self, slot: &Slot, device_id: Option<Id>) {
        let mut reg = lock(&self.inner.registry);
        let Some(conn) = reg.conns.get_mut(&slot.id) else {
            return;
        };
        if *conn.close.borrow() != 0 {
            return;
        }
        conn.device_id = device_id;
        if let Some(device) = device_id {
            reg.devices.entry(device).or_default().push(slot.id);
        }
    }

    /// Marks a socket as past hello and gives it its queue; None when it was told to close.
    pub(crate) fn activate(&self, slot: &Slot) -> Option<Queue> {
        let mut reg = lock(&self.inner.registry);
        let conn = reg.conns.get(&slot.id)?;
        if *conn.close.borrow() != 0 {
            return None;
        }
        let (user, session) = (conn.user_id, conn.session_id);
        reg.make_room(user, session);
        reg.uncount_address(slot.id, false);
        let conn = reg.conns.get_mut(&slot.id)?;
        conn.activated = true;
        let (tx, rx) = mpsc::channel(QUEUE_FRAMES);
        let queued = Arc::new(AtomicUsize::new(0));
        conn.active = Some(Active {
            tx,
            queued: queued.clone(),
        });
        drop(reg);
        self.start_ticking();
        Some(Queue { rx, queued })
    }

    /// Queues `out` on one socket. A queue full by count or by bytes closes the socket with 4001.
    fn deliver(&self, reg: &mut Registry, id: u64, out: &Out) -> bool {
        let Some(active) = reg.conns.get(&id).and_then(|c| c.active.as_ref()) else {
            return false;
        };
        let len = out.text.len();
        let full = if active.queued.load(Ordering::Relaxed).saturating_add(len) > QUEUE_BYTES {
            true
        } else {
            // Counted before the send, so the task never subtracts bytes not yet added.
            active.queued.fetch_add(len, Ordering::Relaxed);
            match active.tx.try_send(out.clone()) {
                Ok(()) => return true,
                Err(e) => {
                    active.queued.fetch_sub(len, Ordering::Relaxed);
                    matches!(e, mpsc::error::TrySendError::Full(_))
                }
            }
        };
        if full {
            self.inner.queue_full.inc();
            reg.kill(id, CloseCode::QUEUE_FULL);
        }
        false
    }

    fn remove(&self, id: u64) {
        let mut reg = lock(&self.inner.registry);
        reg.kill(id, CloseCode::GOING_AWAY);
        reg.uncount_address(id, true);
        if let Some(conn) = reg.conns.remove(&id) {
            unlink(&mut reg.users, conn.user_id, id);
            unlink(&mut reg.sessions, conn.session_id, id);
        }
        self.counted(&reg);
    }

    fn counted(&self, reg: &Registry) {
        self.inner
            .connections
            .set(i64::try_from(reg.conns.len()).unwrap_or(i64::MAX));
    }

    /// The session check with its time bound; None when it failed or took too long.
    /// A panic in the check, in the call or in its future, is caught and counts as a failure,
    /// so the hub's clock never dies with it.
    async fn run_check(&self, sessions: Vec<Id>) -> Option<Ended> {
        let check = self.inner.check.clone();
        let call = AssertUnwindSafe(async move { check(sessions).await }).catch_unwind();
        match tokio::time::timeout(SESSION_CHECK_TIMEOUT, call).await {
            Ok(Ok(Ok(ended))) => Some(ended.into_iter().collect()),
            Ok(Ok(Err(e))) => {
                self.check_failed(&e);
                None
            }
            Ok(Err(_)) => {
                self.inner.check_panicked.inc();
                self.check_failed("the check panicked");
                None
            }
            Err(_) => {
                self.check_failed("no answer within its limit");
                None
            }
        }
    }

    /// Counts a failed check; warns at most once a minute, so an outage does not flood the log.
    fn check_failed(&self, why: &str) {
        self.inner.check_failed.inc();
        let now = Instant::now();
        let mut warned = self
            .inner
            .warned
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if warned.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(60)) {
            *warned = Some(now);
            self.inner.check_warned.inc();
            tracing::warn!(
                error = why,
                "the session check failed; open sockets stay open until the next answered check, \
                 at most hub.unconfirmed_close_minutes"
            );
        }
    }

    /// Starts the hub's clock on the first socket past hello: from then on, every
    /// [`PING_EVERY`], one check covers every socket past hello.
    fn start_ticking(&self) {
        if self.inner.ticking.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(tick(weak, false));
    }

    /// Marks the sockets of the sessions an answered check found live as confirmed now.
    fn confirm(&self, asked: &BTreeSet<Id>, ended: &Ended) {
        let now = Instant::now();
        let mut reg = lock(&self.inner.registry);
        for conn in reg.conns.values_mut() {
            if asked.contains(&conn.session_id) && !ended.contains_key(&conn.session_id) {
                conn.confirmed = now;
            }
        }
    }

    /// While the clock's last check failed, closes with 1013 the active sockets whose session no
    /// answered check has confirmed for `unconfirmed_close`, each after a jitter of its own within
    /// [`UNCONFIRMED_SPREAD`], so an outage, whole or partial, closes about a sixtieth of them a
    /// second rather than all at one instant, whether its checks fail at once or time out: the
    /// round runs every second while the clock's check runs as a task of its own.
    fn close_unconfirmed(&self) {
        if !self.inner.failing.load(Ordering::Relaxed) {
            return;
        }
        let now = Instant::now();
        let spread = u64::try_from(UNCONFIRMED_SPREAD.as_millis())
            .unwrap_or(1)
            .max(1);
        let limit = self.inner.unconfirmed_close;
        let mut reg = lock(&self.inner.registry);
        let due: Vec<u64> = reg
            .conns
            .iter()
            .filter(|(id, c)| {
                let jitter = Duration::from_millis(id.wrapping_mul(2_654_435_761) % spread);
                c.active.is_some()
                    && c.confirmed
                        .checked_add(limit.saturating_add(jitter))
                        .is_some_and(|due| now >= due)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            reg.kill(id, CloseCode::TRY_AGAIN_LATER);
        }
    }

    /// Starts the clock's check as a task of its own, unless one is in flight, so the clock's
    /// round goes on closing every second however long the check takes.
    fn start_clock_check(&self) {
        if self.inner.clock_checking.swap(true, Ordering::SeqCst) {
            return;
        }
        struct Done(Hub);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.inner.clock_checking.store(false, Ordering::SeqCst);
            }
        }
        let done = Done(self.clone());
        tokio::spawn(async move {
            done.0.check_sessions().await;
        });
    }

    /// The clock's check of every active session; its answer, when it lands, sets `failing`.
    async fn check_sessions(&self) {
        let sessions: BTreeSet<Id> = lock(&self.inner.registry)
            .conns
            .values()
            .filter(|c| c.active.is_some())
            .map(|c| c.session_id)
            .collect();
        if sessions.is_empty() {
            return;
        }
        // A failed check closes nobody: the sockets wait for an answer, at most
        // `unconfirmed_close` (see `close_unconfirmed`).
        let answer = self.run_check(sessions.iter().copied().collect()).await;
        self.inner
            .failing
            .store(answer.is_none(), Ordering::Relaxed);
        let Some(ended) = answer else {
            return;
        };
        self.confirm(&sessions, &ended);
        if !ended.is_empty() {
            let mut reg = lock(&self.inner.registry);
            let due: Vec<(u64, CloseCode)> = reg
                .conns
                .iter()
                .filter(|(_, c)| c.active.is_some())
                .filter_map(|(id, c)| ended.get(&c.session_id).map(|why| (*id, why.code())))
                .collect();
            for (id, code) in due {
                reg.kill(id, code);
            }
        }
    }
}

/// The hub's clock: it holds the hub only while it checks, and stops once the hub is gone.
/// A clock started again after it ended checks at once, so a panic in every round cannot
/// silence the checks.
async fn tick(weak: Weak<Inner>, restarted: bool) {
    // The clock returns only once the hub is gone. Should it end any other way, a panic in a
    // round among them, it is counted, warned about and started again at once; with no runtime
    // left to run it, the next socket to become active starts another.
    struct Stopped(Weak<Inner>);
    impl Drop for Stopped {
        fn drop(&mut self) {
            let Some(inner) = self.0.upgrade() else {
                return;
            };
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => {
                    inner.clock_restarts.inc();
                    tracing::warn!("the hub's clock ended; it starts again and checks at once");
                    runtime.spawn(tick(self.0.clone(), true));
                }
                Err(_) => inner.ticking.store(false, Ordering::SeqCst),
            }
        }
    }
    let _stopped = Stopped(weak.clone());
    // Every second the unconfirmed sockets due are closed; every PING_EVERY the sessions are
    // checked.
    let second = Duration::from_secs(1);
    let mut every = tokio::time::interval_at(Instant::now() + second, second);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut check_at = Instant::now() + PING_EVERY;
    if restarted && let Some(inner) = weak.upgrade() {
        Hub { inner }.start_clock_check();
    }
    loop {
        let now = every.tick().await;
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let hub = Hub { inner };
        #[cfg(test)]
        injected_panic(&hub.inner.tick_panics, "a round of the clock");
        if now >= check_at {
            check_at += PING_EVERY;
            hub.start_clock_check();
        }
        hub.close_unconfirmed();
    }
}

/// Panics once per count a test put in `left`, to show the hub survives a panic there.
#[cfg(test)]
#[allow(clippy::panic, reason = "the panic is what the test injects")]
fn injected_panic(left: &AtomicUsize, place: &str) {
    if left
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
    {
        panic!("a test's panic in {place}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_clock_that_panics_every_round_still_checks() {
        // Every round panics, and the check never answers within its limit. Each restart is
        // counted and checks at once, one check in flight at most.
        let (calls, now, most) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        struct Running(Arc<AtomicUsize>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let check: SessionCheck = {
            let (calls, now, most) = (calls.clone(), now.clone(), most.clone());
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(n, Ordering::SeqCst);
                let running = Running(now.clone());
                Box::pin(async move {
                    let _running = running;
                    std::future::pending().await
                })
            })
        };
        let metrics = Metrics::new();
        let hub = Hub::new(
            metrics.clone(),
            "https://app.test",
            check,
            HubConfig::default(),
        );
        hub.inner.tick_panics.store(1_000_000, Ordering::SeqCst);
        let slot = hub.reserve(Id::from_i64(1), Id::from_i64(2), None).unwrap();
        let _queue = hub.activate(&slot).unwrap();
        tokio::time::sleep(Duration::from_secs(65)).await;
        assert!(calls.load(Ordering::SeqCst) >= 10, "{calls:?}");
        assert_eq!(most.load(Ordering::SeqCst), 1);
        let restarts: u64 = metrics
            .render()
            .lines()
            .find_map(|l| l.strip_prefix("sn_ws_clock_restarts_total "))
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        assert!(restarts >= 60, "{restarts}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_left_by_a_dying_checker_is_let_in() {
        // The check takes a second and finds session 30 ended.
        let check: SessionCheck = Arc::new(|ids: Vec<Id>| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(ids
                    .into_iter()
                    .filter(|s| *s == Id::from_i64(30))
                    .map(|s| (s, EndReason::Ended))
                    .collect())
            })
        });
        let hub = Hub::new(
            Metrics::new(),
            "https://app.test",
            check,
            HubConfig::default(),
        );
        hub.inner.hello_panics.store(1, Ordering::SeqCst);
        let first = tokio::spawn({
            let hub = hub.clone();
            async move { hub.check_one(Id::from_i64(10)).await }
        });
        // While the first check runs, a second hello queues the next batch.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let queued = tokio::spawn({
            let hub = hub.clone();
            async move { hub.check_one(Id::from_i64(20)).await }
        });
        let bound = Duration::from_secs(60);
        assert_eq!(
            tokio::time::timeout(bound, first).await.unwrap().unwrap(),
            None
        );
        // The checker panicked right after answering it: the queued batch is let in, fail open.
        let queued = tokio::time::timeout(bound, queued).await;
        assert_eq!(
            queued.expect("the queued hello was stranded").unwrap(),
            None
        );
        // A later hello starts a fresh checker, whose real answer ends session 30.
        let later = tokio::time::timeout(bound, hub.check_one(Id::from_i64(30))).await;
        assert_eq!(
            later.expect("a later hello was stranded"),
            Some(CloseCode::SESSION_ENDED)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_in_the_clock_starts_it_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let check: SessionCheck = Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        });
        let hub = Hub::new(
            Metrics::new(),
            "https://app.test",
            check,
            HubConfig::default(),
        );
        hub.inner.tick_panics.store(1, Ordering::SeqCst);
        let slot = hub.reserve(Id::from_i64(1), Id::from_i64(2), None).unwrap();
        let _queue = hub.activate(&slot).unwrap();
        // The first round panics; the clock goes on without waiting for another activation.
        tokio::time::sleep(Duration::from_secs(65)).await;
        assert!(calls.load(Ordering::SeqCst) >= 2, "{calls:?}");
        assert!(hub.inner.ticking.load(Ordering::SeqCst));
    }

    fn hub() -> Hub {
        let check: SessionCheck = Arc::new(|_| Box::pin(async { Ok(Vec::new()) }));
        Hub::new(
            Metrics::new(),
            "https://app.test",
            check,
            HubConfig::default(),
        )
    }

    #[tokio::test]
    async fn a_socket_told_to_close_records_no_device_and_never_activates() {
        let hub = hub();
        let (user, device) = (Id::from_i64(1), Id::from_i64(3));
        let slot = hub.reserve(user, Id::from_i64(2), None).unwrap();
        hub.stop(&slot, CloseCode::SUPERSEDED);
        hub.hello(&slot, Some(device));
        let reg = lock(&hub.inner.registry);
        assert!(!reg.devices.contains_key(&device));
        assert!(reg.conns.values().all(|c| c.device_id.is_none()));
        drop(reg);
        assert_eq!(hub.close_device(device, CloseCode::FORBIDDEN_DEVICE), 0);
        assert!(hub.activate(&slot).is_none());
        assert!(!hub.online(user));
        assert!(!hub.device_online(device));
    }

    #[tokio::test]
    async fn a_device_is_online_once_its_socket_is_active() {
        let hub = hub();
        let device = Id::from_i64(13);
        let slot = hub
            .reserve(Id::from_i64(11), Id::from_i64(12), None)
            .unwrap();
        hub.hello(&slot, Some(device));
        assert!(!hub.device_online(device));
        let _queue = hub.activate(&slot).unwrap();
        assert!(hub.device_online(device));
    }

    #[test]
    fn ipv6_counts_as_its_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::9".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(address_key(a), address_key(b));
        assert_ne!(address_key(a), address_key(c));
        let v4: IpAddr = "198.51.100.4".parse().unwrap();
        assert_eq!(address_key(v4), v4);
        let mapped: IpAddr = "::ffff:198.51.100.4".parse().unwrap();
        assert_eq!(address_key(mapped), v4);
    }
}
