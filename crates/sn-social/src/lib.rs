//! Posts of every kind and stories: creation, publication once the media settle, deletion, the
//! post, profile and story reads, the story tray's source and the expiry of stories, the hydration
//! every feed uses, the avatar, the chronological home feed served from SQL until the feed crate
//! exists, engagement (likes, comments, not interested, shares, the counters written behind and
//! their stream), the hooks moderation calls, and a user's purge and export (DESIGN 4.2.8, 4.3.6,
//! 4.4.3, 4.5.2, 4.9.2, 6.2).
//!
//! Instants, photos each mutual follower opens once, live in the module `instants`.
//!
//! Visibility follows THREAT-MODEL section 6 and is applied in the SQL that loads a post, so a
//! post the viewer may not see is never loaded and answers 404 exactly like a missing one.
//!
//! Lock order, the same in every writer: the author's post creation lock (class 7005), the
//! author's `users` row `FOR KEY SHARE` (the authors' rows in ascending id for a settle), media
//! rows (through `MediaForPosts`), post rows, the author's `user_counters` row, then the publish
//! lock (class 7006). The `users` row comes before the posts so that the counter row's insert,
//! whose foreign key asks for that row, never waits on a purge that holds it and waits for a
//! post (Revision 50). A post is published only while its writer holds the publish lock, which it
//! keeps until its commit, so feed ids increase in commit order. A delete locks its post before
//! the post's media: those media belong to that post alone, and no writer holding one of them
//! waits on a post. A delete, a moderation removal and a story expiry then delete the post's
//! notifications in ascending id order. Social events go out only after the transaction that
//! caused them has committed.
//!
//! An engagement write (like, comment, not interested) locks, in this order: for a comment the
//! post's comment queue in this process, before it takes a connection (at most 3 s of waiting
//! for its turn, and once it holds it at most 1 s for the locks below, 503 past either); then,
//! before anything else in the database, the `users` rows of the author and of the viewer in
//! ascending id order, the author's `FOR KEY SHARE` and the viewer's `FOR SHARE` (a write whose
//! user was removed meanwhile answers 404); then the viewer's follow row of the author
//! `FOR SHARE` when there is one, the post `FOR SHARE` in its visibility statement, then for a
//! comment the post's order lock (`pg_advisory_xact_lock` on the whole post id), then
//! `Graph::notify`'s lock (class 7004). The notification's foreign key on the author's row takes
//! `KEY SHARE`, which the write already holds, so it never waits on that row late. `KEY SHARE`
//! and `SHARE` are compatible with each other and with a plain update of the row, so two
//! viewers' writes on one author never wait for each other, and the author's own row updates
//! never wait for them. A block of the pair takes both `users` rows `FOR UPDATE` in ascending id
//! order and an unfollow or a remove follower deletes the follow row, so each of them either
//! commits first and is seen (404) or waits for the write. `purge_user` takes the purged user's
//! `users` row `FOR UPDATE` first and no other `users` row, then their posts, comments before
//! notifications (the module `purge` gives the whole order); a write touching that user holds
//! the row already or waits on it, so the two only wait for each other. A privacy change of the author (public to private) updates the
//! author's row without a key, which `KEY SHARE` does not block: a non follower's like or
//! comment can commit while the change is open, not only after it. The row stays and the
//! reconcile does not remove it; it counts. The reader who made it no longer sees the post once
//! the change commits (404), so not their like either; the author and the followers see it and
//! the author gets its notification like any other. Whether it should be refused is the owner's
//! open question.

use std::sync::Arc;

use serde::Serialize;
use sn_core::{ApiError, Bus, Id, IdGen, ImageRef, MediaView};

mod comments;
mod counters;
mod engage;
mod instants;
mod moderation;
mod notes;
#[cfg(test)]
mod plan_tests;
mod purge;
mod reads;
mod routes;
mod settle;
mod stories;
mod stream;
mod sweep;
mod write;

pub use instants::{ModInstant, OwnView, TileView};
pub use notes::{
    NOTE_MAX_GRAPHEMES, NOTE_TTL_HOURS, NOTE_VISIBLE_SQL, NoteLikers, NoteList, NoteView,
};
pub use routes::router;
pub use sweep::SWEEP_EVERY;

