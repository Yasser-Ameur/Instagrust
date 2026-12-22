//! Argon2id password hashing behind a gate (DESIGN 4.2.5, THREAT-MODEL T3).
//!
//! At most `auth.argon2_max_concurrent` hashes run at once and `auth.argon2_queue` more wait;
//! any request beyond those is refused at once with 429 and Retry-After 1, before it touches the
//! database. A hash runs on a blocking thread, never while the caller holds a database
//! connection. A login for a user without a password hash verifies a dummy hash made with the
//! same parameters, so an unknown username costs what a wrong password costs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use sn_core::{ApiError, ErrorCode};
use tokio::sync::Semaphore;

/// Random salt bytes per hash.
const SALT_LEN: usize = 16;

pub(crate) struct Hasher {
    params: Params,
    gauges: Gauges,
    permits: Arc<Semaphore>,
    /// Places held: running, queued for a hash place, or still looking up the user. At most
    /// `limit`.
    admitted: Arc<AtomicUsize>,
    /// Places held by requests that have not asked for a hash place yet.
    lookups: Arc<AtomicUsize>,
    max_concurrent: usize,
    limit: usize,
    stats: Arc<Stats>,
    /// A hash of a random password with the configured parameters.
    dummy_phc: String,
}

/// Counters the tests read: the most hashes that ran at once, the most held at once (running and
/// waiting), the passwords verified and the passwords hashed.
#[derive(Default)]
pub(crate) struct Stats {
    running: AtomicUsize,
    pub(crate) peak_running: AtomicUsize,
    pub(crate) peak_admitted: AtomicUsize,
    pub(crate) verifications: AtomicU64,
    pub(crate) hashes: AtomicU64,
    pub(crate) refused: AtomicU64,
}

#[cfg(test)]
impl Stats {
    pub(crate) fn reset_peaks(&self) {
        self.peak_running.store(0, Ordering::SeqCst);
        self.peak_admitted.store(0, Ordering::SeqCst);
    }
}

/// The gate's metrics. `running` is the hash places in use, never above `argon2_max_concurrent`;
/// `waiting` is the requests queued for a hash place, never above `argon2_queue`. A request that
/// holds a gate place but is still looking up its user is in neither.
#[derive(Clone)]
struct Gauges {
    running: sn_core::Gauge,
    waiting: sn_core::Gauge,
    refused: sn_core::Counter,
}

impl Gauges {
    fn new(metrics: &sn_core::Metrics) -> Gauges {
        Gauges {
            running: metrics.gauge("sn_auth_hash_running", &[]),
            waiting: metrics.gauge("sn_auth_hash_waiting", &[]),
            refused: metrics.counter("sn_auth_hash_refused_total", &[]),
        }
    }

    /// Publishes the current counts. The permits in use are read first: a place given back or
    /// handed to a queued request between the reads can then only make `waiting` read low.
    fn publish(&self, places: &Places) {
        let in_use = places
            .max_concurrent
            .saturating_sub(places.permits.available_permits());
        let held = places.admitted.load(Ordering::SeqCst);
        let lookups = places.lookups.load(Ordering::SeqCst);
        let waiting = held.saturating_sub(lookups).saturating_sub(in_use);
        self.running.set(i64::try_from(in_use).unwrap_or(i64::MAX));
        self.waiting.set(i64::try_from(waiting).unwrap_or(i64::MAX));
    }
}

/// What the gauges read, shared by the gate and its tickets.
struct Places {
    permits: Arc<Semaphore>,
    max_concurrent: usize,
    admitted: Arc<AtomicUsize>,
    lookups: Arc<AtomicUsize>,
}

impl Places {
    fn of(hasher: &Hasher) -> Places {
        Places {
            permits: hasher.permits.clone(),
            max_concurrent: hasher.max_concurrent,
            admitted: hasher.admitted.clone(),
            lookups: hasher.lookups.clone(),
        }
    }
}

/// A place in the gate. Dropping it gives the place back, also when the request is dropped while
/// its hash still runs: the ticket moves into the hashing thread.
pub(crate) struct Ticket {
    gauges: Gauges,
    places: Places,
    /// True once the request asked for a hash place, so it no longer counts as a lookup.
    queued: bool,
    params: Params,
    stats: Arc<Stats>,
    dummy_phc: String,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.queued {
            self.places.lookups.fetch_sub(1, Ordering::SeqCst);
        }
        self.places.admitted.fetch_sub(1, Ordering::SeqCst);
        self.gauges.publish(&self.places);
    }
}

