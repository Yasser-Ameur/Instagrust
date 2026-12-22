//! The feature export on a seeded database: every derived label against hand built event
//! sequences, the row schema, and the export being read only.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

use std::fs;
use std::path::{Path, PathBuf};

use sn_db::testing::TestDb;
use sn_eval::features::{
    self, Cuts, FEATURES_V1, IDENTITY, LABELS, Labels, Row, Stats, Window, begin_read_only,
    csv_header, csv_line, export_files, export_with,
};

const PHOTO: i16 = 1;
const VIDEO: i16 = 2;
const REEL: i16 = 3;
const RANKED: i16 = 3;
const CHRONOLOGICAL: i16 = 1;
const POPULAR: i16 = 2;
const LIKE: i16 = 1;
const COMMENT: i16 = 3;
const NOT_INTERESTED: i16 = 5;
const SHARE: i16 = 8;
const SAVE: i16 = 9;

/// How many database tests run at once, so a suite stays well under the connections the shared
/// server allows one run.
static DB_TESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

macro_rules! db {
    () => {{
        let slot = DB_TESTS.acquire().await.unwrap();
        let Some(db) = sn_db::testing::test_db(module_path!()).await else {
            return;
        };
        (slot, db)
    }};
}

/// Today's UTC midnight plus two hours, in Unix milliseconds: inside a partition the migration
/// made, and far enough from midnight that a test's offsets stay in one day.
async fn base_ms(db: &TestDb) -> i64 {
    sqlx::query_scalar(
        "SELECT (extract(epoch FROM date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC') \
         * 1000)::bigint + 7200000",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap()
}

fn request(n: u8) -> Vec<u8> {
    vec![n; 16]
}

/// Features that name their own slot: value `i + 0.5` at index `i`, the position last.
fn features(position: i16) -> Vec<f32> {
    let mut f: Vec<f32> = (0..13).map(|i| i as f32 + 0.5).collect();
    f[12] = f32::from(position);
    f
}

struct Imp {
    ts_ms: i64,
    req: u8,
    viewer: i64,
    post: i64,
    kind: i16,
    mode: i16,
    features: Option<Vec<f32>>,
}

impl Imp {
    /// A profiled impression of a ranked page.
    fn new(ts_ms: i64, req: u8, viewer: i64, post: i64, kind: i16) -> Imp {
        Imp {
            ts_ms,
            req,
            viewer,
            post,
            kind,
            mode: RANKED,
            features: Some(features(3)),
        }
    }

    async fn insert(self, db: &TestDb) {
        sqlx::query(
            "INSERT INTO feed_impressions (ts, request_id, viewer_id, surface, feed_mode, \
             model_version, position, post_id, author_id, post_kind, score, features) \
             VALUES (to_timestamp($1::float8 / 1000.0), $2, $3, 1, $4, 'ranked-0', 3, $5, 99, $6, 0.5, $7)",
        )
        .bind(self.ts_ms)
        .bind(request(self.req))
        .bind(self.viewer)
        .bind(self.mode)
        .bind(self.post)
        .bind(self.kind)
        .bind(self.features)
        .execute(&db.owner)
        .await
        .unwrap();
    }
}

struct Vw {
    ts_ms: i64,
    req: u8,
    viewer: i64,
    post: i64,
    dwell: i32,
    watch: Option<i32>,
    duration: Option<i32>,
    completed: bool,
}

impl Vw {
    async fn insert(self, db: &TestDb) {
        sqlx::query(
            "INSERT INTO view_events (ts, request_id, viewer_id, post_id, position, dwell_ms, \
             watch_ms, video_duration_ms, completed) \
             VALUES (to_timestamp($1::float8 / 1000.0), $2, $3, $4, 3, $5, $6, $7, $8)",
        )
        .bind(self.ts_ms)
        .bind(request(self.req))
        .bind(self.viewer)
        .bind(self.post)
        .bind(self.dwell)
        .bind(self.watch)
        .bind(self.duration)
        .bind(self.completed)
        .execute(&db.owner)
        .await
        .unwrap();
    }
}

fn view(ts_ms: i64, req: u8, viewer: i64, post: i64, dwell: i32) -> Vw {
    Vw {
        ts_ms,
        req,
        viewer,
        post,
        dwell,
        watch: None,
        duration: None,
        completed: false,
    }
}

async fn engage(db: &TestDb, ts_ms: i64, req: u8, viewer: i64, post: Option<i64>, kind: i16) {
    sqlx::query(
        "INSERT INTO engagement_events (ts, viewer_id, post_id, author_id, kind, request_id) \
         VALUES (to_timestamp($1::float8 / 1000.0), $2, $3, 99, $4, $5)",
    )
    .bind(ts_ms)
    .bind(viewer)
    .bind(post)
    .bind(kind)
    .bind(request(req))
    .execute(&db.owner)
    .await
    .unwrap();
}

async fn export(db: &TestDb) -> (Vec<Row>, Stats) {
    let mut rows = Vec::new();
    let stats = export_with(&db.app, |r| {
        rows.push(r);
        Ok(())
    })
    .await
    .unwrap();
    (rows, stats)
}

fn row(rows: &[Row], post: i64) -> &Row {
    rows.iter().find(|r| r.post_id == post).unwrap_or_else(|| {
        panic!(
            "no row for post {post}: {:?}",
            rows.iter().map(|r| r.post_id).collect::<Vec<_>>()
        )
    })
}

/// The labels of one of each hand built sequence, in one database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn labels_of_hand_built_sequences() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    let v = 1;
    // Reels: a dwell of 999 ms is a fast skip, 1000 ms is not, and neither reported an end.
    for (post, dwell) in [(101, 999), (102, 1000), (103, 1001), (104, 0)] {
        Imp::new(t, 1, v, post, REEL).insert(&db).await;
        view(t + 2000, 1, v, post, dwell).insert(&db).await;
    }
    // A video watched 12 s of 10 s is a rewatch; exactly 10 s and 9.999 s are not.
    for (post, watch) in [(111, 12_000), (112, 10_000), (113, 9_999), (114, 10_001)] {
        Imp::new(t, 2, v, post, VIDEO).insert(&db).await;
        Vw {
            watch: Some(watch),
            duration: Some(10_000),
            completed: true,
            ..view(t + 2000, 2, v, post, 9000)
        }
        .insert(&db)
        .await;
    }
    // A view with no end: no watch time and no duration, a photo.
    Imp::new(t, 3, v, 121, PHOTO).insert(&db).await;
    view(t + 2000, 3, v, 121, 2500).insert(&db).await;
    // A video that is also only dwell: no rewatch whatever the dwell.
    Imp::new(t, 3, v, 122, VIDEO).insert(&db).await;
    view(t + 2000, 3, v, 122, 90_000).insert(&db).await;
    // Engagements with no view report: share, comment, like and not interested, a share twice.
    Imp::new(t, 4, v, 131, VIDEO).insert(&db).await;
    for kind in [SHARE, COMMENT, LIKE, SHARE] {
        engage(&db, t + 3000, 4, v, Some(131), kind).await;
    }
    Imp::new(t, 4, v, 132, PHOTO).insert(&db).await;
    engage(&db, t + 3000, 4, v, Some(132), NOT_INTERESTED).await;
    engage(&db, t + 3000, 4, v, Some(132), SAVE).await;
    // An engagement that names no post is dropped.
    engage(&db, t + 3000, 4, v, None, SHARE).await;
    // An impression nothing happened to.
    Imp::new(t, 5, v, 141, REEL).insert(&db).await;

    let (rows, stats) = export(&db).await;
    let flags = |post: i64| row(&rows, post).labels.flags();
    // completed, rewatch, shared, commented, saved, fast_skip, not_interested
    assert_eq!(flags(101), [false, false, false, false, false, true, false]);
    assert_eq!(flags(102), [false; 7], "1000 ms is not under one second");
    assert_eq!(flags(103), [false; 7]);
    assert_eq!(flags(104), [false, false, false, false, false, true, false]);
    assert_eq!(flags(111), [true, true, false, false, false, false, false]);
    assert_eq!(flags(112), [true, false, false, false, false, false, false]);
    assert_eq!(flags(113), [true, false, false, false, false, false, false]);
    assert_eq!(flags(114), [true, true, false, false, false, false, false]);
    assert_eq!(flags(121), [false; 7], "a view with no end labels nothing");
    assert!(row(&rows, 121).viewed);
    assert_eq!(flags(122), [false; 7]);
    assert_eq!(flags(131), [false, false, true, true, false, false, false]);
    assert!(!row(&rows, 131).viewed, "no view report came");
    assert_eq!(flags(132), [false, false, false, false, true, false, true]);
    assert_eq!(flags(141), [false; 7]);
    assert_eq!(rows.len(), 4 + 4 + 2 + 2 + 1);
    assert_eq!(stats.rows, 13);
    assert_eq!(stats.rows_viewed, 10);
    assert_eq!(stats.engagements_unmatched, 1, "the one with no post");
    assert_eq!(stats.impressions_unprofiled, 0);
}

