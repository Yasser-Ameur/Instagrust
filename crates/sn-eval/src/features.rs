//! Feature export for stage 2 (DESIGN 4.8.5): the profiled log as `FEATURES_V1` rows with the
//! events the value model predicts as labels.
//!
//! One row per profiled impression: its identity (time, viewer, post), whether a view was
//! reported, the 13 features stored at serving time in `FEATURES_V1` order, and seven labels.
//! Rewatch and fast skip are derived from the view event, the rest from the view's `completed`
//! flag and the engagements, as `derive` says. Only impressions of a page profiled for the
//! viewer appear (ranked mode, a stored `FEATURES_V1` vector of the right length); nothing from
//! a non profiled page is in the database, and a row that looks like one is skipped and counted.
//!
//! The export is read only: one `REPEATABLE READ, READ ONLY` transaction, a single consistent
//! snapshot, and no statement that could write.

use futures_util::TryStreamExt;
use sqlx::Row as _;

/// The names of the features stored with a profiled impression, in storage order. Equal to
/// `sn_events::FEATURES_V1`; a test reads that file and compares, so the two cannot drift.
pub const FEATURES_V1: [&str; 13] = [
    "age_hours",
    "likes",
    "comments",
    "views",
    "completions",
    "author_followers",
    "is_video",
    "is_reel",
    "caption_chars",
    "viewer_follows_author",
    "viewer_author_likes_30d",
    "viewer_author_comments_30d",
    "position",
];

/// The events stage 2 predicts, as label columns. `saved` is always 0 while no save feature
/// exists (DESIGN 4.8.5), but the column is part of the schema.
pub const LABELS: [&str; 7] = [
    "completed",
    "rewatch",
    "shared",
    "commented",
    "saved",
    "fast_skip",
    "not_interested",
];

/// The identity columns before the features.
pub const IDENTITY: [&str; 4] = ["ts_ms", "viewer_id", "post_id", "viewed"];

/// `FeedMode::Ranked`, the one profiled mode.
pub const RANKED_MODE: i16 = 3;
/// `PostKind::Reel`.
pub const REEL_KIND: i16 = 3;
/// `EngagementKind` values the labels read (DESIGN 4.2.1).
pub const COMMENT_KIND: i16 = 3;
pub const NOT_INTERESTED_KIND: i16 = 5;
pub const SHARE_KIND: i16 = 8;
pub const SAVE_KIND: i16 = 9;

/// A reel whose reported dwell is under this many milliseconds is a fast skip (DESIGN 4.8.5).
pub const FAST_SKIP_MS: i32 = 1000;

/// What a view report holds that the labels need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    pub dwell_ms: i32,
    pub watch_ms: Option<i32>,
    pub video_duration_ms: Option<i32>,
    pub completed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Labels {
    pub completed: bool,
    pub rewatch: bool,
    pub shared: bool,
    pub commented: bool,
    pub saved: bool,
    pub fast_skip: bool,
    pub not_interested: bool,
}

impl Labels {
    /// In `LABELS` order.
    pub fn flags(&self) -> [bool; 7] {
        [
            self.completed,
            self.rewatch,
            self.shared,
            self.commented,
            self.saved,
            self.fast_skip,
            self.not_interested,
        ]
    }
}

/// The labels of one impression from its post's kind, its view report if one came, and the
/// kinds (`EngagementKind` values) of the engagements it produced.
pub fn derive(post_kind: i16, view: Option<&View>, engagement_kinds: &[i16]) -> Labels {
    let has = |kind: i16| engagement_kinds.contains(&kind);
    // Rewatch is watch time over the video's duration within one report (DESIGN 4.8.2): strictly
    // more than one play. A report with no end, or a duration of zero, is no rewatch.
    let rewatch = view.is_some_and(|v| match (v.watch_ms, v.video_duration_ms) {
        (Some(watch), Some(duration)) => duration > 0 && watch > duration,
        _ => false,
    });
    Labels {
        completed: view.is_some_and(|v| v.completed),
        rewatch,
        shared: has(SHARE_KIND),
        commented: has(COMMENT_KIND),
        saved: has(SAVE_KIND),
        fast_skip: post_kind == REEL_KIND && view.is_some_and(|v| v.dwell_ms < FAST_SKIP_MS),
        not_interested: has(NOT_INTERESTED_KIND),
    }
}