impl Hasher {
    pub(crate) fn new(
        cfg: &sn_core::AuthConfig,
        metrics: &sn_core::Metrics,
    ) -> Result<Hasher, String> {
        let params = Params::new(cfg.argon2_m_kib, cfg.argon2_t, cfg.argon2_p, None)
            .map_err(|e| format!("invalid Argon2 parameters: {e}"))?;
        if cfg.argon2_max_concurrent == 0 {
            return Err("auth.argon2_max_concurrent must be at least 1".to_owned());
        }
        let mut throwaway = [0u8; 32];
        getrandom::fill(&mut throwaway).map_err(|e| format!("no random bytes: {e}"))?;
        let dummy_phc =
            hash_with(&params, &throwaway).map_err(|e| format!("hashing failed: {e}"))?;
        let hasher = Hasher {
            params,
            gauges: Gauges::new(metrics),
            permits: Arc::new(Semaphore::new(cfg.argon2_max_concurrent)),
            admitted: Arc::new(AtomicUsize::new(0)),
            lookups: Arc::new(AtomicUsize::new(0)),
            max_concurrent: cfg.argon2_max_concurrent,
            limit: cfg.argon2_max_concurrent.saturating_add(cfg.argon2_queue),
            stats: Arc::new(Stats::default()),
            dummy_phc,
        };
        hasher.gauges.publish(&Places::of(&hasher));
        Ok(hasher)
    }

    /// Takes a place in the gate, or refuses with 429 when every place is held.
    pub(crate) fn admit(&self) -> Result<Ticket, ApiError> {
        let held = self
            .admitted
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < self.limit).then_some(n + 1)
            })
            .map_err(|_| {
                self.stats.refused.fetch_add(1, Ordering::SeqCst);
                self.gauges.refused.inc();
                busy()
            })?;
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.stats
            .peak_admitted
            .fetch_max(held + 1, Ordering::SeqCst);
        let places = Places::of(self);
        self.gauges.publish(&places);
        Ok(Ticket {
            gauges: self.gauges.clone(),
            places,
            queued: false,
            params: self.params.clone(),
            stats: self.stats.clone(),
            dummy_phc: self.dummy_phc.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    /// Places held now, running and waiting.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.admitted.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn dummy_phc(&self) -> &str {
        &self.dummy_phc
    }
}

impl Ticket {
    /// The PHC string of a fresh salted hash of `password`.
    pub(crate) async fn hash(self, password: String) -> Result<String, ApiError> {
        let params = self.params.clone();
        let stats = self.stats.clone();
        self.run(move || {
            stats.hashes.fetch_add(1, Ordering::SeqCst);
            hash_with(&params, password.as_bytes())
        })
        .await?
        .map_err(|e| ApiError::internal("hashing a password", &e))
    }

    /// True when `password` matches `phc`. Without a stored hash it verifies the dummy hash and
    /// answers false, so both cases take the same path and about the same time.
    pub(crate) async fn verify(
        self,
        password: String,
        phc: Option<String>,
    ) -> Result<bool, ApiError> {
        let stored = phc.is_some();
        let phc = phc.unwrap_or_else(|| self.dummy_phc.clone());
        let stats = self.stats.clone();
        let matched = self
            .run(move || {
                stats.verifications.fetch_add(1, Ordering::SeqCst);
                match Argon2::default().verify_password(password.as_bytes(), phc.as_str()) {
                    Ok(()) => true,
                    Err(argon2::password_hash::Error::PasswordInvalid) => false,
                    Err(e) => {
                        tracing::error!(error = %e, "a stored password hash could not be read");
                        false
                    }
                }
            })
            .await?;
        Ok(stored && matched)
    }

    /// Waits for one of the running places, then runs `work` on a blocking thread that holds the
    /// ticket and the permit until it ends.
    async fn run<R: Send + 'static>(
        mut self,
        work: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, ApiError> {
        // From here the request is queued for a hash place, no longer looking up its user.
        self.queued = true;
        self.places.lookups.fetch_sub(1, Ordering::SeqCst);
        self.gauges.publish(&self.places);
        let permit = self
            .places
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| ApiError::internal("the hashing gate is closed", &e))?;
        self.gauges.publish(&self.places);
        let stats = self.stats.clone();
        tokio::task::spawn_blocking(move || {
            let running = stats.running.fetch_add(1, Ordering::SeqCst) + 1;
            stats.peak_running.fetch_max(running, Ordering::SeqCst);
            let out = work();
            stats.running.fetch_sub(1, Ordering::SeqCst);
            // The hash place first, then the gate place, whose drop publishes the counts.
            drop(permit);
            drop(self);
            out
        })
        .await
        .map_err(|e| ApiError::internal("the hashing task failed", &e))
    }
}

fn hash_with(params: &Params, password: &[u8]) -> Result<String, argon2::password_hash::Error> {
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| argon2::password_hash::Error::RngFailure)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone());
    Ok(argon.hash_password_with_salt(password, &salt)?.to_string())
}

fn busy() -> ApiError {
    ApiError::new(
        ErrorCode::RateLimited,
        "too many password checks at once, try again",
    )
}