/// Rows written in any physical order, a repeated report, an event before its impression and
/// a report of another viewer: the labels follow time and identity, never insert order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_out_of_order_and_repeated() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    // Request 1 is written in the order impression, view, engagement; request 2 in the reverse.
    Imp::new(t, 1, 1, 10, REEL).insert(&db).await;
    view(t + 400, 1, 1, 10, 400).insert(&db).await;
    engage(&db, t + 900, 1, 1, Some(10), SHARE).await;

    engage(&db, t + 900, 2, 1, Some(20), SHARE).await;
    view(t + 400, 2, 1, 20, 400).insert(&db).await;
    Imp::new(t, 2, 1, 20, REEL).insert(&db).await;

    // A repeat of the report, later and different: the first by time counts, whichever was
    // written first.
    Imp::new(t, 3, 1, 30, REEL).insert(&db).await;
    view(t + 5000, 3, 1, 30, 20_000).insert(&db).await;
    view(t + 800, 3, 1, 30, 300).insert(&db).await;

    // A view and an engagement dated before the impression do not label it.
    Imp::new(t + 10_000, 4, 1, 40, REEL).insert(&db).await;
    view(t + 9_000, 4, 1, 40, 100).insert(&db).await;
    engage(&db, t + 9_000, 4, 1, Some(40), SHARE).await;

    // A report with the right request and post but another viewer is not this viewer's.
    Imp::new(t, 5, 1, 50, REEL).insert(&db).await;
    view(t + 400, 5, 777, 50, 100).insert(&db).await;
    engage(&db, t + 400, 5, 777, Some(50), SHARE).await;

    let (rows, stats) = export(&db).await;
    let a = row(&rows, 10);
    let b = row(&rows, 20);
    assert_eq!(a.labels, b.labels, "insert order changes nothing");
    assert!(a.labels.fast_skip && a.labels.shared && a.viewed);
    let c = row(&rows, 30);
    assert!(
        c.labels.fast_skip,
        "the 300 ms report came first, not the 20 s one"
    );
    let d = row(&rows, 40);
    assert_eq!(d.labels, Labels::default());
    assert!(!d.viewed);
    let e = row(&rows, 50);
    assert_eq!(e.labels, Labels::default());
    assert!(!e.viewed);
    assert_eq!(stats.rows, 5);
    // The repeat of post 30, the early view of 40 and the other viewer's of 50.
    assert_eq!(stats.views_unmatched, 3);
    assert_eq!(stats.engagements_unmatched, 2);
    // The rows come back in time order, then request id and post.
    let order: Vec<i64> = rows.iter().map(|r| r.post_id).collect();
    assert_eq!(order, [10, 20, 30, 50, 40]);
}

