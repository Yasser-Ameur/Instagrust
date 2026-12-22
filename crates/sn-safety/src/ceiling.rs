//! `notice_ceiling` (DESIGN 4.12): one budget for every `POST /notices` together, held here
//! rather than in the shared limiter, whose rules are keyed per user, address or name. It is the
//! cell rate algorithm of `sn_core::RateLimiter` over a single key: 60 notices an hour after a
//! burst of 30, so a flood from any number of addresses stores at most 30 plus 1,440 notices a
//! day. A restart resets it, as it does the shared limiter (THREAT-MODEL R-5).

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const PER_HOUR: u32 = 60;
const BURST: u32 = 30;

pub(crate) struct Ceiling {
    /// The theoretical arrival time: when the budget would be whole again.
    tat: Mutex<Option<Instant>>,
    interval: Duration,
    tolerance: Duration,
}

impl Ceiling {
    pub(crate) fn new() -> Ceiling {
        let interval = Duration::from_secs(3600) / PER_HOUR;
        Ceiling {
            tat: Mutex::new(None),
            interval,
            tolerance: interval * (BURST - 1),
        }
    }

    /// Spends one notice of the budget at `now`, or answers the whole seconds to wait, at least
    /// one. A refusal spends nothing.
    pub(crate) fn check(&self, now: Instant) -> Result<(), u32> {
        let mut stored = self.tat.lock().unwrap_or_else(PoisonError::into_inner);
        let tat = stored.map_or(now, |t| t.max(now));
        let earliest = tat.checked_sub(self.tolerance).unwrap_or(now);
        if earliest > now {
            let wait = earliest.duration_since(now);
            let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            return Err(u32::try_from(seconds).unwrap_or(u32::MAX).max(1));
        }
        *stored = Some(tat + self.interval);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_then_one_every_interval() {
        let c = Ceiling::new();
        let t0 = Instant::now();
        for _ in 0..BURST {
            assert_eq!(c.check(t0), Ok(()));
        }
        assert_eq!(c.check(t0), Err(60));
        assert_eq!(c.check(t0 + Duration::from_secs(59)), Err(1));
        assert_eq!(c.check(t0 + Duration::from_secs(60)), Ok(()));
        assert_eq!(c.check(t0 + Duration::from_secs(60)), Err(60));
    }
}
