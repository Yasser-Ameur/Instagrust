//! The rows the flusher writes, and the multi-row inserts that write them (DESIGN 4.8.2).

use std::collections::HashMap;

use sn_core::{Id, Timestamp};

use crate::Affinity;

/// A profiled impression. Non-profiled impressions are only counted (`TotalRow`).
pub(crate) struct ImpressionRow {
    pub(crate) ts: Timestamp,
    pub(crate) request_id: [u8; 16],
    pub(crate) viewer_id: Id,
    pub(crate) surface: i16,
    pub(crate) feed_mode: i16,
    pub(crate) model_version: String,
    pub(crate) position: i16,
    pub(crate) post_id: Id,
    pub(crate) author_id: Id,
    pub(crate) post_kind: i16,
    pub(crate) score: Option<f32>,
    pub(crate) features: Option<Vec<f32>>,
}

/// A view of a profiled page.
pub(crate) struct ViewRow {
    pub(crate) ts: Timestamp,
    pub(crate) request_id: [u8; 16],
    pub(crate) viewer_id: Id,
    pub(crate) post_id: Id,
    pub(crate) position: i16,
    pub(crate) dwell_ms: i32,
    pub(crate) watch_ms: Option<i32>,
    pub(crate) video_duration_ms: Option<i32>,
    pub(crate) completed: bool,
}

pub(crate) struct EngagementRow {
    pub(crate) ts: Timestamp,
    pub(crate) viewer_id: Id,
    pub(crate) post_id: Option<Id>,
    pub(crate) author_id: Id,
    pub(crate) kind: i16,
    pub(crate) request_id: [u8; 16],
}

/// The non-profiled impressions and views of one hour, surface and mode as served.
pub(crate) struct TotalRow {
    pub(crate) hour: Timestamp,
    pub(crate) surface: i16,
    pub(crate) feed_mode: &'static str,
    pub(crate) impressions: i64,
    pub(crate) views: i64,
}

/// A transaction whose statements each run at most `limit`, a whole number of milliseconds of
/// at least 1 (the flush's statement limit, cut to what is left of its budget; DESIGN 4.2.9).
async fn bounded(
    pool: &sqlx::PgPool,
    limit: std::time::Duration,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(format!("{}ms", limit.as_millis().max(1)))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// A statement cancelled by its statement timeout.
pub(crate) fn is_timeout(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| code == "57014")
}

/// An insert refused because no partition covers a row.
pub(crate) fn is_missing_partition(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| code == "23514")
}

/// One call of the partition function: None when another call held its lock and this one did
/// nothing, else the number of expired partitions it could not drop. The daily job is content
/// with None, as the running call does the work.
pub(crate) async fn ensure_partitions(pool: &sqlx::PgPool) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT ensure_event_partitions()")
        .fetch_one(pool)
        .await
}

