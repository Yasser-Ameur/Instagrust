//! Post counters with write behind (DECISIONS 6, DESIGN 4.2.8, 4.11): a like, comment or view
//! adds a delta in memory after its commit, `counts` answers the flushed value plus the pending
//! delta, and the flusher writes the deltas to `post_counters` every period. A crash loses the
//! pending deltas but not the rows they count, so `counters.reconcile` recomputes the like and
//! comment counts from the rows every day.
//!
//! Two gates keep the stored value plus the pending delta equal to the rows:
//! - `apply_gate`: a writer holds it shared from just before its commit until its delta is
//!   added, so a reconcile holding it whole sees every committed row's delta in memory.
//! - `flush_gate`: a flush and a reconcile hold it whole while they write `post_counters` and
//!   move the written deltas out of memory; a load of stored values holds it shared, so it never
//!   reads a value the memory still adds a delta to.
//!
//! No counter is ever shown or stored below zero.

use std::collections::HashMap;
use std::time::Duration;

use sn_core::Id;
use sn_jobs::{ClaimedJob, JobError, JobHandler};

use crate::{Counts, Social};

/// The pending deltas are split over this many locks by post id (DECISIONS 6: sharded counters).
pub(crate) const SHARDS: usize = 16;
/// How many posts one flush statement writes (design choice).
const BATCH: usize = 1_000;
/// How many posts one reconcile batch counts (design choice). The batch holds the flush gate
/// and the apply gate whole for its one statement, so flushes and counted writes wait at most
/// that long: a measurement showed 1.79 s for 20,000 posts of 10 likes, about 9 ms per batch.
const RECONCILE_BATCH: i64 = 100;
/// The statement timeout of one reconcile batch (design choice, a test may set another), the bound on how long it holds
/// both gates whatever a post's rows: past it the statement is cancelled, the gates are let go
/// and the run fails, to be resumed.
pub(crate) const RECONCILE_STATEMENT_LIMIT: Duration = Duration::from_secs(5);
/// The lock timeout of one reconcile batch (design choice). A locked counter row is skipped
/// without a wait; any other lock the batch would wait on (a table lock) fails the run after
/// this long instead of holding both gates.
const RECONCILE_LOCK_LIMIT: Duration = Duration::from_millis(200);
/// How often `counters.reconcile` runs (DESIGN 4.11).
pub(crate) const RECONCILE_EVERY: Duration = Duration::from_secs(24 * 3600);
/// The longest the last flush at shutdown may take (design choice), well inside the 70 s the
/// server gives its background tasks. Its statements run under a statement timeout of what is
/// left, so a flush given up is cancelled in the database and its deltas stay owed.
pub(crate) const LAST_FLUSH_LIMIT: Duration = Duration::from_secs(10);
/// The longest a regular flush may take (design choice): past it the database cancels its
/// statement, it commits nothing, and its deltas wait for the next flush.
const FLUSH_LIMIT: Duration = Duration::from_secs(5);
/// How long past its limit the last flush's task is waited for, should a commit hang: the
/// statement timeout has fired by then.
const LAST_FLUSH_SLACK: Duration = Duration::from_secs(2);

/// A change not yet written to `post_counters`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Delta {
    pub(crate) likes: i64,
    pub(crate) comments: i64,
    pub(crate) views: i64,
    pub(crate) completions: i64,
}

impl Delta {
    fn is_zero(&self) -> bool {
        *self == Delta::default()
    }

    fn add(&mut self, d: Delta) {
        self.likes += d.likes;
        self.comments += d.comments;
        self.views += d.views;
        self.completions += d.completions;
    }

    fn sub(&mut self, d: Delta) {
        self.likes -= d.likes;
        self.comments -= d.comments;
        self.views -= d.views;
        self.completions -= d.completions;
    }
}

pub(crate) type Shard = std::sync::Mutex<HashMap<i64, Delta>>;

/// Adds each delta to its post's stored counters, never below zero, and returns the new rows.
/// A post with no counter row (gone with its post) writes nothing.
const FLUSH_SQL: &str = "UPDATE post_counters pc SET \
       like_count = greatest(pc.like_count + d.l, 0), \
       comment_count = greatest(pc.comment_count + d.c, 0), \
       view_count = greatest(pc.view_count + d.v, 0), \
       completion_count = greatest(pc.completion_count + d.k, 0) \
     FROM unnest($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[]) \
       AS d(post_id, l, c, v, k) \
     WHERE pc.post_id = d.post_id \
     RETURNING pc.post_id, pc.like_count, pc.comment_count, pc.view_count, pc.completion_count";

