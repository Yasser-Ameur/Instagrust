//! The rate limiter: the generic cell rate algorithm per key, held in memory, and the rule that
//! names the client address behind the reverse proxy.
//!
//! Each key keeps one number, its theoretical arrival time (TAT): the instant at which the key
//! would be back to "no requests outstanding". A request at `now` is admitted when
//! `TAT - tolerance <= now`, and then moves the TAT forward by one emission interval. The
//! tolerance is `(burst - 1)` intervals, so `burst` requests pass at one instant and then one
//! more per interval. A key whose TAT is not after `now` is indistinguishable from a key never
//! seen, so its entry may be dropped.
//!
//! What is stored is bounded. An IPv6 address counts as its /64 prefix, because one subscriber
//! holds a whole /64 and could otherwise rotate through it. A name counts as a keyed 128 bit hash
//! of its lowercase form, so a long name costs no more than a short one and `Ana` and `ANA` are
//! one account. Each rule holds at most [`MAX_KEYS_PER_RULE`] keys, so a flood of new keys on one
//! rule leaves every other rule alone: at its budget a rule drops its idle keys (at most once a
//! second) and refuses a new key if none is idle, which fails closed. Keys already tracked keep
//! their normal decision. A key is held until its TAT passes, which is at most burst times the
//! interval after its last admitted request.
//!
//! Time never runs backwards in the state: a denial writes nothing, and an admitted request
//! only moves a TAT forward.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use axum::http::HeaderMap;

use crate::config::{RateAction, RateKeyKind, RateRule};
use crate::error::{ApiError, ErrorCode};
use crate::id::Id;

/// What a rule counts against: a user, a client address, a name such as a username, or a pair
/// of users (the caller first, then the user the request is about).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RateKey {
    User(Id),
    Ip(IpAddr),
    Name(String),
    Pair(Id, Id),
}

impl RateKey {
    fn kind(&self) -> RateKeyKind {
        match self {
            RateKey::User(_) => RateKeyKind::User,
            RateKey::Ip(_) => RateKeyKind::Ip,
            RateKey::Name(_) => RateKeyKind::Name,
            RateKey::Pair(..) => RateKeyKind::Pair,
        }
    }
}

/// A key as stored: fixed size whatever the caller passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    User(Id),
    Ip(IpAddr),
    Name([u64; 2]),
    Pair(Id, Id),
}

const SHARDS: usize = 16;
/// The most keys one rule holds, over all shards. A rule at its budget refuses new keys without
/// touching any other rule.
pub const MAX_KEYS_PER_RULE: usize = 100_000;
/// The most keys one shard holds: the budgets of the 30 rules of the design (3,000,000 keys)
/// spread over 16 shards, 187,500 each, with 20 percent of room for uneven hashing. It bounds
/// the time a shard lock is held by a sweep, and the memory of the limiter at 16 times this many
/// keys; a shard this full still fits a table of 262,144 buckets.
pub const MAX_KEYS_PER_SHARD: usize = 226_100;
/// A shard sweeps idle keys when it reaches this many.
const MIN_SWEEP_AT: usize = 1024;
const NANOS_PER_HOUR: u64 = 3_600_000_000_000;
const NANOS_PER_SECOND: i64 = 1_000_000_000;
/// A full shard looks for idle keys at most once per second.
const FULL_SWEEP_GAP_NS: u64 = 1_000_000_000;
/// Instants are clamped to this many nanoseconds either side of the base (about 73 years), so
/// the arithmetic below cannot overflow and a far future instant cannot admit everything.
const CLOCK_LIMIT: i64 = i64::MAX / 4;

struct Rule {
    action: RateAction,
    kind: RateKeyKind,
    /// Nanoseconds between two admitted requests at the sustained rate, rounded up so the
    /// admitted rate never exceeds the configured one.
    interval: i64,
    /// How far ahead of `now` the TAT may be and still admit: `(burst - 1) * interval`.
    tolerance: i64,
    /// The numbers the rule was built from.
    per_hour: u32,
    burst: u32,
}