/// Nothing a page that was not profiled for the viewer left may appear, whatever else the
/// database holds for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_non_profiled_impression_never_appears() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    let ok = Imp::new(t, 1, 1, 1, VIDEO);
    ok.insert(&db).await;
    // Rows the schema would allow but a profiled page never writes: other modes, no vector, a
    // vector of the wrong length.
    for (post, mode, feats) in [
        (201, CHRONOLOGICAL, None),
        (202, POPULAR, Some(features(1))),
        (203, RANKED, None),
        (204, RANKED, Some(vec![0.0; 12])),
        (205, RANKED, Some(vec![0.0; 14])),
    ] {
        Imp {
            mode,
            features: feats,
            ..Imp::new(t, 9, 2, post, VIDEO)
        }
        .insert(&db)
        .await;
        // Their views and engagements must not make rows either.
        Vw {
            completed: true,
            ..view(t + 500, 9, 2, post, 5000)
        }
        .insert(&db)
        .await;
        engage(&db, t + 600, 9, 2, Some(post), SHARE).await;
    }
    let (rows, stats) = export(&db).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].post_id, 1);
    assert!(rows.iter().all(|r| r.viewer_id != 2));
    assert_eq!(stats.impressions_read, 6);
    assert_eq!(stats.impressions_unprofiled, 5);
    assert_eq!(stats.views_unmatched, 5);
    assert_eq!(stats.engagements_unmatched, 5);
    // The same post shown twice under one request id is one row, the earliest.
    Imp::new(t + 50, 1, 1, 1, VIDEO).insert(&db).await;
    let (rows, stats) = export(&db).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ts_ms, t);
    assert_eq!(stats.impressions_duplicate, 1);
}

