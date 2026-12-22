//! Time ordered 64 bit ids: a zero sign bit, 41 bits of milliseconds since `EPOCH_UNIX_MS`,
//! 10 bits of node and 12 bits of sequence (4,096 ids per millisecond and node).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 2026-01-01T00:00:00Z in Unix milliseconds.
pub const EPOCH_UNIX_MS: i64 = 1_767_225_600_000;

const NODE_BITS: u32 = 10;
const SEQ_BITS: u32 = 12;
const TIME_SHIFT: u32 = NODE_BITS + SEQ_BITS;
const MAX_NODE: u16 = (1 << NODE_BITS) - 1;
const MAX_SEQ: u16 = (1 << SEQ_BITS) - 1;
const MAX_ELAPSED_MS: i64 = (1 << 41) - 1;

/// The longest backward clock step `IdGen::next_id` waits out before failing.
const MAX_WAIT_MS: i64 = 1_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Id(i64);

impl Id {
    pub const fn from_i64(v: i64) -> Id {
        Id(v)
    }

    pub const fn as_i64(self) -> i64 {
        self.0
    }

    /// The Unix millisecond the id was created at.
    pub fn unix_ms(self) -> i64 {
        (self.0 >> TIME_SHIFT) + EPOCH_UNIX_MS
    }

    /// The smallest id created at `unix_ms`, for range queries over time. Times before the epoch
    /// give the smallest id, times past the 41 bit range the largest.
    pub fn min_at(unix_ms: i64) -> Id {
        let elapsed = unix_ms
            .saturating_sub(EPOCH_UNIX_MS)
            .clamp(0, MAX_ELAPSED_MS);
        Id(elapsed << TIME_SHIFT)
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The text was not a non-negative decimal integer that fits in 63 bits.
#[derive(Debug, PartialEq, Eq)]
pub struct IdParseError;

impl std::fmt::Display for IdParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an id is a string of decimal digits")
    }
}

impl std::error::Error for IdParseError {}

impl std::str::FromStr for Id {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Id, IdParseError> {
        // One spelling per id: digits only, and no leading zero except for "0" itself.
        let leading_zero = s.len() > 1 && s.starts_with('0');
        if s.is_empty() || leading_zero || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(IdParseError);
        }
        s.parse::<i64>().map(Id).map_err(|_| IdParseError)
    }
}

/// Ids travel as JSON strings, because a JavaScript number loses integers above 2^53.
impl serde::Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Id {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
        struct IdVisitor;

        impl serde::de::Visitor<'_> for IdVisitor {
            type Value = Id;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an id as a string of decimal digits")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Id, E> {
                v.parse()
                    .map_err(|_| E::invalid_value(serde::de::Unexpected::Str(v), &self))
            }
        }

        deserializer.deserialize_str(IdVisitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdError {
    NodeOutOfRange(u16),
    BeforeEpoch,
    ClockBehind {
        by_ms: i64,
    },
    /// The 41 bit time field is used up: the time is past 2095, or the sequence of its last
    /// millisecond is.
    TimeExhausted,
    /// `IdGen::halt` was called: the process lost the right to its node id.
    Halted,
}

impl std::fmt::Display for IdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdError::NodeOutOfRange(node) => write!(f, "node {node} is not below 1024"),
            IdError::BeforeEpoch => f.write_str("the clock is before the id epoch"),
            IdError::ClockBehind { by_ms } => write!(f, "the clock stepped back by {by_ms} ms"),
            IdError::TimeExhausted => f.write_str("the time field of ids is used up"),
            IdError::Halted => f.write_str("minting is stopped: this process lost its node id"),
        }
    }
}

impl std::error::Error for IdError {}

impl IdError {
    /// Whether the request that wanted the id can be tried again shortly, answered 503
    /// `unavailable`: the clock stepped back (DESIGN 4.15), or the process lost its node id and
    /// stops, and the restart that follows serves again (DESIGN 4.2.1). The other cases cannot
    /// happen with a valid node id and are internal.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, IdError::ClockBehind { .. } | IdError::Halted)
    }
}