#[derive(Default)]
struct Shard {
    /// The TAT per rule index and key, in nanoseconds from the limiter's base instant.
    tats: HashMap<(usize, Slot), i64>,
    /// Sweep after an insert once the shard holds this many keys.
    sweep_at: usize,
    swept_at: Option<i64>,
}

impl Shard {
    /// Drops every key whose TAT has passed, and gives memory back when most of the table is
    /// empty. Costs at most the shard's size, which the cap bounds.
    fn sweep(&mut self, now: i64, counts: &[AtomicUsize]) {
        self.retain(now, counts, None);
        self.swept_at = Some(now);
    }

    /// [`sweep`](Self::sweep) for the keys of one rule only.
    fn sweep_rule(&mut self, rule: usize, now: i64, counts: &[AtomicUsize]) {
        self.retain(now, counts, Some(rule));
    }

    fn retain(&mut self, now: i64, counts: &[AtomicUsize], only: Option<usize>) {
        self.tats.retain(|(rule, _), tat| {
            let keep = *tat > now || only.is_some_and(|o| o != *rule);
            if !keep {
                release(counts, *rule);
            }
            keep
        });
        if self.tats.len() < self.tats.capacity() / 4 {
            self.tats.shrink_to_fit();
        }
        self.sweep_at = self
            .tats
            .len()
            .saturating_mul(2)
            .clamp(MIN_SWEEP_AT, MAX_KEYS_PER_SHARD);
    }

    fn sweep_due(&self, now: i64) -> bool {
        self.swept_at
            .is_none_or(|at| at.abs_diff(now) >= FULL_SWEEP_GAP_NS)
    }
}

struct Inner {
    rules: Vec<Rule>,
    base: Instant,
    hasher: RandomState,
    name_hashers: [RandomState; 2],
    shards: [Mutex<Shard>; SHARDS],
    /// Keys held per rule, reserved before an insert and released when a key is dropped.
    counts: Vec<AtomicUsize>,
    /// When each rule last swept for idle keys because it was at its budget.
    rule_swept: Vec<AtomicI64>,
}

/// Takes one key of a rule's budget, if any is left.
fn reserve(counts: &[AtomicUsize], rule: usize) -> bool {
    counts.get(rule).is_some_and(|count| {
        count
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |c| {
                (c < MAX_KEYS_PER_RULE).then_some(c + 1)
            })
            .is_ok()
    })
}

/// Gives back one key of a rule's budget.
fn release(counts: &[AtomicUsize], rule: usize) {
    if let Some(count) = counts.get(rule) {
        let _ = count.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |c| {
            Some(c.saturating_sub(1))
        });
    }
}

/// A sharded in memory limiter. Cloning shares the state.
#[derive(Clone)]
pub struct RateLimiter {
    inner: Arc<Inner>,
}

/// One key of a request, resolved to its rule and its place.
struct Prepared<'a> {
    rule: &'a Rule,
    rule_index: usize,
    slot: Slot,
    shard: usize,
}

/// A refused request: the error to answer, and the kinds of the keys that refused it, each once,
/// in the order of the keys.
#[derive(Debug)]
pub struct RateRefusal {
    pub error: ApiError,
    pub refused: Vec<RateKeyKind>,
}

/// A change to apply once every key of a request has been admitted.
struct Commit {
    prepared: usize,
    guard: usize,
    tat: i64,
    is_new: bool,
}

/// How one pass over a request ended.
enum Applied {
    Done(Result<(), RateRefusal>),
    /// A new key found its rule at the budget; the rule may have idle keys to drop.
    RuleFull(usize),
}

fn denied(seconds: u32) -> ApiError {
    let mut err = ApiError::new(ErrorCode::RateLimited, "too many requests");
    err.retry_after_s = Some(seconds.max(1));
    err
}

fn refusal(seconds: u32, refused: Vec<RateKeyKind>) -> RateRefusal {
    RateRefusal {
        error: denied(seconds),
        refused,
    }
}

