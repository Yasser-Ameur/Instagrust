//! Passkey ceremonies of signed in users in progress: step up and passkey add (the challenge
//! cache of `Accounts`). Visitor ceremonies are not kept here: the client holds them sealed
//! (`sealed`).
//!
//! Each start keeps the server side state of its ceremony here under a random id, which the
//! client sends back with its answer. A finish takes the state out, so a challenge serves once
//! whatever the outcome, and a state older than `CHALLENGE_TTL` is never handed out. The cache
//! lives in the memory of the one server process (DESIGN 4.13), so a restart drops ceremonies in
//! progress and the client starts again.
//!
//! One session holds at most `PER_SESSION` live ceremonies; its new start at that number takes
//! the place of its own oldest, never another session's. One user holds at most `PER_USER`
//! over all their sessions; a start past that is refused. The cache at its capacity drops its
//! oldest ceremony for a new one. Expired ceremonies leave from the front of a queue in start
//! order, so no start scans the cache.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use sn_core::{ApiError, ErrorCode, Id};

/// How long a challenge may be answered: the 5 minutes of DESIGN 4.4.3, which is also the
/// timeout the options give the authenticator.
pub(crate) const CHALLENGE_TTL: Duration = Duration::from_secs(300);
/// The most ceremonies the cache holds at once (design choice), so a flood of starts spread
/// over many users takes bounded memory.
pub(crate) const GROUP_CAPACITY: usize = 8_192;
/// The most live ceremonies of one session: a step up and a passkey add, or two tries of one
/// (design choice).
pub(crate) const PER_SESSION: usize = 2;
/// The most live ceremonies of one user over all their sessions (design choice).
pub(crate) const PER_USER: usize = 8;

/// Who started a ceremony: a signed in user on one of their sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) user: Id,
    pub(crate) session: Id,
}

/// 409 for a user at `PER_USER`, with `extra` `{"limit":"passkey_ceremonies"}`.
fn too_many_ceremonies() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "too many passkey requests are open on this account; finish one or wait 5 minutes",
    )
    .with_extra(serde_json::json!({ "limit": "passkey_ceremonies" }))
}

struct Entry<T> {
    started: Instant,
    owner: Owner,
    ceremony: T,
}

struct Group<T> {
    entries: HashMap<i64, Entry<T>>,
    /// The live ids of each session, oldest first.
    sessions: HashMap<Id, VecDeque<i64>>,
    /// The number of live ceremonies of each user.
    users: HashMap<Id, usize>,
    /// Every id kept, in start order with its start, including ids already taken (skipped when
    /// they reach the front, and dropped when the queue grows past twice the capacity).
    order: VecDeque<(Instant, i64)>,
}

impl<T> Group<T> {
    fn remove(&mut self, id: i64) -> Option<Entry<T>> {
        let entry = self.entries.remove(&id)?;
        let Owner { user, session } = entry.owner;
        if let Some(ids) = self.sessions.get_mut(&session) {
            ids.retain(|kept| *kept != id);
            if ids.is_empty() {
                self.sessions.remove(&session);
            }
        }
        if let Some(count) = self.users.get_mut(&user) {
            *count -= 1;
            if *count == 0 {
                self.users.remove(&user);
            }
        }
        Some(entry)
    }

    /// True when `(started, id)` is the record of a ceremony still kept.
    fn current(&self, started: Instant, id: i64) -> bool {
        self.entries.get(&id).is_some_and(|e| e.started == started)
    }

    /// Drops the expired ceremonies, all at the front of the start order.
    fn expire(&mut self, now: Instant) {
        while let Some(&(started, id)) = self.order.front() {
            let kept = self.current(started, id);
            if kept && live(started, now) {
                break;
            }
            self.order.pop_front();
            if kept {
                self.remove(id);
            }
        }
    }

    /// Drops the oldest ceremony still kept.
    fn drop_oldest(&mut self) {
        while let Some((started, id)) = self.order.pop_front() {
            if self.current(started, id) {
                self.remove(id);
                return;
            }
        }
    }

    fn insert(&mut self, id: i64, owner: Owner, ceremony: T, now: Instant) -> Result<(), ApiError> {
        self.expire(now);
        let oldest_of_session = self
            .sessions
            .get(&owner.session)
            .filter(|ids| ids.len() >= PER_SESSION)
            .and_then(|ids| ids.front().copied());
        if let Some(oldest) = oldest_of_session {
            self.remove(oldest);
        }
        if self.users.get(&owner.user).is_some_and(|n| *n >= PER_USER) {
            return Err(too_many_ceremonies());
        }
        if self.entries.len() >= GROUP_CAPACITY {
            self.drop_oldest();
        }
        if self.order.len() >= 2 * GROUP_CAPACITY {
            let entries = &self.entries;
            self.order
                .retain(|(started, id)| entries.get(id).is_some_and(|e| e.started == *started));
        }
        self.entries.insert(
            id,
            Entry {
                started: now,
                owner,
                ceremony,
            },
        );
        self.sessions
            .entry(owner.session)
            .or_default()
            .push_back(id);
        *self.users.entry(owner.user).or_default() += 1;
        self.order.push_back((now, id));
        Ok(())
    }
}

