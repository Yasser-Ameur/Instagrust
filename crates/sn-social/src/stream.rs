//! `GET /stream/counters` (DESIGN 4.5.2, THREAT-MODEL T39): server sent events with the like
//! and comment counts of up to 50 posts. The posts the viewer may not engage with are dropped
//! at connect and again at every visibility check while the stream is open, so neither their
//! counts nor whether they exist reach the stream. The counts at connect go out first; then
//! every tick, one event per post whose counts changed since its last event. A comment line
//! keeps the connection alive, and a session holds at most 3 streams.
//!
//! A stream ends at its lifetime and at `Social::end_streams`, and its end is decided outside
//! the body: `end_streams` marks every stream ended before it returns, and a timer task of the
//! stream's own marks it at its lifetime. Either frees the session's place at once, even when
//! the client stopped reading and nobody polls the body. The body selects on that mark in every
//! wait, a tick waiting on the flush gate included, so it ends at its next poll.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::Response;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, Id};
use tokio::time::Instant;

use crate::Social;
use crate::engage::ENGAGE_MANY_SQL;

/// The most distinct posts one stream follows (DESIGN 4.4.3).
pub(crate) const MAX_IDS: usize = 50;
/// The most entries the raw `post_ids` list may hold, repeats included (design choice), so a
/// request cannot make the parse long.
pub(crate) const MAX_RAW_IDS: usize = 200;
/// The most streams one session holds at once (DESIGN 4.5.2).
pub(crate) const MAX_PER_SESSION: usize = 3;
/// The Retry-After of a stream refused for the session's cap, in seconds (design choice): a
/// place frees when another stream of the session closes, at the latest at its lifetime.
const BUSY_RETRY_S: u32 = 30;

/// Counts go out every 2 s, a keepalive every 20 s, visibility is checked again every 30 s and
/// a stream ends after 10 minutes (design choices of DESIGN 4.5.2).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub(crate) tick: Duration,
    pub(crate) keepalive: Duration,
    pub(crate) recheck: Duration,
    pub(crate) lifetime: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            tick: Duration::from_secs(2),
            keepalive: Duration::from_secs(20),
            recheck: Duration::from_secs(30),
            lifetime: Duration::from_secs(600),
        }
    }
}

/// The ids of `post_ids`: decimal ids separated by commas, at most `MAX_RAW_IDS` entries, which
/// after repeats are removed name 1 to `MAX_IDS` posts; 422 otherwise.
pub(crate) fn parse_ids(value: Option<&str>) -> Result<Vec<Id>, ApiError> {
    let bad = || {
        ApiError::new(
            ErrorCode::ValidationFailed,
            "post_ids must name 1 to 50 posts, as ids separated by commas, in at most 200 entries",
        )
    };
    let value = value.filter(|v| !v.is_empty()).ok_or_else(bad)?;
    let mut ids: Vec<Id> = Vec::new();
    for (n, part) in value.split(',').enumerate() {
        if n >= MAX_RAW_IDS {
            return Err(bad());
        }
        let id: Id = part.parse().map_err(|_| bad())?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.len() > MAX_IDS {
        return Err(bad());
    }
    Ok(ids)
}

/// A session's place among its `MAX_PER_SESSION` streams, given back when it is dropped.
pub(crate) struct Place {
    social: Social,
    session: i64,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self
            .social
            .inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = held.get_mut(&self.session) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                held.remove(&self.session);
            }
        }
    }
}

/// What a stream's body, its timer and `Social::end_streams` share.
pub(crate) struct Shared {
    /// Turns true when the stream ended: its body sends nothing more.
    ended: tokio::sync::watch::Sender<bool>,
    /// The session's place, taken back when the stream ends or its body is dropped.
    place: std::sync::Mutex<Option<Place>>,
    /// The viewer, whose streams `Social::end_streams_of` ends.
    viewer: Id,
}

impl Shared {
    /// Marks the stream ended and gives its place back, before it returns.
    pub(crate) fn end(&self) {
        self.ended.send_replace(true);
        let place = self
            .place
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(place);
    }

    /// Resolves once the stream ended.
    async fn until_ended(&self) {
        let mut ended = self.ended.subscribe();
        let _ = ended.wait_for(|e| *e).await;
    }
}

/// What a stream holds between the events it sends.
struct Live {
    social: Social,
    viewer: Id,
    ids: Vec<Id>,
    /// The (likes, comments) of each post's last event.
    sent: HashMap<Id, (i64, i64)>,
    timing: Timing,
    next_tick: Instant,
    next_keepalive: Instant,
    next_recheck: Instant,
    first: bool,
    shared: Arc<Shared>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.shared.end();
    }
}