/// Records that a key of `kind` refused, each kind once, in the order of the keys.
fn note(refused: &mut Vec<RateKeyKind>, kind: RateKeyKind) {
    if !refused.contains(&kind) {
        refused.push(kind);
    }
}

/// The new TAT when a request at `now` is admitted, else the nanoseconds to wait. State is never
/// moved back: a denial writes nothing, and a clock that returns after a step back finds the
/// allowance exactly as it left it.
fn evaluate(rule: &Rule, stored: Option<i64>, now: i64) -> Result<i64, i64> {
    let tat = stored.unwrap_or(now).max(now);
    let earliest = tat.saturating_sub(rule.tolerance);
    if earliest > now {
        Err(earliest - now)
    } else {
        Ok(tat.saturating_add(rule.interval))
    }
}

impl RateLimiter {
    /// Builds the limiter from the configured rules, which `Config::load` has checked: one rule
    /// per action and key kind, each with a rate and a burst of at least one. A zero is still
    /// treated as one here, and when two rules share an action and key kind the first applies.
    pub fn new(rules: &[RateRule]) -> RateLimiter {
        let rules = rules
            .iter()
            .map(|r| {
                let per_hour = u64::from(r.per_hour.max(1));
                let interval = i64::try_from(NANOS_PER_HOUR.div_ceil(per_hour)).unwrap_or(i64::MAX);
                Rule {
                    action: r.action,
                    kind: r.key,
                    interval,
                    tolerance: interval.saturating_mul(i64::from(r.burst.max(1)) - 1),
                    per_hour: r.per_hour.max(1),
                    burst: r.burst.max(1),
                }
            })
            .collect::<Vec<Rule>>();
        let rules_len = rules.len();
        RateLimiter {
            inner: Arc::new(Inner {
                rules,
                base: Instant::now(),
                hasher: RandomState::new(),
                name_hashers: [RandomState::new(), RandomState::new()],
                shards: std::array::from_fn(|_| Mutex::new(Shard::default())),
                counts: (0..rules_len).map(|_| AtomicUsize::new(0)).collect(),
                rule_swept: (0..rules_len).map(|_| AtomicI64::new(i64::MIN)).collect(),
            }),
        }
    }

    /// The rate and burst of the rule for `action` and `kind`, as built (a zero counts as one), or
    /// `None` when there is no such rule.
    pub fn rule(&self, action: RateAction, kind: RateKeyKind) -> Option<RateRule> {
        self.inner
            .rules
            .iter()
            .find(|r| r.action == action && r.kind == kind)
            .map(|r| RateRule {
                action,
                key: kind,
                per_hour: r.per_hour,
                burst: r.burst,
            })
    }

    /// Counts one request against the rule for `action` and the kind of `key`. The error is
    /// `RateLimited` carrying the whole seconds to wait, at least one.
    ///
    /// A check with no rule for the action and key kind is a programming error: it asserts in
    /// debug builds and is denied in release builds, never admitted.
    pub fn check(&self, action: RateAction, key: &RateKey) -> Result<(), ApiError> {
        self.check_at(action, key, Instant::now())
    }

    /// [`check`](Self::check) at a given instant, so tests need no sleeps. An instant that goes
    /// backwards never panics and never grants a fresh burst: a stored arrival time only moves
    /// forward, so after a step back the reported wait is the true wait until that time.
    pub fn check_at(
        &self,
        action: RateAction,
        key: &RateKey,
        now: Instant,
    ) -> Result<(), ApiError> {
        self.check_many(action, std::slice::from_ref(key), now)
            .map_err(|refusal| refusal.error)
    }

    /// check_all, and on a refusal the kinds of the keys that refused.
    pub fn check_all_detailed(
        &self,
        action: RateAction,
        keys: &[RateKey],
    ) -> Result<(), RateRefusal> {
        self.check_all_detailed_at(action, keys, Instant::now())
    }

    /// [`check_all_detailed`](Self::check_all_detailed) at a given instant.
    pub fn check_all_detailed_at(
        &self,
        action: RateAction,
        keys: &[RateKey],
        now: Instant,
    ) -> Result<(), RateRefusal> {
        self.check_many(action, keys, now)
    }