/// The counter rows of a flush batch, locked in ascending post id before the batch is written:
/// the one order of `post_counters` rows in this crate (the purge deletes them in it too), so a
/// flush and a purge never wait on each other in a circle.
const LOCK_COUNTERS_SQL: &str =
    "SELECT post_id FROM post_counters WHERE post_id = ANY($1) ORDER BY post_id FOR UPDATE";

const COUNTS_SQL: &str = "SELECT post_id, like_count, comment_count, view_count, completion_count \
     FROM post_counters WHERE post_id = ANY($1)";

/// The next posts to reconcile, in id order after $1.
const RECONCILE_IDS_SQL: &str =
    "SELECT post_id FROM post_counters WHERE post_id > $1 ORDER BY post_id LIMIT $2";

/// Sets each post's like and comment counts to its rows less the deltas memory still holds for
/// them, which the flusher adds later; only rows that differ are written. Likes are counted
/// through the primary key, visible comments through `comments_post`. A counter row locked
/// elsewhere is skipped at once (`SKIP LOCKED`) and answered with `skipped` true; the others
/// answer their written rows.
const RECONCILE_SQL: &str = "WITH locked AS ( \
       SELECT post_id FROM post_counters WHERE post_id = ANY($1) ORDER BY post_id \
       FOR UPDATE SKIP LOCKED), \
     t AS ( \
       SELECT d.post_id, \
         greatest((SELECT count(*) FROM likes l WHERE l.post_id = d.post_id) - d.l, 0) AS likes, \
         greatest((SELECT count(*) FROM comments c WHERE c.post_id = d.post_id AND c.state = 1) \
           - d.c, 0) AS comments \
       FROM unnest($1::bigint[], $2::bigint[], $3::bigint[]) AS d(post_id, l, c) \
       WHERE d.post_id IN (SELECT post_id FROM locked)), \
     u AS ( \
       UPDATE post_counters pc SET like_count = t.likes, comment_count = t.comments FROM t \
       WHERE pc.post_id = t.post_id \
         AND (pc.like_count, pc.comment_count) IS DISTINCT FROM (t.likes, t.comments) \
       RETURNING pc.post_id, pc.like_count, pc.comment_count, pc.view_count, \
         pc.completion_count) \
     SELECT post_id, like_count, comment_count, view_count, completion_count, false FROM u \
     UNION ALL \
     SELECT post_id, 0, 0, 0, 0, true FROM post_counters \
     WHERE post_id = ANY($1) AND post_id NOT IN (SELECT post_id FROM locked)";

type CountsRow = (i64, i64, i64, i64, i64);

fn to_counts(row: &CountsRow) -> Counts {
    Counts {
        likes: row.1,
        comments: row.2,
        views: row.3,
        completions: row.4,
    }
}

/// A stored value plus its pending delta, never below zero.
fn with_pending(base: Counts, d: Delta) -> Counts {
    Counts {
        likes: (base.likes + d.likes).max(0),
        comments: (base.comments + d.comments).max(0),
        views: (base.views + d.views).max(0),
        completions: (base.completions + d.completions).max(0),
    }
}

/// Resolves when `shutdown` turns true or its sender is gone.
pub(crate) async fn stopped(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

/// Sets the statement timeout of the rest of `tx` to `limit`, at least 1 ms.
async fn set_statement_timeout(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    limit: Duration,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(format!("{}ms", limit.as_millis().max(1)))
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

/// A statement cut by its statement timeout (SQLSTATE 57014).
fn is_statement_timeout(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("57014"))
}

/// A regular flush given up at the stop.
fn cancelled() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        "the counter flush was given up at the stop",
    ))
}

/// A flush whose time ran out before its next statement.
fn timed_out() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "the counter flush ran out of time",
    ))
}