/// One exported row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub ts_ms: i64,
    pub viewer_id: i64,
    pub post_id: i64,
    pub viewed: bool,
    /// `FEATURES_V1` order, 13 values.
    pub features: Vec<f32>,
    pub labels: Labels,
}

/// What an export read and what it left out.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub impressions_read: u64,
    /// Rows that are not the impression of a profiled page: not ranked mode, or no stored
    /// `FEATURES_V1` vector, or one of the wrong length.
    pub impressions_unprofiled: u64,
    /// A second row for the same request id and post; the earliest is kept.
    pub impressions_duplicate: u64,
    pub rows: u64,
    pub rows_viewed: u64,
    /// View rows that fed no label: for a post of no exported impression, of another viewer, dated
    /// before the impression, or a repeat of the report that was used.
    pub views_unmatched: u64,
    /// Engagement rows that fed no label, on the same terms.
    pub engagements_unmatched: u64,
}

/// The impressions of profiled pages, one per request id and post (the earliest), each with the
/// first view report and the engagements that came from it on or after the impression. A report
/// or engagement is the viewer's own: same viewer, same request id, same post. `$1` is the
/// ranked mode and `$2` the length of a `FEATURES_V1` vector.
const ROWS_SQL: &str = "\
WITH imp AS ( \
  SELECT DISTINCT ON (request_id, post_id) ts, request_id, viewer_id, post_id, post_kind, features \
  FROM feed_impressions \
  WHERE feed_mode = $1 AND features IS NOT NULL AND cardinality(features) = $2 \
  ORDER BY request_id, post_id, ts, position \
) \
SELECT (extract(epoch FROM i.ts) * 1000)::bigint AS ts_ms, i.viewer_id, i.post_id, i.post_kind, \
       i.features, v.dwell_ms, v.watch_ms, v.video_duration_ms, v.completed, \
       COALESCE(e.kinds, '{}'::int2[]) AS kinds, e.n AS engagements \
FROM imp i \
LEFT JOIN LATERAL ( \
  SELECT dwell_ms, watch_ms, video_duration_ms, completed FROM view_events v \
  WHERE v.request_id = i.request_id AND v.post_id = i.post_id AND v.viewer_id = i.viewer_id \
    AND v.ts >= i.ts \
  ORDER BY v.ts, v.dwell_ms, v.watch_ms NULLS LAST, v.video_duration_ms NULLS LAST, v.completed \
  LIMIT 1 \
) v ON true \
LEFT JOIN LATERAL ( \
  SELECT array_agg(DISTINCT kind) AS kinds, count(*) AS n FROM engagement_events e \
  WHERE e.request_id = i.request_id AND e.post_id = i.post_id AND e.viewer_id = i.viewer_id \
    AND e.ts >= i.ts \
) e ON true \
ORDER BY i.ts, i.request_id, i.post_id";

fn db(e: sqlx::Error) -> String {
    // sqlx's own message, which never carries the connection URL.
    format!("reading the event log: {e}")
}