    /// Counts one request against every key at once: it is admitted only if every key admits, and
    /// then spends the budget of all of them. If any key is denied nothing is spent, and the
    /// error carries the longest wait. A key listed twice counts once.
    pub fn check_all(&self, action: RateAction, keys: &[RateKey]) -> Result<(), ApiError> {
        self.check_all_at(action, keys, Instant::now())
    }

    /// [`check_all`](Self::check_all) at a given instant.
    pub fn check_all_at(
        &self,
        action: RateAction,
        keys: &[RateKey],
        now: Instant,
    ) -> Result<(), ApiError> {
        self.check_many(action, keys, now)
            .map_err(|refusal| refusal.error)
    }

    /// Forgets what one key has spent on `action`, as if it had never asked, and leaves every
    /// other key and rule as they are. For a caller that knows a spent request was voided (a
    /// build refused for a deletion request), never one that merely wants a bigger budget.
    pub fn forget(&self, action: RateAction, key: &RateKey) {
        let kind = key.kind();
        let Some(rule) = self
            .inner
            .rules
            .iter()
            .position(|r| r.action == action && r.kind == kind)
        else {
            return;
        };
        let slot = self.slot(key);
        let hash = self.inner.hasher.hash_one((rule, slot));
        let shard = usize::try_from(hash >> 32).unwrap_or(0) % SHARDS;
        if let Some(shard) = self.inner.shards.get(shard)
            && lock(shard).tats.remove(&(rule, slot)).is_some()
        {
            release(&self.inner.counts, rule);
        }
    }

    /// Drops the state of every key that has gone idle. The server calls it on a timer so idle
    /// keys leave even when their shard sees no new key.
    pub fn sweep(&self) {
        self.sweep_at(Instant::now());
    }

    /// [`sweep`](Self::sweep) at a given instant.
    pub fn sweep_at(&self, now: Instant) {
        let now = self.nanos(now);
        for shard in &self.inner.shards {
            lock(shard).sweep(now, &self.inner.counts);
        }
    }

    /// How many keys hold state now.
    pub fn tracked_keys(&self) -> usize {
        self.inner.shards.iter().map(|s| lock(s).tats.len()).sum()
    }

    /// How many keys the tables could hold without growing, to check that a sweep gives memory
    /// back.
    pub fn tracked_capacity(&self) -> usize {
        self.inner
            .shards
            .iter()
            .map(|s| lock(s).tats.capacity())
            .sum()
    }

    fn check_many(
        &self,
        action: RateAction,
        keys: &[RateKey],
        now: Instant,
    ) -> Result<(), RateRefusal> {
        let now = self.nanos(now);
        let mut prepared: Vec<Prepared> = Vec::with_capacity(keys.len());
        for key in keys {
            let kind = key.kind();
            let found = self
                .inner
                .rules
                .iter()
                .enumerate()
                .find(|(_, r)| r.action == action && r.kind == kind);
            debug_assert!(found.is_some(), "no rate rule for {action:?} by {kind:?}");
            let Some((rule_index, rule)) = found else {
                return Err(refusal(1, vec![kind]));
            };
            let slot = self.slot(key);
            if prepared
                .iter()
                .any(|p| p.rule_index == rule_index && p.slot == slot)
            {
                continue;
            }
            let hash = self.inner.hasher.hash_one((rule_index, slot));
            // The high half of the hash always fits, so the fallback is never taken.
            let shard = usize::try_from(hash >> 32).unwrap_or(0) % SHARDS;
            prepared.push(Prepared {
                rule,
                rule_index,
                slot,
                shard,
            });
        }
        // A rule at its budget gets one chance to drop its idle keys, then the request is judged
        // again; a second miss refuses the new key.
        for last_pass in [false, true] {
            match self.apply(&prepared, now, last_pass) {
                Applied::Done(result) => return result,
                Applied::RuleFull(rule) => {
                    if !self.sweep_rule(rule, now) {
                        let kind = self.inner.rules.get(rule).map(|r| r.kind);
                        return Err(refusal(1, kind.into_iter().collect()));
                    }
                }
            }
        }
        Err(refusal(1, Vec::new()))
    }