impl From<IdError> for crate::ApiError {
    /// 503 when the request can be tried again shortly, logged at warn; otherwise internal.
    fn from(e: IdError) -> crate::ApiError {
        if e.is_unavailable() {
            tracing::warn!(error = %e, "the id generator refused an id");
            crate::ApiError::new(crate::ErrorCode::Unavailable, "try again shortly")
        } else {
            crate::ApiError::internal("minting an id", &e)
        }
    }
}

/// Generates ids for one node. Safe to share between threads.
///
/// Guarantee: ids from one `IdGen` are unique and increasing for the life of the process. Two
/// processes using the same node id at once, or a process that restarts after the clock stepped
/// back past ids it already handed out, can repeat ids. So each node id must be used by one
/// process at a time: `snd serve` owns `node_id`, and `snd` commands that mint ids hold a
/// PostgreSQL advisory lock on `cli_node_id` (DESIGN 4.2.1).
pub struct IdGen {
    node: u16,
    /// The elapsed milliseconds and sequence of the last id handed out.
    last: Mutex<(i64, u16)>,
    /// Set by `halt`; never cleared.
    halted: AtomicBool,
}

impl IdGen {
    /// `node` must be below 1024.
    pub fn new(node: u16) -> Result<IdGen, IdError> {
        if node > MAX_NODE {
            return Err(IdError::NodeOutOfRange(node));
        }
        Ok(IdGen {
            node,
            last: Mutex::new((-1, 0)),
            halted: AtomicBool::new(false),
        })
    }

    /// Stops minting for good: every later call fails with `Halted`. `snd serve` calls it when
    /// it loses the lock on its node id, since another process may then take the id.
    pub fn halt(&self) {
        self.halted.store(true, Ordering::SeqCst);
    }

    /// An id for the current time. A backward clock step of up to one second is waited out;
    /// a longer one fails with `ClockBehind`. The wait is `std::thread::sleep`, which blocks the
    /// calling thread (an async runtime worker included): in normal running it lasts at most
    /// 1 ms, after 4,096 ids in one millisecond, so ids are minted outside hot loops.
    pub fn next_id(&self) -> Result<Id, IdError> {
        let mut waited_ms = 0;
        loop {
            match self.next_id_at(now_unix_ms()) {
                Err(IdError::ClockBehind { by_ms }) if waited_ms + by_ms <= MAX_WAIT_MS => {
                    // by_ms is positive here, so the conversion cannot fail.
                    std::thread::sleep(Duration::from_millis(by_ms.unsigned_abs()));
                    waited_ms += by_ms;
                }
                result => return result,
            }
        }
    }

    /// An id for the given Unix millisecond. When the 4,096 ids of a millisecond are used up,
    /// the next id takes the following millisecond, so ids stay unique and increasing; a later
    /// call with an earlier time then reports `ClockBehind` until time catches up. A time past
    /// the 41 bit field, or a carry past its last millisecond, fails with `TimeExhausted`.
    pub fn next_id_at(&self, unix_ms: i64) -> Result<Id, IdError> {
        if self.halted.load(Ordering::SeqCst) {
            return Err(IdError::Halted);
        }
        if unix_ms < EPOCH_UNIX_MS {
            return Err(IdError::BeforeEpoch);
        }
        let elapsed = unix_ms - EPOCH_UNIX_MS;
        if elapsed > MAX_ELAPSED_MS {
            return Err(IdError::TimeExhausted);
        }
        // A poisoned lock only means another thread panicked between two plain integer writes,
        // so the pair it holds is still consistent.
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let (last_ms, last_seq) = *last;
        let next = if elapsed > last_ms {
            (elapsed, 0)
        } else if elapsed == last_ms {
            if last_seq < MAX_SEQ {
                (last_ms, last_seq + 1)
            } else if last_ms < MAX_ELAPSED_MS {
                (last_ms + 1, 0)
            } else {
                return Err(IdError::TimeExhausted);
            }
        } else {
            return Err(IdError::ClockBehind {
                by_ms: last_ms - elapsed,
            });
        };
        *last = next;
        drop(last);
        Ok(Id((next.0 << TIME_SHIFT)
            | (i64::from(self.node) << SEQ_BITS)
            | i64::from(next.1)))
    }
}

fn now_unix_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}