/// The port through which sn-social uses media. Implemented by sn-api over sn_media::Media; faked in sn-social's tests.
#[derive(Clone, Debug)]
pub struct AttachedMedia {
    pub media_id: Id,
    /// UploadPurpose in snake_case.
    pub purpose: String,
    pub ready: bool,
    pub failed: bool,
    pub duration_ms: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

pub trait MediaForPosts: Send + Sync + 'static {
    fn attach<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        owner: Id,
        ids: &'a [Id],
    ) -> sn_core::BoxFut<'a, Result<Vec<AttachedMedia>, ApiError>>;
    fn views<'a>(&'a self, ids: &'a [Id]) -> sn_core::BoxFut<'a, Result<Vec<MediaView>, ApiError>>;
    fn image_ref<'a>(
        &'a self,
        media_id: Id,
    ) -> sn_core::BoxFut<'a, Result<Option<ImageRef>, sqlx::Error>>;
    fn release<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>>;
    /// The bytes of a ready image, which an instant's open answers itself because its photo has
    /// no address. A service without photos answers none.
    fn read_image<'a>(
        &'a self,
        media_id: Id,
    ) -> sn_core::BoxFut<'a, Result<Option<ImageBytes>, ApiError>> {
        let _ = media_id;
        Box::pin(async { Ok(None) })
    }
    /// Where the largest rendition of an instant's photo is kept. A service without photos has
    /// none, which refuses every instant.
    fn image_source<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        media_id: Id,
    ) -> sn_core::BoxFut<'a, Result<Option<PhotoPlace>, sqlx::Error>> {
        let _ = (conn, media_id);
        Box::pin(async { Ok(None) })
    }
}