/// The flusher's repair: calls the partition function again every 100 ms while another call
/// holds it, for at most `wait` (what is left of the flush's budget), so a running call never
/// makes the batch's retry skip the repair. Returns how many expired partitions the call that
/// ran could not drop, 0 when none ran.
pub(crate) async fn repair_partitions(
    pool: &sqlx::PgPool,
    wait: std::time::Duration,
) -> Result<u64, sqlx::Error> {
    let started = std::time::Instant::now();
    loop {
        if let Some(skipped) = ensure_partitions(pool).await? {
            return Ok(u64::try_from(skipped).unwrap_or(0));
        }
        if started.elapsed() >= wait {
            tracing::warn!(
                "another call of the partition function ran past the flush's budget; retrying without the repair"
            );
            return Ok(0);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Feature vectors cannot be unnested as rows of a two dimensional array, so they travel as one
/// flat array with each row's start and length, and each row takes its slice.
const IMPRESSIONS_SQL: &str = "INSERT INTO feed_impressions \
     (ts, request_id, viewer_id, surface, feed_mode, model_version, position, post_id, author_id, \
      post_kind, score, features) \
     SELECT ts, rid, vid, s, m, mv, pos, pid, aid, pk, sc, \
            CASE WHEN fl IS NULL THEN NULL ELSE ($12::real[])[fo + 1 : fo + fl] END \
     FROM unnest($1::timestamptz[], $2::bytea[], $3::int8[], $4::int2[], $5::int2[], $6::text[], \
                 $7::int2[], $8::int8[], $9::int8[], $10::int2[], $11::float4[], $13::int4[], \
                 $14::int4[]) \
          AS t(ts, rid, vid, s, m, mv, pos, pid, aid, pk, sc, fo, fl)";

pub(crate) async fn impressions(
    pool: &sqlx::PgPool,
    rows: &[ImpressionRow],
    limit: std::time::Duration,
) -> Result<(), sqlx::Error> {
    let mut flat: Vec<f32> = Vec::new();
    let mut starts: Vec<i32> = Vec::with_capacity(rows.len());
    let mut lens: Vec<Option<i32>> = Vec::with_capacity(rows.len());
    for r in rows {
        starts.push(i32::try_from(flat.len()).unwrap_or(i32::MAX));
        lens.push(
            r.features
                .as_ref()
                .map(|f| i32::try_from(f.len()).unwrap_or(i32::MAX)),
        );
        if let Some(f) = &r.features {
            flat.extend_from_slice(f);
        }
    }
    let mut tx = bounded(pool, limit).await?;
    sqlx::query(IMPRESSIONS_SQL)
        .bind(rows.iter().map(|r| r.ts).collect::<Vec<_>>())
        .bind(
            rows.iter()
                .map(|r| r.request_id.to_vec())
                .collect::<Vec<_>>(),
        )
        .bind(
            rows.iter()
                .map(|r| r.viewer_id.as_i64())
                .collect::<Vec<_>>(),
        )
        .bind(rows.iter().map(|r| r.surface).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.feed_mode).collect::<Vec<_>>())
        .bind(
            rows.iter()
                .map(|r| r.model_version.clone())
                .collect::<Vec<_>>(),
        )
        .bind(rows.iter().map(|r| r.position).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.post_id.as_i64()).collect::<Vec<_>>())
        .bind(
            rows.iter()
                .map(|r| r.author_id.as_i64())
                .collect::<Vec<_>>(),
        )
        .bind(rows.iter().map(|r| r.post_kind).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.score).collect::<Vec<_>>())
        .bind(flat)
        .bind(starts)
        .bind(lens)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub(crate) async fn views(
    pool: &sqlx::PgPool,
    rows: &[ViewRow],
    limit: std::time::Duration,
) -> Result<(), sqlx::Error> {
    let mut tx = bounded(pool, limit).await?;
    sqlx::query(
        "INSERT INTO view_events \
         (ts, request_id, viewer_id, post_id, position, dwell_ms, watch_ms, video_duration_ms, completed) \
         SELECT * FROM unnest($1::timestamptz[], $2::bytea[], $3::int8[], $4::int8[], $5::int2[], \
                              $6::int4[], $7::int4[], $8::int4[], $9::bool[])",
    )
    .bind(rows.iter().map(|r| r.ts).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.request_id.to_vec()).collect::<Vec<_>>())
    .bind(
        rows.iter()
            .map(|r| r.viewer_id.as_i64())
            .collect::<Vec<_>>(),
    )
    .bind(rows.iter().map(|r| r.post_id.as_i64()).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.position).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.dwell_ms).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.watch_ms).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.video_duration_ms).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.completed).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub(crate) async fn engagements(
    pool: &sqlx::PgPool,
    rows: &[EngagementRow],
    limit: std::time::Duration,
) -> Result<(), sqlx::Error> {
    let mut tx = bounded(pool, limit).await?;
    sqlx::query(
        "INSERT INTO engagement_events (ts, viewer_id, post_id, author_id, kind, request_id) \
         SELECT * FROM unnest($1::timestamptz[], $2::int8[], $3::int8[], $4::int8[], $5::int2[], \
                              $6::bytea[])",
    )
    .bind(rows.iter().map(|r| r.ts).collect::<Vec<_>>())
    .bind(
        rows.iter()
            .map(|r| r.viewer_id.as_i64())
            .collect::<Vec<_>>(),
    )
    .bind(
        rows.iter()
            .map(|r| r.post_id.map(Id::as_i64))
            .collect::<Vec<_>>(),
    )
    .bind(
        rows.iter()
            .map(|r| r.author_id.as_i64())
            .collect::<Vec<_>>(),
    )
    .bind(rows.iter().map(|r| r.kind).collect::<Vec<_>>())
    .bind(
        rows.iter()
            .map(|r| r.request_id.to_vec())
            .collect::<Vec<_>>(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Writes the cells, skipping any cell already stored, and returns the events (impressions plus
/// views) of the cells it wrote, so the caller counts the skipped ones as dropped.
pub(crate) async fn totals(
    pool: &sqlx::PgPool,
    rows: &[TotalRow],
    limit: std::time::Duration,
) -> Result<i64, sqlx::Error> {
    let mut tx = bounded(pool, limit).await?;
    let written: Vec<i64> = sqlx::query_scalar(
        "INSERT INTO feed_totals (hour, surface, feed_mode, impressions, views) \
         SELECT * FROM unnest($1::timestamptz[], $2::int2[], $3::text[], $4::int8[], $5::int8[]) \
         ON CONFLICT DO NOTHING \
         RETURNING impressions + views",
    )
    .bind(rows.iter().map(|r| r.hour).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.surface).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.feed_mode).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.impressions).collect::<Vec<_>>())
    .bind(rows.iter().map(|r| r.views).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(written.iter().sum())
}

/// Deletes the user's impressions, views and engagements one partition at a time, each delete
/// its own transaction through the partition's viewer index, so a purge holds the lock of one
/// partition at a time and never the parent tables. A partition holding no row of the user is
/// only read, so a lock that blocks writes to it does not hold the purge up; one that holds rows
/// of the user waits for its lock like any write. A partition dropped meanwhile is skipped.
pub(crate) async fn purge(pool: &sqlx::PgPool, user: Id) -> Result<(), sqlx::Error> {
    let parts: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
         JOIN pg_class pc ON pc.oid = i.inhparent \
         WHERE pc.relname IN ('feed_impressions', 'view_events', 'engagement_events') \
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    for part in parts {
        let quoted = part.replace('"', "\"\"");
        let gone = |e: &sqlx::Error| {
            e.as_database_error()
                .and_then(|d| d.code())
                .is_some_and(|c| c == "42P01")
        };
        let held: Result<bool, _> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM \"{quoted}\" WHERE viewer_id = $1)"
        )))
        .bind(user.as_i64())
        .fetch_one(pool)
        .await;
        match held {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
        }
        let deleted = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM \"{quoted}\" WHERE viewer_id = $1"
        )))
        .bind(user.as_i64())
        .execute(pool)
        .await;
        if let Err(e) = deleted
            && !gone(&e)
        {
            return Err(e);
        }
    }
    Ok(())
}

/// One viewer's likes and comments (EngagementKind 1 and 3) per author over the last 30 days,
/// through the (viewer_id, ts) index of each partition.
pub(crate) async fn affinity(
    pool: &sqlx::PgPool,
    viewer: Id,
) -> Result<HashMap<Id, Affinity>, sqlx::Error> {
    let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT author_id, count(*) FILTER (WHERE kind = 1), count(*) FILTER (WHERE kind = 3) \
         FROM engagement_events \
         WHERE viewer_id = $1 AND ts > now() - interval '30 days' AND kind IN (1, 3) \
         GROUP BY author_id",
    )
    .bind(viewer.as_i64())
    .fetch_all(pool)
    .await?;
    let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
    Ok(rows
        .into_iter()
        .map(|(author, likes, comments)| {
            (
                Id::from_i64(author),
                Affinity {
                    likes_30d: count(likes),
                    comments_30d: count(comments),
                },
            )
        })
        .collect())
}