/// The features are the stored vector untouched, in `FEATURES_V1` order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn features_are_the_stored_vector() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    Imp::new(t, 1, 1, 1, REEL).insert(&db).await;
    let (rows, _) = export(&db).await;
    assert_eq!(rows[0].features, features(3));
    assert_eq!(rows[0].features.len(), FEATURES_V1.len());
    assert_eq!((rows[0].ts_ms, rows[0].viewer_id), (t, 1));
}

/// Reading changes nothing: every table is identical after, the transaction is read only, and
/// the application role (which cannot update) can run it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_is_read_only() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    Imp::new(t, 1, 1, 1, REEL).insert(&db).await;
    view(t + 100, 1, 1, 1, 100).insert(&db).await;
    engage(&db, t + 200, 1, 1, Some(1), SHARE).await;
    let fingerprint = || async {
        let mut all = Vec::new();
        for table in [
            "feed_impressions",
            "view_events",
            "engagement_events",
            "feed_totals",
        ] {
            let sql = format!(
                "SELECT count(*)::text || ':' || coalesce(md5(string_agg(x::text, ',' ORDER BY x::text)), '') FROM {table} x"
            );
            let one: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&db.owner)
                .await
                .unwrap();
            all.push(one);
        }
        all
    };
    let before = fingerprint().await;
    let (rows, _) = export(&db).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(fingerprint().await, before);

    // The transaction the export reads in refuses a write, even from the owner role.
    let mut tx = begin_read_only(&db.owner).await.unwrap();
    let err = sqlx::query("DELETE FROM feed_impressions")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    let code = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.to_string());
    assert_eq!(
        code.as_deref(),
        Some("25006"),
        "read_only_sql_transaction: {err}"
    );
    drop(tx);
    assert_eq!(fingerprint().await, before);
}

/// The three files, cut at the times of the split, a row at a cut in the later one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_are_cut_at_the_split_times() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    let cuts = Cuts {
        t_val_ms: t + 3000,
        t_test_ms: t + 5000,
    };
    for (n, dt) in [
        (1u8, 0),
        (2, 2999),
        (3, 3000),
        (4, 4999),
        (5, 5000),
        (6, 9000),
    ] {
        Imp::new(t + dt, n, 1, i64::from(n), VIDEO)
            .insert(&db)
            .await;
    }
    let dir = scratch("cuts");
    let stats = export_files(&db.app, &dir, cuts).await.unwrap();
    assert_eq!(stats.rows, 6);
    let posts = |name: &str| -> Vec<String> {
        let text = fs::read_to_string(dir.join(name)).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap(), csv_header(), "{name} header");
        lines
            .map(|l| l.split(',').nth(2).unwrap().to_owned())
            .collect()
    };
    assert_eq!(posts("train.csv"), ["1", "2"]);
    assert_eq!(posts("valid.csv"), ["3", "4"]);
    assert_eq!(posts("test.csv"), ["5", "6"]);
    assert_eq!(cuts.window(t + 2999), Window::Train);
    assert_eq!(cuts.window(t + 3000), Window::Valid);
    assert_eq!(cuts.window(t + 4999), Window::Valid);
    assert_eq!(cuts.window(t + 5000), Window::Test);
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-eval-features")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The schema is pinned: the header, one line of a row, and the names against the event log's
/// own source, so a feature added there fails here.
#[test]
fn row_schema_is_pinned() {
    assert_eq!(
        csv_header(),
        "ts_ms,viewer_id,post_id,viewed,age_hours,likes,comments,views,completions,\
         author_followers,is_video,is_reel,caption_chars,viewer_follows_author,\
         viewer_author_likes_30d,viewer_author_comments_30d,position,\
         completed,rewatch,shared,commented,saved,fast_skip,not_interested"
    );
    assert_eq!(
        IDENTITY.len() + FEATURES_V1.len() + LABELS.len(),
        csv_header().split(',').count()
    );
    let r = Row {
        ts_ms: 1_700_000_000_123,
        viewer_id: 7,
        post_id: 9,
        viewed: true,
        features: features(3),
        labels: Labels {
            completed: true,
            rewatch: true,
            not_interested: true,
            ..Labels::default()
        },
    };
    assert_eq!(
        csv_line(&r),
        "1700000000123,7,9,1,0.5,1.5,2.5,3.5,4.5,5.5,6.5,7.5,8.5,9.5,10.5,11.5,3,1,1,0,0,0,0,1"
    );

    // Names and order match the log's own constant.
    let src =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../sn-events/src/lib.rs"))
            .unwrap();
    let body = src
        .split("pub const FEATURES_V1: &[&str] = &[")
        .nth(1)
        .and_then(|s| s.split("];").next())
        .unwrap();
    let names: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
    assert_eq!(names, FEATURES_V1);
}