impl Live {
    /// The (likes, comments) of every post of the stream. A post whose stored counters left
    /// memory is read again, its value taken from that read; one the read fails for is left out
    /// of this tick, never shown as zero.
    async fn current(&self) -> HashMap<Id, (i64, i64)> {
        let mut out = HashMap::with_capacity(self.ids.len());
        let mut missing = Vec::new();
        for id in &self.ids {
            match self.social.counts(*id) {
                Some(c) => {
                    out.insert(*id, (c.likes, c.comments));
                }
                None => missing.push(*id),
            }
        }
        match self.social.load_counts(&missing).await {
            Ok(loaded) => out.extend(
                loaded
                    .into_iter()
                    .map(|(id, c)| (id, (c.likes, c.comments))),
            ),
            Err(e) => tracing::debug!(error = %e, "counter stream reload failed"),
        }
        out
    }

    /// One `counts` event per post whose counts differ from its last event.
    async fn changed(&mut self) -> String {
        let current = self.current().await;
        let mut out = String::new();
        for id in &self.ids {
            let Some(&(likes, comments)) = current.get(id) else {
                continue;
            };
            if self.sent.get(id) != Some(&(likes, comments)) {
                self.sent.insert(*id, (likes, comments));
                let data = serde_json::json!({"post_id": id, "likes": likes, "comments": comments});
                out.push_str("event: counts\ndata: ");
                out.push_str(&data.to_string());
                out.push_str("\n\n");
            }
        }
        out
    }

    /// Keeps only the posts the viewer may still engage with, in one statement. A failed check
    /// ends the stream, since it can no longer tell what the viewer may see; the client
    /// reconnects and is checked at connect.
    async fn recheck(&mut self) -> bool {
        let raw: Vec<i64> = self.ids.iter().map(|id| id.as_i64()).collect();
        // A viewer who is no longer active, as a deletion request that raced the connect left
        // them, sees nothing more.
        match sqlx::query_scalar::<_, bool>("SELECT state = 0 FROM users WHERE id = $1")
            .bind(self.viewer.as_i64())
            .fetch_optional(self.social.pool())
            .await
        {
            Ok(Some(true)) => {}
            Ok(_) => return false,
            Err(e) => {
                tracing::debug!(error = %e, "counter stream viewer check failed");
                return false;
            }
        }
        match sqlx::query_scalar::<_, i64>(ENGAGE_MANY_SQL)
            .bind(self.viewer.as_i64())
            .bind(&raw)
            .fetch_all(self.social.pool())
            .await
        {
            Ok(seen) => {
                self.ids.retain(|id| seen.contains(&id.as_i64()));
                true
            }
            Err(e) => {
                tracing::debug!(error = %e, "counter stream visibility check failed");
                false
            }
        }
    }

    /// The next piece of the stream, or None when it ends: whatever the body waits on, its
    /// end wins.
    async fn next(mut self) -> Option<(Result<Bytes, Infallible>, Live)> {
        let shared = self.shared.clone();
        let out = tokio::select! {
            biased;
            () = shared.until_ended() => None,
            out = self.step() => out,
        };
        out.map(|bytes| (Ok(bytes), self))
    }

    /// Waits for the next event or keepalive; None when a failed visibility check ends the
    /// stream. The lifetime is the timer's to enforce, not this loop's.
    async fn step(&mut self) -> Option<Bytes> {
        if self.first {
            self.first = false;
            let out = self.changed().await;
            if !out.is_empty() {
                return Some(Bytes::from(out));
            }
        }
        loop {
            let wake = self
                .next_tick
                .min(self.next_keepalive)
                .min(self.next_recheck);
            tokio::time::sleep_until(wake).await;
            let now = Instant::now();
            if now >= self.next_recheck {
                self.next_recheck = now + self.timing.recheck;
                if !self.recheck().await {
                    return None;
                }
            }
            if now >= self.next_tick {
                self.next_tick = now + self.timing.tick;
                let out = self.changed().await;
                if !out.is_empty() {
                    return Some(Bytes::from(out));
                }
            }
            if now >= self.next_keepalive {
                self.next_keepalive = now + self.timing.keepalive;
                return Some(Bytes::from_static(b": keepalive\n\n"));
            }
        }
    }
}