/// Where one rendition of an instant's photo is kept, which the instant remembers so that the
/// photo stays reachable for moderators whatever becomes of its asset.
#[derive(Clone, Debug)]
pub struct PhotoPlace {
    pub key: Vec<u8>,
    pub ext: i16,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// A photo as an instant's open answers it.
#[derive(Debug)]
pub struct ImageBytes {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

// Blocked hashes and evidence holds are not on this port: sn-safety calls sn_media::Media directly.

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Counts {
    pub likes: i64,
    pub comments: i64,
    pub views: i64,
    pub completions: i64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PostCounts {
    pub likes: i64,
    pub comments: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PostView {
    pub id: Id,
    pub author: sn_accounts::UserBrief,
    /// photo, video, reel or story.
    pub kind: String,
    /// processing, published, failed or removed.
    pub state: String,
    pub caption: String,
    pub media: Vec<MediaView>,
    pub created_at: String,
    pub published_at: Option<String>,
    /// RFC 3339.
    pub expires_at: Option<String>,
    pub counts: PostCounts,
    pub liked: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PostMeta {
    pub post_id: Id,
    pub feed_id: Id,
    pub author_id: Id,
    pub kind: sn_core::PostKind,
    pub restricted: bool,
    pub is_video: bool,
    pub caption_chars: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType {
    Unknown = 0,
    Post = 1,
    Comment = 2,
    User = 3,
    Message = 4,
    Note = 5,
    Instant = 6,
}

#[derive(Debug)]
pub struct RemovedContent {
    pub owner_id: Id,
    pub media_ids: Vec<Id>,
    /// The author had deleted the content already (an instant's tombstone): the removal is
    /// recorded for the reporters and the audit log, and tells the author nothing.
    pub deleted_by_author: bool,
}

/// A test hook: called at the named points of a write (`attached`, `publish_locked`,
/// `committing`, `settle_locked`, `delete_locked`), of a home page (`home_window`), of a
/// counter flush after its statement (`counters_written`), of the flusher before a regular
/// flush (`regular_flush`), of a reconcile before each batch and before its retry (`reconcile_batch`, `reconcile_retry`), of a comment after its id is minted
/// (`comment_minted`), of an engagement write once it holds its locks (`engage_locked`), and
/// between a counted write's commit and its delta (`delta_pending`), it returns a future
/// awaited there, so a test can hold the work at that point. Exists only with the
/// `test-seams` feature.
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub type Seam = Arc<dyn Fn(&'static str) -> sn_core::BoxFut<'static, ()> + Send + Sync>;

/// How many posts' counters the in memory copy keeps (design choice); the least recently used
/// leave first, and every hydration reads its posts' counters again.
const COUNTS_CACHE_ENTRIES: u64 = 100_000;

#[derive(Clone)]
pub struct Social {
    inner: Arc<Inner>,
}

struct Inner {
    pool: sqlx::PgPool,
    ids: Arc<IdGen>,
    accounts: sn_accounts::Accounts,
    graph: sn_graph::Graph,
    media: Arc<dyn MediaForPosts>,
    bus: Bus,
    /// The stored counters as last read or written, which `counts` adds the pending deltas to.
    counts: std::sync::RwLock<moka::sync::Cache<i64, Counts>>,
    /// Deltas committed and not yet written to `post_counters`, by post id modulo the shards.
    pending: [counters::Shard; counters::SHARDS],
    /// See the module `counters`.
    flush_gate: tokio::sync::RwLock<()>,
    apply_gate: tokio::sync::RwLock<()>,
    /// Turns true at `Social::end_streams`, which ends every counter stream and refuses none:
    /// a stream opened after it ends at once.
    streams_end: tokio::sync::watch::Sender<bool>,
    flush_failed: sn_core::Counter,
    /// Posts a reconcile run left for the next one, their counter row locked elsewhere.
    reconcile_skipped: sn_core::Counter,
    /// The last post of the last batch a reconcile run finished, `i64::MIN` once a run reaches
    /// the end: where a cut run resumes.
    reconcile_after: std::sync::atomic::AtomicI64,
    /// Posts a reconcile run skipped for a locked counter row and has not tried again yet,
    /// carried over a cut run to the end of the run that resumes it.
    reconcile_skipped_posts: std::sync::Mutex<Vec<i64>>,
    /// The longest the last flush at shutdown may take, in milliseconds.
    last_flush_limit_ms: std::sync::atomic::AtomicU64,
    /// The statement timeout of one reconcile batch, in milliseconds.
    reconcile_statement_limit_ms: std::sync::atomic::AtomicU64,
    /// Every open counter stream, which `Social::end_streams` ends.
    live_streams: std::sync::Mutex<Vec<std::sync::Weak<stream::Shared>>>,
    /// The counter streams each session holds open.
    streams: std::sync::Mutex<std::collections::HashMap<i64, usize>>,
    /// Each post's comment queue while a comment of it is in flight (`comments::CommentTurn`).
    comment_queues: std::sync::Mutex<std::collections::HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    /// The counter streams' tick, keepalive and lifetime (DESIGN 4.5.2).
    stream_timing: std::sync::RwLock<stream::Timing>,
    published: sn_core::Counter,
    failed: sn_core::Counter,
    limited_post: sn_core::Counter,
    limited_posts_per_day: sn_core::Counter,
    limited_feed: sn_core::Counter,
    limited_read: sn_core::Counter,
    limited_delete: sn_core::Counter,
    limited_like: sn_core::Counter,
    limited_comment: sn_core::Counter,
    limited_note: sn_core::Counter,
    swept_settled: sn_core::Counter,
    swept_stranded: sn_core::Counter,
    /// The places of `write::PUBLISH_SLOTS`: a create or settle that may publish holds one from
    /// before it takes its connection to its commit.
    publishers: Arc<tokio::sync::Semaphore>,
    /// `instants.archive_days`, set by `Social::set_instants_archive_days`.
    instants_archive_days: std::sync::atomic::AtomicU32,
    #[cfg(feature = "test-seams")]
    seam: std::sync::RwLock<Option<Seam>>,
}

impl Social {
    #[allow(
        clippy::too_many_arguments,
        reason = "the signature of DESIGN 4.2.8, which sn-api calls"
    )]
    pub fn new(
        pool: sqlx::PgPool,
        ids: Arc<IdGen>,
        accounts: sn_accounts::Accounts,
        graph: sn_graph::Graph,
        media: Arc<dyn MediaForPosts>,
        jobs: sn_jobs::JobQueue,
        bus: Bus,
        metrics: sn_core::Metrics,
    ) -> Social {
        // No job is enqueued here yet; the parameter is part of the interface the later social
        // tracks complete.
        let _ = jobs;
        Social {
            inner: Arc::new(Inner {
                pool,
                ids,
                accounts,
                graph,
                media,
                bus,
                counts: std::sync::RwLock::new(moka::sync::Cache::new(COUNTS_CACHE_ENTRIES)),
                pending: std::array::from_fn(|_| counters::Shard::default()),
                flush_gate: tokio::sync::RwLock::new(()),
                apply_gate: tokio::sync::RwLock::new(()),
                streams_end: tokio::sync::watch::Sender::new(false),
                flush_failed: metrics.counter("sn_social_counter_flush_failures_total", &[]),
                reconcile_skipped: metrics
                    .counter("sn_social_counter_reconcile_skipped_total", &[]),
                reconcile_after: std::sync::atomic::AtomicI64::new(i64::MIN),
                reconcile_skipped_posts: std::sync::Mutex::default(),
                last_flush_limit_ms: std::sync::atomic::AtomicU64::new(
                    u64::try_from(counters::LAST_FLUSH_LIMIT.as_millis()).unwrap_or(10_000),
                ),
                reconcile_statement_limit_ms: std::sync::atomic::AtomicU64::new(
                    u64::try_from(counters::RECONCILE_STATEMENT_LIMIT.as_millis()).unwrap_or(5_000),
                ),
                live_streams: std::sync::Mutex::default(),
                streams: std::sync::Mutex::default(),
                comment_queues: std::sync::Mutex::default(),
                stream_timing: std::sync::RwLock::new(stream::Timing::default()),
                published: metrics.counter("sn_social_posts_published_total", &[]),
                failed: metrics.counter("sn_social_posts_failed_total", &[]),
                limited_post: metrics.counter("sn_rate_limited_total", &[("action", "post")]),
                limited_posts_per_day: metrics
                    .counter("sn_rate_limited_total", &[("action", "posts_per_day")]),
                limited_feed: metrics.counter("sn_rate_limited_total", &[("action", "feed")]),
                limited_read: metrics.counter("sn_rate_limited_total", &[("action", "graph_read")]),
                limited_delete: metrics
                    .counter("sn_rate_limited_total", &[("action", "post_delete")]),
                limited_like: metrics.counter("sn_rate_limited_total", &[("action", "like")]),
                limited_comment: metrics.counter("sn_rate_limited_total", &[("action", "comment")]),
                limited_note: metrics.counter("sn_rate_limited_total", &[("action", "note")]),
                swept_settled: metrics
                    .counter("sn_social_posts_swept_total", &[("outcome", "settled")]),
                swept_stranded: metrics
                    .counter("sn_social_posts_swept_total", &[("outcome", "stranded")]),
                publishers: Arc::new(tokio::sync::Semaphore::new(write::PUBLISH_SLOTS)),
                instants_archive_days: std::sync::atomic::AtomicU32::new(365),
                #[cfg(feature = "test-seams")]
                seam: std::sync::RwLock::new(None),
            }),
        }
    }

    /// Publishes a social event on the bus; callers do so only after their commit.
    pub fn emit(&self, ev: sn_core::SocialEvent) {
        self.inner.bus.publish(ev);
    }

    /// media.settled, the job that publishes a waiting post; posts.sweep, which reruns it for
    /// posts left waiting and fails those stranded; story.expire, which deletes expired stories; note.expire, which deletes expired notes;
    /// and counters.reconcile, which recomputes the like and comment counts from their rows
    /// (DESIGN 4.11).
    pub fn handlers(&self) -> Vec<Arc<dyn sn_jobs::JobHandler>> {
        vec![
            Arc::new(settle::Settled {
                social: self.clone(),
            }),
            Arc::new(sweep::Sweep {
                social: self.clone(),
            }),
            Arc::new(stories::Expire {
                social: self.clone(),
            }),
            Arc::new(notes::Expire {
                social: self.clone(),
            }),
            Arc::new(counters::Reconcile {
                social: self.clone(),
            }),
            Arc::new(instants::Expire {
                social: self.clone(),
            }),
            Arc::new(instants::Archive {
                social: self.clone(),
            }),
        ]
    }

    /// The periodic jobs sn-api gives `spawn_runner`: posts.sweep every `SWEEP_EVERY`,
    /// story.expire hourly and counters.reconcile daily.
    pub fn periodic() -> Vec<sn_jobs::Periodic> {
        vec![
            sn_jobs::Periodic {
                kind: "posts.sweep",
                every: SWEEP_EVERY,
            },
            sn_jobs::Periodic {
                kind: "story.expire",
                every: stories::EXPIRE_EVERY,
            },
            sn_jobs::Periodic {
                kind: "note.expire",
                every: notes::EXPIRE_EVERY,
            },
            sn_jobs::Periodic {
                kind: "counters.reconcile",
                every: counters::RECONCILE_EVERY,
            },
            sn_jobs::Periodic {
                kind: "instants.expire",
                every: instants::EVERY,
            },
            sn_jobs::Periodic {
                kind: "instants.archive",
                every: instants::EVERY,
            },
        ]
    }

    /// Sets how long an author keeps sent instants, from `instants.archive_days` (365 until set).
    pub fn set_instants_archive_days(&self, days: u32) {
        self.inner
            .instants_archive_days
            .store(days, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn archive_days(&self) -> u32 {
        self.inner
            .instants_archive_days
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn accounts(&self) -> &sn_accounts::Accounts {
        &self.inner.accounts
    }

    /// Sets or clears the test hook of `Seam`.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_seam(&self, seam: Option<Seam>) {
        *self
            .inner
            .seam
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = seam;
    }

    /// Sets the counter streams' tick, keepalive and lifetime for the streams opened after it.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_stream_timing(
        &self,
        tick: std::time::Duration,
        keepalive: std::time::Duration,
        lifetime: std::time::Duration,
    ) {
        let mut timing = self
            .inner
            .stream_timing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        timing.tick = tick;
        timing.keepalive = keepalive;
        timing.lifetime = lifetime;
    }

    /// Sets the longest the last flush at shutdown may take.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_last_flush_limit(&self, limit: std::time::Duration) {
        self.inner.last_flush_limit_ms.store(
            u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Sets the statement timeout of one reconcile batch.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_reconcile_statement_limit(&self, limit: std::time::Duration) {
        self.inner.reconcile_statement_limit_ms.store(
            u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Replaces the copy of the stored counters with an empty one holding at most `entries`
    /// posts, as if every post had been evicted.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn set_counts_capacity(&self, entries: u64) {
        *self
            .inner
            .counts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = moka::sync::Cache::new(entries);
    }

    /// Awaits the test hook at `point`; without the `test-seams` feature it does nothing.
    pub(crate) async fn seam(&self, point: &'static str) {
        #[cfg(feature = "test-seams")]
        {
            let hook = self
                .inner
                .seam
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook(point).await;
            }
        }
        #[cfg(not(feature = "test-seams"))]
        let _ = point;
    }
}

#[cfg(test)]
mod target_type_tests {
    use super::TargetType;

    /// The number is stored in `reports.target_type` and the moderation tables, and written in
    /// SQL literals, so a value never moves and two targets never share one.
    #[test]
    fn the_discriminants_are_pinned() {
        let all = [
            (TargetType::Unknown, 0, "unknown"),
            (TargetType::Post, 1, "post"),
            (TargetType::Comment, 2, "comment"),
            (TargetType::User, 3, "user"),
            (TargetType::Message, 4, "message"),
            (TargetType::Note, 5, "note"),
            (TargetType::Instant, 6, "instant"),
        ];
        for (t, n, name) in all {
            assert_eq!(t as i16, n, "{name}");
            assert_eq!(serde_json::to_value(t).unwrap(), name);
        }
        let mut numbers: Vec<i16> = all.iter().map(|(t, ..)| *t as i16).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), all.len(), "two targets share a number");
    }
}