/// The numbers the export reads are the workspace's own enums.
#[test]
fn kinds_match_the_workspace_enums() {
    use sn_core::{EngagementKind, FeedMode, PostKind};
    assert_eq!(features::RANKED_MODE, FeedMode::Ranked as i16);
    assert_eq!(features::REEL_KIND, PostKind::Reel as i16);
    assert_eq!(features::SHARE_KIND, EngagementKind::Share as i16);
    assert_eq!(features::COMMENT_KIND, EngagementKind::Comment as i16);
    assert_eq!(features::SAVE_KIND, EngagementKind::Save as i16);
    assert_eq!(
        features::NOT_INTERESTED_KIND,
        EngagementKind::NotInterested as i16
    );
}

/// A seeded export in which every label is a function of one feature, written for the LightGBM
/// recipe. With `SN_LIGHTGBM` set to the executable, `train.sh` runs on it and must leave a model
/// and a score file per event, and the models stay inside what our own evaluator reads
/// (ADR-60): numerical splits and no linear trees. Without it the files are written and nothing
/// is run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seeded_export_trains_with_the_recipe() {
    let (_slot, db) = db!();
    let t = base_ms(&db).await;
    let n = 3000i64;
    for i in 0..n {
        let (likes, comments, age) = ((i * 7) % 11, (i * 5) % 10, (i * 3) % 12);
        let mut f = features((i % 10) as i16);
        f[0] = age as f32;
        f[1] = likes as f32;
        f[2] = comments as f32;
        let kind = if i % 3 == 0 { REEL } else { VIDEO };
        let req = (i % 200) as u8;
        let ts = t + i * 1000;
        Imp {
            features: Some(f),
            ..Imp::new(ts, req, 1 + i % 100, 10_000 + i, kind)
        }
        .insert(&db)
        .await;
        let skip = kind == REEL && comments >= 7;
        Vw {
            watch: Some(if age < 3 { 12_000 } else { 6_000 }),
            duration: Some(10_000),
            completed: likes > 5,
            ..view(
                ts + 2000,
                req,
                1 + i % 100,
                10_000 + i,
                if skip { 400 } else { 3000 },
            )
        }
        .insert(&db)
        .await;
        for (hit, kind) in [
            (likes == 10, SHARE),
            (comments == 9, COMMENT),
            (age >= 10, NOT_INTERESTED),
        ] {
            if hit {
                engage(&db, ts + 3000, req, 1 + i % 100, Some(10_000 + i), kind).await;
            }
        }
    }
    let dir = scratch("recipe");
    let cuts = Cuts {
        t_val_ms: t + n * 800,
        t_test_ms: t + n * 900,
    };
    let stats = export_files(&db.app, &dir, cuts).await.unwrap();
    assert_eq!(stats.rows, n as u64);
    let lines = |f: &str| fs::read_to_string(dir.join(f)).unwrap().lines().count() as i64 - 1;
    assert_eq!(
        (lines("train.csv"), lines("valid.csv"), lines("test.csv")),
        (2400, 300, 300)
    );

    let Ok(exe) = std::env::var("SN_LIGHTGBM") else {
        eprintln!("SKIPPED running train.sh: SN_LIGHTGBM is not set");
        return;
    };
    let out = dir.join("models");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("recipe/train.sh");
    let run = std::process::Command::new("bash")
        .arg(&script)
        .arg(&dir)
        .arg(&out)
        .env("LIGHTGBM", exe)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout)
            .chars()
            .rev()
            .take(2000)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>(),
        String::from_utf8_lossy(&run.stderr)
    );
    for event in [
        "completed",
        "rewatch",
        "shared",
        "commented",
        "fast_skip",
        "not_interested",
    ] {
        let model = fs::read_to_string(out.join(format!("model_{event}.txt"))).unwrap();
        assert!(model.starts_with("tree\n"), "{event}");
        assert!(model.contains("objective=binary"), "{event}");
        assert!(
            model.contains("max_feature_idx=12"),
            "{event}: only the 13 features"
        );
        assert!(
            model.contains(&format!("feature_names={}\n", FEATURES_V1.join(" "))),
            "{event}: feature i is FEATURES_V1[i]"
        );
        assert!(!model.contains("is_linear=1"), "{event}: a linear tree");
        assert!(
            !model.contains("cat_boundaries"),
            "{event}: a categorical split"
        );
        let scores = fs::read_to_string(out.join(format!("score_{event}.txt"))).unwrap();
        assert_eq!(
            scores.lines().count(),
            300,
            "{event}: one score per test row"
        );
    }
}