/// Opens the transaction an export reads in: one snapshot, and no statement in it can write.
pub async fn begin_read_only(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, String> {
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    Ok(tx)
}

/// Calls `on_row` with every row, in time order (then request id and post), and returns what was
/// read and what was left out. Stops at the first error `on_row` returns.
pub async fn export_with(
    pool: &sqlx::PgPool,
    mut on_row: impl FnMut(Row) -> Result<(), String>,
) -> Result<Stats, String> {
    let mut tx = begin_read_only(pool).await?;
    let (read, unprofiled): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE NOT (feed_mode = $1 AND features IS NOT NULL \
         AND cardinality(features) = $2)) FROM feed_impressions",
    )
    .bind(RANKED_MODE)
    .bind(FEATURES_V1.len() as i32)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let views: i64 = sqlx::query_scalar("SELECT count(*) FROM view_events")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let engagements: i64 = sqlx::query_scalar("SELECT count(*) FROM engagement_events")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;

    let (mut rows, mut viewed, mut engaged) = (0u64, 0u64, 0u64);
    {
        let mut stream = sqlx::query(ROWS_SQL)
            .bind(RANKED_MODE)
            .bind(FEATURES_V1.len() as i32)
            .fetch(&mut *tx);
        while let Some(r) = stream.try_next().await.map_err(db)? {
            let post_kind: i16 = r.try_get("post_kind").map_err(db)?;
            let dwell: Option<i32> = r.try_get("dwell_ms").map_err(db)?;
            let view = match dwell {
                Some(dwell_ms) => Some(View {
                    dwell_ms,
                    watch_ms: r.try_get("watch_ms").map_err(db)?,
                    video_duration_ms: r.try_get("video_duration_ms").map_err(db)?,
                    completed: r.try_get("completed").map_err(db)?,
                }),
                None => None,
            };
            let kinds: Vec<i16> = r.try_get("kinds").map_err(db)?;
            let n: Option<i64> = r.try_get("engagements").map_err(db)?;
            engaged += u64::try_from(n.unwrap_or(0)).unwrap_or(0);
            rows += 1;
            viewed += u64::from(view.is_some());
            on_row(Row {
                ts_ms: r.try_get("ts_ms").map_err(db)?,
                viewer_id: r.try_get("viewer_id").map_err(db)?,
                post_id: r.try_get("post_id").map_err(db)?,
                viewed: view.is_some(),
                features: r.try_get("features").map_err(db)?,
                labels: derive(post_kind, view.as_ref(), &kinds),
            })?;
        }
    }
    tx.rollback().await.map_err(db)?;
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(Stats {
        impressions_read: count(read),
        impressions_unprofiled: count(unprofiled),
        impressions_duplicate: count(read - unprofiled).saturating_sub(rows),
        rows,
        rows_viewed: viewed,
        views_unmatched: count(views).saturating_sub(viewed),
        engagements_unmatched: count(engagements).saturating_sub(engaged),
    })
}

/// The header line of every exported file: identity, features, labels.
pub fn csv_header() -> String {
    IDENTITY
        .iter()
        .chain(&FEATURES_V1)
        .chain(&LABELS)
        .copied()
        .collect::<Vec<_>>()
        .join(",")
}

/// One row as a line of an exported file, with no line end. Floats print as the shortest text
/// that reads back to the same f32, so the file loses nothing the log stored.
pub fn csv_line(row: &Row) -> String {
    let mut f: Vec<String> = vec![
        row.ts_ms.to_string(),
        row.viewer_id.to_string(),
        row.post_id.to_string(),
        u8::from(row.viewed).to_string(),
    ];
    f.extend(row.features.iter().map(f32::to_string));
    f.extend(row.labels.flags().iter().map(|l| u8::from(*l).to_string()));
    f.join(",")
}

/// The cut times of the global time split (DESIGN 4.8.3), in Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cuts {
    pub t_val_ms: i64,
    pub t_test_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Train,
    Valid,
    Test,
}

impl Cuts {
    /// A row at exactly a cut belongs to the later window, as in `split::window`.
    pub fn window(&self, ts_ms: i64) -> Window {
        if ts_ms < self.t_val_ms {
            Window::Train
        } else if ts_ms < self.t_test_ms {
            Window::Valid
        } else {
            Window::Test
        }
    }
}