pub(crate) struct Challenges<T> {
    group: Mutex<Group<T>>,
}

impl<T> Challenges<T> {
    pub(crate) fn new() -> Challenges<T> {
        Challenges {
            group: Mutex::new(Group {
                entries: HashMap::new(),
                sessions: HashMap::new(),
                users: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    fn group(&self) -> std::sync::MutexGuard<'_, Group<T>> {
        self.group.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `ceremony` of `owner`, started at `now`, and returns its id: 63 random bits, so an
    /// id cannot be guessed and another client's ceremony cannot be taken or spent. At its
    /// session's number the session's oldest makes room; at its user's number the start is
    /// refused with 409.
    pub(crate) fn insert(&self, owner: Owner, ceremony: T, now: Instant) -> Result<Id, ApiError> {
        let mut group = self.group();
        loop {
            let id = random_id()?;
            if id > 0 && !group.entries.contains_key(&id) {
                group.insert(id, owner, ceremony, now)?;
                return Ok(Id::from_i64(id));
            }
        }
    }

    /// Takes ceremony `id` out of the cache: Some once, and only within `CHALLENGE_TTL` of its
    /// start.
    pub(crate) fn take(&self, id: Id, now: Instant) -> Option<T> {
        self.group()
            .remove(id.as_i64())
            .filter(|entry| live(entry.started, now))
            .map(|entry| entry.ceremony)
    }
}

fn live(started: Instant, now: Instant) -> bool {
    now.saturating_duration_since(started) < CHALLENGE_TTL
}

fn random_id() -> Result<i64, ApiError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal("drawing a challenge id", &e))?;
    Ok(i64::from_be_bytes(bytes) & i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(user: i64, session: i64) -> Owner {
        Owner {
            user: Id::from_i64(user),
            session: Id::from_i64(session),
        }
    }

    #[test]
    fn a_session_holds_two_and_its_newest_replace_only_its_own_oldest() {
        let cache = Challenges::new();
        let now = Instant::now();
        let first = cache.insert(on(1, 10), 1, now).unwrap();
        let second = cache.insert(on(1, 10), 2, now).unwrap();
        let third = cache.insert(on(1, 10), 3, now).unwrap();
        let other_session = cache.insert(on(1, 11), 4, now).unwrap();
        let other_user = cache.insert(on(2, 20), 5, now).unwrap();
        assert_eq!(cache.take(first, now), None);
        assert_eq!(cache.take(second, now), Some(2));
        assert_eq!(cache.take(third, now), Some(3));
        assert_eq!(cache.take(other_session, now), Some(4));
        assert_eq!(cache.take(other_user, now), Some(5));
    }

    #[test]
    fn a_user_past_eight_is_refused_and_a_session_at_its_two_still_starts() {
        let cache = Challenges::new();
        let now = Instant::now();
        for session in 0..4 {
            for _ in 0..PER_SESSION {
                cache.insert(on(1, session), 0, now).unwrap();
            }
        }
        let refused = cache.insert(on(1, 4), 0, now).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict);
        cache.insert(on(1, 0), 0, now).unwrap();
        assert_eq!(cache.group().users[&Id::from_i64(1)], PER_USER);
    }

    #[test]
    fn a_full_cache_serves_a_new_start() {
        let cache = Challenges::new();
        let now = Instant::now();
        let mut first = None;
        for n in 0..=GROUP_CAPACITY {
            let n = i64::try_from(n).unwrap();
            let id = cache.insert(on(n, n), 1, now).unwrap();
            first.get_or_insert(id);
        }
        assert_eq!(cache.take(first.unwrap(), now), None);
        assert_eq!(cache.group().entries.len(), GROUP_CAPACITY);
    }

    #[test]
    fn expired_ceremonies_leave_and_are_never_handed_out() {
        let cache = Challenges::new();
        let start = Instant::now();
        let old = cache.insert(on(1, 1), 1, start).unwrap();
        let later = start + CHALLENGE_TTL;
        let fresh = cache.insert(on(2, 2), 2, later).unwrap();
        assert_eq!(cache.group().entries.len(), 1);
        assert!(!cache.group().users.contains_key(&Id::from_i64(1)));
        assert_eq!(cache.take(old, later), None);
        assert_eq!(cache.take(fresh, later), Some(2));
    }

    #[test]
    fn taken_ids_do_not_grow_the_start_order_without_bound() {
        let cache = Challenges::new();
        let now = Instant::now();
        for _ in 0..(5 * GROUP_CAPACITY) {
            cache.insert(on(1, 1), 0, now).unwrap();
        }
        let group = cache.group();
        assert_eq!(group.entries.len(), PER_SESSION);
        assert!(
            group.order.len() <= 2 * GROUP_CAPACITY,
            "{}",
            group.order.len()
        );
    }
}