impl Social {
    /// A place for one more stream of `session`; 429 when it holds `MAX_PER_SESSION` already.
    fn stream_place(&self, session: Id) -> Result<Place, ApiError> {
        let mut held = self
            .inner
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = held.entry(session.as_i64()).or_insert(0);
        if *n >= MAX_PER_SESSION {
            let mut e = ApiError::new(
                ErrorCode::RateLimited,
                "at most 3 counter streams per session",
            )
            .with_extra(serde_json::json!({"limit": "streams"}));
            e.retry_after_s = Some(BUSY_RETRY_S);
            return Err(e);
        }
        *n += 1;
        Ok(Place {
            social: self.clone(),
            session: session.as_i64(),
        })
    }

    /// Ends every counter stream: each is marked ended and gives its place back before this
    /// returns, and its body sends nothing more from its next poll. A stream opened after it is
    /// ended at its opening and sends nothing. The server calls it with the listener's stop,
    /// before the HTTP drain, so no stream holds the drain; the flusher calls it again at its
    /// own stop.
    pub fn end_streams(&self) {
        self.inner.streams_end.send_replace(true);
        let live: Vec<Weak<Shared>> = std::mem::take(
            &mut *self
                .inner
                .live_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for shared in live.iter().filter_map(Weak::upgrade) {
            shared.end();
        }
    }

    /// Ends the counter streams of one user, as their account asked to be deleted (PRD R49):
    /// each is marked ended and gives its place back before this returns. A stream opened by a
    /// request already in flight is ended by its next visibility check, which also reads the
    /// viewer's state.
    pub fn end_streams_of(&self, viewer: Id) {
        let live: Vec<Arc<Shared>> = self
            .inner
            .live_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|s| s.viewer == viewer)
            .collect();
        for shared in live {
            shared.end();
        }
    }

    /// Sets the visibility check period of the streams opened after it.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_stream_recheck(&self, every: Duration) {
        self.inner
            .stream_timing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recheck = every;
    }

    /// The counter stream of `ids` for `user`, the ids already parsed.
    pub(crate) async fn counter_stream(
        &self,
        user: &CurrentUser,
        ids: &[Id],
    ) -> Result<Response, ApiError> {
        let place = self.stream_place(user.session_id)?;
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let seen: Vec<i64> = sqlx::query_scalar(ENGAGE_MANY_SQL)
            .bind(user.user_id.as_i64())
            .bind(&raw)
            .fetch_all(self.pool())
            .await
            .map_err(|e| sn_db::map_err("reading the streamed posts", e))?;
        // The asked order, invisible ids dropped.
        let ids: Vec<Id> = ids
            .iter()
            .copied()
            .filter(|id| seen.contains(&id.as_i64()))
            .collect();
        let timing = *self
            .inner
            .stream_timing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let end = now + timing.lifetime;
        let shared = Arc::new(Shared {
            ended: tokio::sync::watch::Sender::new(false),
            place: std::sync::Mutex::new(Some(place)),
            viewer: user.user_id,
        });
        {
            // Under the registry's lock: `end_streams` turns its flag before it takes the lock,
            // so a stream either is in the registry it ends or sees the flag here.
            let mut live = self
                .inner
                .live_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            live.retain(|w| w.strong_count() > 0);
            if *self.inner.streams_end.borrow() {
                shared.end();
            } else {
                live.push(Arc::downgrade(&shared));
            }
        }
        let timer = shared.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep_until(end) => {}
                () = timer.until_ended() => {}
            }
            timer.end();
        });
        let live = Live {
            social: self.clone(),
            viewer: user.user_id,
            ids,
            sent: HashMap::new(),
            timing,
            next_tick: now + timing.tick,
            next_keepalive: now + timing.keepalive,
            next_recheck: now + timing.recheck,
            first: true,
            shared,
        };
        let body = Body::from_stream(futures_util::stream::unfold(live, Live::next));
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-store")
            .body(body)
            .map_err(|e| ApiError::internal("building a counter stream", &e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DESIGN 4.5.2's periods: counts every 2 s, a keepalive every 20 s, visibility checked
    /// again every 30 s, a stream ended after 10 minutes.
    #[test]
    fn the_default_timing_is_the_designed_one() {
        let t = Timing::default();
        assert_eq!(
            (t.tick, t.keepalive, t.recheck, t.lifetime),
            (
                Duration::from_secs(2),
                Duration::from_secs(20),
                Duration::from_secs(30),
                Duration::from_secs(600)
            )
        );
    }
}