    /// Judges the request under the locks of every shard it touches, taken in index order so two
    /// requests cannot deadlock, and applies it only if every key is admitted.
    fn apply(&self, prepared: &[Prepared], now: i64, last_pass: bool) -> Applied {
        let counts = &self.inner.counts;
        let mut order: Vec<usize> = prepared.iter().map(|p| p.shard).collect();
        order.sort_unstable();
        order.dedup();
        let mut guards: Vec<MutexGuard<Shard>> = order
            .iter()
            .filter_map(|&i| self.inner.shards.get(i))
            .map(lock)
            .collect();
        if guards.len() != order.len() {
            return Applied::Done(Err(refusal(1, Vec::new())));
        }

        let mut commits: Vec<Commit> = Vec::with_capacity(prepared.len());
        let release_all = |commits: &[Commit]| {
            for c in commits.iter().filter(|c| c.is_new) {
                if let Some(p) = prepared.get(c.prepared) {
                    release(counts, p.rule_index);
                }
            }
        };
        let mut wait_ns: Option<i64> = None;
        let mut refused: Vec<RateKeyKind> = Vec::new();
        for (index, p) in prepared.iter().enumerate() {
            let Ok(guard) = order.binary_search(&p.shard) else {
                release_all(&commits);
                return Applied::Done(Err(refusal(1, Vec::new())));
            };
            let Some(shard) = guards.get_mut(guard) else {
                release_all(&commits);
                return Applied::Done(Err(refusal(1, Vec::new())));
            };
            let id = (p.rule_index, p.slot);
            let stored = shard.tats.get(&id).copied();
            match evaluate(p.rule, stored, now) {
                Err(wait) => {
                    wait_ns = wait_ns.max(Some(wait));
                    note(&mut refused, p.rule.kind);
                }
                Ok(tat) => {
                    let is_new = stored.is_none();
                    if is_new {
                        let pending = commits
                            .iter()
                            .filter(|c| c.guard == guard && c.is_new)
                            .count();
                        if shard.tats.len() + pending >= MAX_KEYS_PER_SHARD && shard.sweep_due(now)
                        {
                            shard.sweep(now, counts);
                        }
                        if shard.tats.len() + pending >= MAX_KEYS_PER_SHARD {
                            // Full of active keys: refuse the new one.
                            wait_ns = wait_ns.max(Some(NANOS_PER_SECOND));
                            note(&mut refused, p.rule.kind);
                            continue;
                        }
                        if !reserve(counts, p.rule_index) {
                            if !last_pass {
                                release_all(&commits);
                                return Applied::RuleFull(p.rule_index);
                            }
                            wait_ns = wait_ns.max(Some(NANOS_PER_SECOND));
                            note(&mut refused, p.rule.kind);
                            continue;
                        }
                    }
                    commits.push(Commit {
                        prepared: index,
                        guard,
                        tat,
                        is_new,
                    });
                }
            }
        }
        if let Some(wait) = wait_ns {
            release_all(&commits);
            let seconds = wait / NANOS_PER_SECOND + i64::from(wait % NANOS_PER_SECOND != 0);
            return Applied::Done(Err(refusal(
                u32::try_from(seconds).unwrap_or(u32::MAX),
                refused,
            )));
        }
        for commit in commits {
            let (Some(p), Some(shard)) =
                (prepared.get(commit.prepared), guards.get_mut(commit.guard))
            else {
                continue;
            };
            shard.tats.insert((p.rule_index, p.slot), commit.tat);
            if commit.is_new && shard.tats.len() >= shard.sweep_at.max(MIN_SWEEP_AT) {
                shard.sweep(now, counts);
            }
        }
        Applied::Done(Ok(()))
    }