impl Social {
    #[allow(
        clippy::indexing_slicing,
        reason = "the index is taken modulo SHARDS, the array's length"
    )]
    fn shard(&self, post: i64) -> &Shard {
        &self.inner.pending[usize::try_from(post.rem_euclid(SHARDS as i64)).unwrap_or(0)]
    }

    /// The copy of the stored counters, a cheap handle on the shared cache.
    fn counts_cache(&self) -> moka::sync::Cache<i64, Counts> {
        self.inner
            .counts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn lock(shard: &Shard) -> std::sync::MutexGuard<'_, HashMap<i64, Delta>> {
        shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The flushed value plus the pending delta, never below zero, while the post's stored
    /// counters are in memory; None when they never were read or were evicted, so a caller
    /// never takes a missing base for zero. A reader that needs the value calls `load_counts`,
    /// which returns it.
    pub fn counts(&self, post_id: Id) -> Option<Counts> {
        let id = post_id.as_i64();
        let shard = Self::lock(self.shard(id));
        let base = self.counts_cache().get(&id)?;
        Some(with_pending(
            base,
            shard.get(&id).copied().unwrap_or_default(),
        ))
    }

    /// Reads the stored counters of `ids` into memory and returns each post's value, the
    /// stored counters plus the pending delta, never below zero. A post without a counter row
    /// (gone with its post) is absent from the answer.
    pub async fn load_counts(&self, ids: &[Id]) -> Result<HashMap<Id, Counts>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let raw: Vec<i64> = ids.iter().map(|id| id.as_i64()).collect();
        let _shared = self.inner.flush_gate.read().await;
        let rows: Vec<CountsRow> = sqlx::query_as(COUNTS_SQL)
            .bind(raw)
            .fetch_all(&self.inner.pool)
            .await?;
        let cache = self.counts_cache();
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let shard = Self::lock(self.shard(row.0));
            let base = to_counts(&row);
            cache.insert(row.0, base);
            let d = shard.get(&row.0).copied().unwrap_or_default();
            out.insert(Id::from_i64(row.0), with_pending(base, d));
        }
        Ok(out)
    }

    /// Adds a committed change of `post` to memory.
    pub(crate) fn add_delta(&self, post: Id, d: Delta) {
        let id = post.as_i64();
        let mut shard = Self::lock(self.shard(id));
        let entry = shard.entry(id).or_default();
        entry.add(d);
        if entry.is_zero() {
            shard.remove(&id);
        }
    }

    /// Commits `tx` and then adds `delta` to `post`, holding the apply gate shared from before
    /// the commit until the delta is in memory, so a reconcile never counts a committed row
    /// whose delta is still to come.
    pub(crate) async fn commit_with_delta(
        &self,
        tx: sqlx::Transaction<'_, sqlx::Postgres>,
        post: Id,
        delta: Delta,
    ) -> Result<(), sqlx::Error> {
        let _applying = self.inner.apply_gate.read().await;
        tx.commit().await?;
        self.seam("delta_pending").await;
        if !delta.is_zero() {
            self.add_delta(post, delta);
        }
        Ok(())
    }

    /// `commit_with_delta` for a transaction that changed the counts of several posts.
    pub(crate) async fn commit_with_deltas(
        &self,
        tx: sqlx::Transaction<'_, sqlx::Postgres>,
        deltas: &HashMap<i64, Delta>,
    ) -> Result<(), sqlx::Error> {
        let _applying = self.inner.apply_gate.read().await;
        tx.commit().await?;
        for (post, delta) in deltas {
            if !delta.is_zero() {
                self.add_delta(Id::from_i64(*post), *delta);
            }
        }
        Ok(())
    }

    /// A view report of `post`, from the event log's `on_view` hook.
    pub fn record_view(&self, post_id: Id, completed: bool) {
        self.add_delta(
            post_id,
            Delta {
                views: 1,
                completions: i64::from(completed),
                ..Delta::default()
            },
        );
    }

    /// Writes every pending delta to `post_counters`, `BATCH` posts per statement. A delta
    /// leaves memory only once its statement has committed; a failed statement leaves the rest
    /// for the next flush. Each statement runs in a transaction whose statement timeout is the
    /// time left of `limit`, so a flush past its limit is cancelled by the database and commits
    /// nothing later. A flush given a `stop` gives up its statement when the stop turns true,
    /// never its commit: its transaction is rolled back and its deltas stay in memory.
    pub(crate) async fn flush_counters(
        &self,
        limit: Duration,
        mut stop: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<(), sqlx::Error> {
        let deadline = tokio::time::Instant::now() + limit;
        let _whole = self.inner.flush_gate.write().await;
        let mut batch: Vec<(i64, Delta)> = Vec::new();
        for shard in &self.inner.pending {
            batch.extend(Self::lock(shard).iter().map(|(k, d)| (*k, *d)));
        }
        batch.sort_unstable_by_key(|(post, _)| *post);
        for chunk in batch.chunks(BATCH) {
            let col = |f: fn(&Delta) -> i64| chunk.iter().map(|(_, d)| f(d)).collect::<Vec<_>>();
            let posts: Vec<i64> = chunk.iter().map(|(k, _)| *k).collect();
            let query = sqlx::query_as(FLUSH_SQL)
                .bind(&posts)
                .bind(col(|d| d.likes))
                .bind(col(|d| d.comments))
                .bind(col(|d| d.views))
                .bind(col(|d| d.completions));
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            let mut tx = self.inner.pool.begin().await?;
            set_statement_timeout(&mut tx, left).await?;
            let write = async {
                sqlx::query(LOCK_COUNTERS_SQL)
                    .bind(&posts)
                    .execute(&mut *tx)
                    .await?;
                query.fetch_all(&mut *tx).await
            };
            let rows: Vec<CountsRow> = match stop.as_deref_mut() {
                None => write.await?,
                Some(stop) => tokio::select! {
                    biased;
                    () = stopped(stop) => return Err(cancelled()),
                    rows = write => rows?,
                },
            };
            tx.commit().await?;
            self.seam("counters_written").await;
            let stored: HashMap<i64, Counts> = rows.iter().map(|r| (r.0, to_counts(r))).collect();
            // A post without a counter row is gone; its delta is dropped with it.
            for (post, written) in chunk {
                let mut shard = Self::lock(self.shard(*post));
                if let Some(c) = stored.get(post) {
                    self.counts_cache().insert(*post, *c);
                }
                // A write may have cancelled the delta meanwhile, removing its entry: what was
                // written then stays owed back, as a delta of the opposite sign.
                let entry = shard.entry(*post).or_default();
                entry.sub(*written);
                if entry.is_zero() {
                    shard.remove(post);
                }
            }
        }
        Ok(())
    }

    /// Flushes every `every` until `shutdown`, then ends every counter stream (`end_streams`,
    /// which the server also calls before its HTTP drain) and flushes once more. The stop wins
    /// over a due flush, and a regular flush in flight at the stop is given up (its deltas stay
    /// for the last one). A regular flush is cut at `FLUSH_LIMIT`, the last at
    /// `LAST_FLUSH_LIMIT`, both by the database's statement timeout, so the task ends within the
    /// last limit of the stop. A failed flush is logged and counted, and its deltas wait for the
    /// next one; those of a failed last flush are lost with the process and restored by the
    /// reconcile.
    pub fn spawn_counter_flusher(
        &self,
        every: Duration,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let social = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every.max(Duration::from_millis(1)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = stopped(&mut shutdown) => break,
                    _ = tick.tick() => {}
                }
                social.seam("regular_flush").await;
                match social
                    .flush_counters(FLUSH_LIMIT, Some(&mut shutdown))
                    .await
                {
                    Ok(()) => {}
                    Err(_) if *shutdown.borrow() => break,
                    Err(e) => {
                        social.inner.flush_failed.inc();
                        tracing::warn!(error = %e, "counter flush failed");
                    }
                }
            }
            social.end_streams();
            let limit = social.last_flush_limit();
            match tokio::time::timeout(limit + LAST_FLUSH_SLACK, social.flush_counters(limit, None))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    social.inner.flush_failed.inc();
                    tracing::warn!(error = %e, "last counter flush failed");
                }
                Err(_) => {
                    social.inner.flush_failed.inc();
                    tracing::warn!("last counter flush timed out");
                }
            }
        })
    }

    /// The longest the last flush at shutdown may take: `LAST_FLUSH_LIMIT`, or a test's.
    fn last_flush_limit(&self) -> Duration {
        Duration::from_millis(
            self.inner
                .last_flush_limit_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// `counters.reconcile`: every post's like and comment counts set from its rows,
    /// `RECONCILE_BATCH` posts at a time, letting the gates go between batches; tokio's
    /// read-write locks are fair, so the flushes and writes that queued during a batch run
    /// before the next batch takes the gates. A post whose counter row is locked elsewhere is
    /// skipped, tried once more at the end of the run (a cut run's skips carried to the end of
    /// the run that resumes it), then left for the next run and counted. A batch past its
    /// statement limit is halved down to one post, and a post that alone passes the limit is
    /// skipped, counted and logged, so it never stalls the run. The run keeps its place: one cut
    /// by another error resumes, at its retry, after the last batch it finished, and a run that
    /// reaches the end starts the next one from the first post.
    pub(crate) async fn reconcile_counters(&self) -> Result<(), sqlx::Error> {
        let cursor = &self.inner.reconcile_after;
        let mut after = cursor.load(std::sync::atomic::Ordering::SeqCst);
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(RECONCILE_IDS_SQL)
                .bind(after)
                .bind(RECONCILE_BATCH)
                .fetch_all(&self.inner.pool)
                .await?;
            let Some(last) = ids.last().copied() else {
                break;
            };
            self.seam("reconcile_batch").await;
            let skipped = self.reconcile_ids(&ids).await?;
            self.skipped_posts().extend(skipped);
            after = last;
            cursor.store(after, std::sync::atomic::Ordering::SeqCst);
        }
        self.seam("reconcile_retry").await;
        let mut left = 0_u64;
        loop {
            let chunk: Vec<i64> = {
                let pending = self.skipped_posts();
                let n = pending
                    .len()
                    .min(usize::try_from(RECONCILE_BATCH).unwrap_or(100));
                pending.iter().take(n).copied().collect()
            };
            if chunk.is_empty() {
                break;
            }
            // Taken off the list only once tried, so a retry cut by an error keeps them.
            let still = self.reconcile_ids(&chunk).await?;
            self.skipped_posts().drain(..chunk.len());
            left += u64::try_from(still.len()).unwrap_or(0);
        }
        if left > 0 {
            self.inner.reconcile_skipped.add(left);
            tracing::warn!(posts = left, "counters.reconcile skipped locked posts");
        }
        cursor.store(i64::MIN, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The posts a run skipped for a locked counter row and has yet to try again.
    fn skipped_posts(&self) -> std::sync::MutexGuard<'_, Vec<i64>> {
        self.inner
            .reconcile_skipped_posts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reconciles `ids`, returning those skipped for a locked counter row. A batch cut by its
    /// statement timeout is halved and each half tried again; a single post cut by it is counted
    /// as skipped and logged, and not returned.
    fn reconcile_ids<'a>(
        &'a self,
        ids: &'a [i64],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Vec<i64>, sqlx::Error>> + Send + 'a>,
    > {
        Box::pin(async move {
            match self.reconcile_batch(ids).await {
                Err(e) if is_statement_timeout(&e) => {
                    let Some((&post, rest)) = ids.split_first() else {
                        return Ok(Vec::new());
                    };
                    if rest.is_empty() {
                        self.inner.reconcile_skipped.inc();
                        tracing::warn!(
                            post,
                            "counters.reconcile skipped a post past its statement limit"
                        );
                        return Ok(Vec::new());
                    }
                    let (a, b) = ids.split_at(ids.len() / 2);
                    let mut skipped = self.reconcile_ids(a).await?;
                    skipped.extend(self.reconcile_ids(b).await?);
                    Ok(skipped)
                }
                other => other,
            }
        })
    }

    /// One batch, under both gates whole, so no flush moves a delta and no writer sits between
    /// its commit and its delta while the rows are counted; the gates are held for one statement,
    /// cut at `RECONCILE_STATEMENT_LIMIT` and at `RECONCILE_LOCK_LIMIT` of waiting on a lock, and
    /// its commit. Returns the posts skipped because their counter row was locked. The
    /// transaction is begun first: writers waiting at the apply gate hold their connections, and
    /// the batch must not wait behind them.
    async fn reconcile_batch(&self, ids: &[i64]) -> Result<Vec<i64>, sqlx::Error> {
        let mut tx = self.inner.pool.begin().await?;
        let limit = Duration::from_millis(
            self.inner
                .reconcile_statement_limit_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        set_statement_timeout(&mut tx, limit).await?;
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(format!("{}ms", RECONCILE_LOCK_LIMIT.as_millis()))
            .execute(&mut *tx)
            .await?;
        let _flushes = self.inner.flush_gate.write().await;
        let _writers = self.inner.apply_gate.write().await;
        let (mut likes, mut comments) = (Vec::with_capacity(ids.len()), Vec::new());
        for id in ids {
            let d = Self::lock(self.shard(*id))
                .get(id)
                .copied()
                .unwrap_or_default();
            likes.push(d.likes);
            comments.push(d.comments);
        }
        let rows: Vec<(i64, i64, i64, i64, i64, bool)> = sqlx::query_as(RECONCILE_SQL)
            .bind(ids)
            .bind(likes)
            .bind(comments)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let mut skipped = Vec::new();
        for (post, likes, comments, views, completions, was_skipped) in rows {
            if was_skipped {
                skipped.push(post);
                continue;
            }
            let _shard = Self::lock(self.shard(post));
            self.counts_cache().insert(
                post,
                to_counts(&(post, likes, comments, views, completions)),
            );
        }
        Ok(skipped)
    }
}

pub(crate) struct Reconcile {
    pub(crate) social: Social,
}

impl JobHandler for Reconcile {
    fn kind(&self) -> &'static str {
        "counters.reconcile"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(1800)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it sets counts from the rows. The payload is ignored.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            self.social
                .reconcile_counters()
                .await
                .map_err(|e| JobError::Retryable(format!("reconciling counters: {e}")))
        })
    }

    /// A dead run changes nothing; the next period runs a new one.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "counters.reconcile job dead");
            Ok(())
        })
    }
}