/// Writes `train.csv`, `valid.csv` and `test.csv` into `dir` (made when absent, files replaced).
pub async fn export_files(
    pool: &sqlx::PgPool,
    dir: &std::path::Path,
    cuts: Cuts,
) -> Result<Stats, String> {
    use std::io::Write as _;
    if cuts.t_val_ms >= cuts.t_test_ms {
        return Err(format!(
            "the validation cut {} must come before the test cut {}",
            cuts.t_val_ms, cuts.t_test_ms
        ));
    }
    let at = |p: &std::path::Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
    let open = |name: &str| -> Result<std::io::BufWriter<std::fs::File>, String> {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).map_err(|e| at(&path, e))?;
        let mut w = std::io::BufWriter::new(file);
        writeln!(w, "{}", csv_header()).map_err(|e| at(&path, e))?;
        Ok(w)
    };
    let (mut train, mut valid, mut test) =
        (open("train.csv")?, open("valid.csv")?, open("test.csv")?);
    let stats = export_with(pool, |row| {
        let (w, name) = match cuts.window(row.ts_ms) {
            Window::Train => (&mut train, "train.csv"),
            Window::Valid => (&mut valid, "valid.csv"),
            Window::Test => (&mut test, "test.csv"),
        };
        writeln!(w, "{}", csv_line(&row)).map_err(|e| at(&dir.join(name), e))
    })
    .await?;
    for (w, name) in [
        (&mut train, "train.csv"),
        (&mut valid, "valid.csv"),
        (&mut test, "test.csv"),
    ] {
        w.flush().map_err(|e| at(&dir.join(name), e))?;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(dwell_ms: i32, watch_ms: Option<i32>, dur: Option<i32>, completed: bool) -> View {
        View {
            dwell_ms,
            watch_ms,
            video_duration_ms: dur,
            completed,
        }
    }

    const PHOTO: i16 = 1;
    const VIDEO: i16 = 2;
    const REEL: i16 = 3;

    #[test]
    fn rewatch_is_watch_time_strictly_over_the_duration() {
        let rewatch = |w, d| derive(VIDEO, Some(&view(5000, w, d, true)), &[]).rewatch;
        assert!(rewatch(Some(10_001), Some(10_000)), "one ms over");
        assert!(!rewatch(Some(10_000), Some(10_000)), "exactly the duration");
        assert!(!rewatch(Some(9_999), Some(10_000)), "one ms under");
        assert!(rewatch(Some(25_000), Some(10_000)), "two and a half plays");
        // A report with no end (no watch time or no duration) is no rewatch, and a duration of
        // zero cannot be watched over.
        assert!(!rewatch(None, Some(10_000)));
        assert!(!rewatch(Some(50_000), None));
        assert!(!rewatch(None, None));
        assert!(!rewatch(Some(5), Some(0)));
    }

    #[test]
    fn fast_skip_is_a_reel_dwell_under_one_second() {
        let skip = |kind, dwell| derive(kind, Some(&view(dwell, None, None, false)), &[]).fast_skip;
        assert!(skip(REEL, 0));
        assert!(skip(REEL, 999), "one ms under the boundary");
        assert!(!skip(REEL, 1000), "the boundary itself is not a skip");
        assert!(!skip(REEL, 1001));
        assert!(!skip(VIDEO, 100), "only a reel can be fast skipped");
        assert!(!skip(PHOTO, 100));
    }

    #[test]
    fn no_view_means_no_view_label() {
        let l = derive(REEL, None, &[]);
        assert_eq!(l, Labels::default());
        let l = derive(REEL, None, &[8]);
        assert!(l.shared && !l.fast_skip && !l.completed);
    }

    #[test]
    fn completion_comes_from_the_report_and_engagements_from_their_kind() {
        let done = derive(VIDEO, Some(&view(9000, Some(9000), Some(9000), true)), &[]);
        assert!(done.completed && !done.rewatch);
        // Share 8, comment 3, save 9, not interested 5 are labels; like 1, unlike 2 and the
        // kinds the log never stores say nothing here.
        let l = derive(PHOTO, None, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(
            l.flags(),
            [false, false, true, true, true, false, true],
            "completed, rewatch, shared, commented, saved, fast_skip, not_interested"
        );
        assert_eq!(derive(PHOTO, None, &[1]), Labels::default());
    }
}