    /// Drops the idle keys of one rule from every shard, one lock at a time, at most once per
    /// second per rule. Returns whether it ran, so a caller that found the rule full knows
    /// whether to look again.
    fn sweep_rule(&self, rule: usize, now: i64) -> bool {
        let Some(last) = self.inner.rule_swept.get(rule) else {
            return false;
        };
        let at = last.load(Ordering::Relaxed);
        if at != i64::MIN && at.abs_diff(now) < FULL_SWEEP_GAP_NS {
            return false;
        }
        last.store(now, Ordering::Relaxed);
        for shard in &self.inner.shards {
            lock(shard).sweep_rule(rule, now, &self.inner.counts);
        }
        true
    }

    /// The fixed size form of a key. An address is canonical (a mapped IPv4 address is a plain
    /// one) and an IPv6 address keeps only its /64 prefix. A name is hashed in lowercase.
    fn slot(&self, key: &RateKey) -> Slot {
        match key {
            RateKey::User(id) => Slot::User(*id),
            RateKey::Pair(from, to) => Slot::Pair(*from, *to),
            RateKey::Ip(ip) => Slot::Ip(match ip.to_canonical() {
                IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
                v4 => v4,
            }),
            RateKey::Name(name) => Slot::Name(self.inner.name_hashers.each_ref().map(|state| {
                let mut hasher = state.build_hasher();
                for c in name.chars().flat_map(char::to_lowercase) {
                    hasher.write_u32(u32::from(c));
                }
                hasher.finish()
            })),
        }
    }

    /// Nanoseconds from the base instant, negative for an earlier instant, clamped to
    /// `CLOCK_LIMIT` either way.
    fn nanos(&self, now: Instant) -> i64 {
        let to_i64 = |d: std::time::Duration| {
            i64::try_from(d.as_nanos())
                .unwrap_or(CLOCK_LIMIT)
                .min(CLOCK_LIMIT)
        };
        match now.checked_duration_since(self.inner.base) {
            Some(after) => to_i64(after),
            None => -to_i64(self.inner.base.saturating_duration_since(now)),
        }
    }
}

fn lock(shard: &Mutex<Shard>) -> MutexGuard<'_, Shard> {
    shard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The client address: the rightmost X-Forwarded-For entry when the TCP peer is the local reverse
/// proxy, else the peer. See [`client_ip_trusted`] for what the address came from.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    client_ip_trusted(headers, peer).0
}

/// [`client_ip`] with a flag: true when the address was read from the header.
///
/// Only the proxy on the same host is trusted (any loopback peer), and it replaces any header a
/// client sends, so the rightmost entry of the last header line is the one address a client
/// cannot choose. An entry that does not parse, or an empty one, gives the peer rather than an
/// entry to its left, which a client could have written. A loopback peer with the flag false is
/// a proxy that sent no usable header: every such client shares the proxy's address and one rate
/// bucket, so the caller should count that case. IPv4 mapped IPv6 addresses are returned as plain
/// IPv4 so one client holds one rate key.
pub fn client_ip_trusted(headers: &HeaderMap, peer: SocketAddr) -> (IpAddr, bool) {
    let peer_ip = peer.ip().to_canonical();
    if !peer_ip.is_loopback() {
        return (peer_ip, false);
    }
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|line| line.to_str().ok())
        .and_then(|line| line.rsplit(',').next())
        .and_then(|entry| parse_entry(entry.trim()));
    forwarded.map_or((peer_ip, false), |ip| (ip.to_canonical(), true))
}

/// An address with an optional port: `1.2.3.4`, `1.2.3.4:80`, `::1`, `[::1]`, `[::1]:80`.
fn parse_entry(entry: &str) -> Option<IpAddr> {
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Ok(socket) = entry.parse::<SocketAddr>() {
        return Some(socket.ip());
    }
    entry
        .strip_prefix('[')?
        .strip_suffix(']')?
        .parse::<Ipv6Addr>()
        .ok()
        .map(IpAddr::V6)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored key is a fixed handful of bytes whatever name or address it came from.
    #[test]
    fn stored_key_has_a_fixed_small_size() {
        assert!(std::mem::size_of::<(usize, Slot)>() <= 32);
    }
}
