//! The feed against PostgreSQL, the real graph, social
//! and event log crates and the bus.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a test fails loudly on the first broken expectation"
)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use sn_core::{FeedMode, PostKind};
use support::*;

macro_rules! db_app {
    ($cfg:expr, $rules:expr) => {{
        let Some(db) = sn_db::testing::test_db(concat!(module_path!(), ":", line!())).await else {
            return;
        };
        app(db, &$cfg, &$rules).await
    }};
}

/// position, feed_mode, model_version, score, features length, viewer_id, request_id.
type ImpressionRow = (i16, i16, String, Option<f32>, Option<i32>, i64, Vec<u8>);

/// A small deterministic generator, so a failure replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 50 random viewers over a random graph: every page of the chronological home equals the SQL
/// pull, before and after posts fanned out by the listener. The timeline holds 12 entries and
/// authors over 25 followers are big, so the merge's floors and the SQL continuation are used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_matches_sql_pull() {
    let _slot = db_slot().await;
    let mut cfg = feed_cfg();
    cfg.timeline_capacity = 12;
    cfg.fanout_follower_threshold = 25;
    let app = db_app!(cfg, open_rules());
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut users = Vec::new();
    for i in 0..90 {
        let private = rng.below(6) == 0;
        users.push(
            seed_with(
                &app,
                &format!("user{i}"),
                Opts {
                    private,
                    ..Opts::default()
                },
            )
            .await,
        );
    }
    // Three popular authors everyone may follow, the rest at random.
    for (i, u) in users.iter().enumerate() {
        for (j, v) in users.iter().enumerate() {
            let popular = j < 3 && rng.below(10) < 6;
            if i != j && (popular || rng.below(100) < 12) {
                follow_row(&app, u, v).await;
            }
        }
    }
    recount(&app).await;
    let big: i64 =
        sqlx::query_scalar("SELECT count(*) FROM user_counters WHERE follower_count > 25")
            .fetch_one(&app.db.owner)
            .await
            .unwrap();
    assert!(big >= 2, "the graph must hold big authors ({big})");
    for _ in 0..900 {
        let author = &users[usize::try_from(rng.below(90)).unwrap()];
        let kind = match rng.below(10) {
            0 => PostKind::Story,
            1 => PostKind::Reel,
            2 => PostKind::Video,
            _ => PostKind::Photo,
        };
        let ago = Duration::from_secs(rng.below(3 * 86_400));
        post_with(
            &app,
            author,
            PostOpts {
                kind,
                restricted: rng.below(25) == 0,
                ago,
                emit: false,
            },
        )
        .await;
    }
    // Some blocks, mutes and not interested marks.
    for _ in 0..30 {
        let (a, b) = (rng.below(90) as usize, rng.below(90) as usize);
        if a != b {
            let table = if rng.below(2) == 0 {
                "blocks (blocker_id, blocked_id)"
            } else {
                "mutes (muter_id, muted_id)"
            };
            exec(
                &app,
                &format!(
                    "INSERT INTO {table} VALUES ({}, {}) ON CONFLICT DO NOTHING",
                    users[a].id, users[b].id
                ),
            )
            .await;
        }
    }
    exec(&app, "INSERT INTO not_interested (user_id, post_id) \
                SELECT f.follower_id, p.id FROM follows f JOIN posts p ON p.author_id = f.followee_id \
                WHERE (p.id % 17) = 0 ON CONFLICT DO NOTHING").await;
    let mut viewers = Vec::new();
    while viewers.len() < 50 {
        let v = rng.below(90) as usize;
        if !viewers.contains(&v) {
            viewers.push(v);
        }
    }
    let mut compared = 0;
    for &v in &viewers {
        let limit = 1 + u32::try_from(rng.below(15)).unwrap();
        let home = all_home(&app, &users[v], limit).await;
        let sql = all_sql(&app, &users[v], limit).await;
        assert_eq!(home, sql, "viewer {v} at limit {limit}");
        compared += home.len();
    }
    assert!(compared > 500, "only {compared} posts compared");
    // New posts reach the timelines now in memory through the bus.
    for _ in 0..60 {
        let author = &users[usize::try_from(rng.below(90)).unwrap()];
        let emit = PostOpts {
            emit: true,
            ..PostOpts::default()
        };
        post_with(&app, author, emit).await;
    }
    for &v in &viewers {
        let viewer = &users[v];
        let sql = all_sql(&app, viewer, 10).await;
        let ok = eventually(|| async { all_home(&app, viewer, 10).await == sql }).await;
        assert!(
            ok,
            "viewer {v} after fan-out: home {:?} sql {:?}",
            all_home(&app, viewer, 10).await,
            sql
        );
    }
}

/// The window of the SQL pull ends just above a followee's post the viewer marked not
/// interested, and the timeline's build asks for one post: the probe below the window must
/// still find that followee's next post. Leaving it out set the floor below it, and home
/// skipped it for good (the flake of `home_matches_sql_pull`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_not_interested_post_at_the_window_end_hides_no_later_post() {
    let _slot = db_slot().await;
    let mut cfg = feed_cfg();
    cfg.timeline_capacity = 1;
    let app = db_app!(cfg, open_rules());
    let viewer = seed(&app, "viewer").await;
    let x = seed(&app, "xauthor").await;
    let y = seed(&app, "yauthor").await;
    let stranger = seed(&app, "stranger").await;
    follow_row(&app, &viewer, &x).await;
    follow_row(&app, &viewer, &y).await;
    recount(&app).await;
    let at = |minutes: u64| PostOpts {
        ago: Duration::from_secs(60 * minutes),
        ..PostOpts::default()
    };
    let x_hidden = post_with(&app, &x, at(60)).await;
    let x_next = post_with(&app, &x, at(61)).await;
    let y_post = post_with(&app, &y, at(62)).await;
    exec(
        &app,
        &format!(
            "INSERT INTO not_interested (user_id, post_id) VALUES ({}, {})",
            viewer.id, x_hidden.id
        ),
    )
    .await;
    // The pull's window is its 256 newest posts: all the stranger's, newer than the rest.
    for s in 0..256 {
        post_with(&app, &stranger, at(s % 50)).await;
    }
    let want = vec![x_next.id, y_post.id];
    for limit in [1, 2, 10] {
        assert_eq!(
            all_sql(&app, &viewer, limit).await,
            want,
            "pull at limit {limit}"
        );
        assert_eq!(
            all_home(&app, &viewer, limit).await,
            want,
            "home at limit {limit}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_video_on_top() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    follow_row(&app, &viewer, &author).await;
    recount(&app).await;
    for i in 0..5 {
        post_with(
            &app,
            &author,
            PostOpts {
                ago: Duration::from_secs(60 * (i + 1)),
                ..PostOpts::default()
            },
        )
        .await;
    }
    let first = app
        .feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 5);
    // Uploaded ten minutes ago, ready now: its feed id is minted at publication.
    let video = post_with(
        &app,
        &author,
        PostOpts {
            kind: PostKind::Video,
            emit: true,
            ..PostOpts::default()
        },
    )
    .await;
    exec(
        &app,
        &format!(
            "UPDATE posts SET created_at = now() - interval '10 minutes' WHERE id = {}",
            video.id
        ),
    )
    .await;
    let ok = eventually(|| async {
        let page = app
            .feed
            .home(&viewer.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
        ids(&page).first() == Some(&video.id)
    })
    .await;
    assert!(ok, "the late video is first");
    let page = app
        .feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 6);
    assert_eq!(page.items[0].kind, "video");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unfollow_removes_entries() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let gone = seed(&app, "gone").await;
    let kept = seed(&app, "kept").await;
    for a in [&gone, &kept] {
        assert_eq!(
            call(
                &app.router,
                &viewer,
                "PUT",
                &format!("/api/v1/users/{}/follow", a.id)
            )
            .await
            .status,
            200
        );
    }
    let g = post(&app, &gone).await;
    let k = post(&app, &kept).await;
    let page = app
        .feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    assert_eq!(ids(&page), vec![k.id, g.id]);
    // The author stays public, so only the event can take the entries out.
    assert_eq!(
        call(
            &app.router,
            &viewer,
            "DELETE",
            &format!("/api/v1/users/{}/follow", gone.id)
        )
        .await
        .status,
        204
    );
    let ok = eventually(|| async {
        let page = app
            .feed
            .home(&viewer.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
        ids(&page) == vec![k.id]
    })
    .await;
    assert!(ok, "the unfollowed author's post left the timeline");
    let ranked = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, None, 20)
        .await
        .unwrap();
    assert_eq!(ids(&ranked), vec![k.id]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_unfollowed_filtered() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let blocked = seed(&app, "blocker").await;
    let hidden_post = seed(&app, "marked").await;
    for a in [&private, &blocked, &hidden_post] {
        follow_row(&app, &viewer, a).await;
    }
    recount(&app).await;
    let p = post(&app, &private).await;
    let b = post(&app, &blocked).await;
    let n = post(&app, &hidden_post).await;
    let page = app
        .feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    assert_eq!(
        ids(&page),
        vec![n.id, b.id, p.id],
        "the timeline holds all three"
    );
    // Written behind the feed's back, with no event: the reads alone must catch them.
    exec(
        &app,
        &format!(
            "DELETE FROM follows WHERE follower_id = {} AND followee_id = {}",
            viewer.id, private.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            blocked.id, viewer.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO not_interested (user_id, post_id) VALUES ({}, {})",
            viewer.id, n.id
        ),
    )
    .await;
    // The hidden set is cached by sn-graph for up to 10 minutes; the block is still caught by
    // the visibility checks.
    for mode in [FeedMode::Chronological, FeedMode::Ranked] {
        let page = app
            .feed
            .home(&viewer.current(), mode, None, 20)
            .await
            .unwrap();
        assert!(ids(&page).is_empty(), "{mode:?}: {:?}", ids(&page));
    }
    let reels_view = app
        .feed
        .reels(&viewer.current(), FeedMode::Popular, None, 20)
        .await
        .unwrap();
    assert!(reels_view.items.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ranked_logs_features() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    follow_row(&app, &viewer, &author).await;
    recount(&app).await;
    let mut posts = Vec::new();
    for i in 0..5 {
        posts.push(
            post_with(
                &app,
                &author,
                PostOpts {
                    ago: Duration::from_secs(3600 * i),
                    ..PostOpts::default()
                },
            )
            .await,
        );
    }
    // An old post is ranked after the recent ones, in feed order.
    let old = post_with(
        &app,
        &author,
        PostOpts {
            ago: Duration::from_secs(80 * 3600),
            ..PostOpts::default()
        },
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO post_counters (post_id, like_count) VALUES ({}, 50)",
            posts[4].id
        ),
    )
    .await;
    let first = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, None, 3)
        .await
        .unwrap();
    assert_eq!(first.mode, FeedMode::Ranked);
    assert_eq!(
        ids(&first)[0],
        posts[4].id,
        "50 likes outrank four hours of age"
    );
    let cursor = first.next_cursor.clone().unwrap();
    assert!(cursor.starts_with(&first.request_id), "{cursor}");
    let second = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, Some(&cursor), 3)
        .await
        .unwrap();
    assert_eq!(
        second.request_id, first.request_id,
        "one request id spans the pages"
    );
    assert_eq!(*ids(&second).last().unwrap(), old.id);
    assert!(second.next_cursor.is_none());
    let seen: HashSet<i64> = ids(&first).into_iter().chain(ids(&second)).collect();
    assert_eq!(seen.len(), 6, "every post once");
    app.events.flush_now().await;
    let rows: Vec<ImpressionRow> = sqlx::query_as(
        "SELECT position, feed_mode, model_version, score, array_length(features, 1), viewer_id, request_id \
         FROM feed_impressions ORDER BY position",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(rows.len(), 6, "every served post logged once");
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.0, i16::try_from(i).unwrap());
        assert_eq!(r.1, FeedMode::Ranked as i16);
        assert_eq!(r.2, "ranked-0");
        assert!(r.3.is_some(), "score logged");
        assert_eq!(r.4, Some(13), "FEATURES_V1 vector logged");
        assert_eq!(r.5, viewer.id);
        assert_eq!(
            r.6.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            first.request_id
        );
    }
    let features: Vec<f32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT features FROM feed_impressions WHERE post_id = {}",
        posts[4].id
    )))
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(features[1], 50.0, "likes");
    assert_eq!(features[5], 1.0, "author_followers");
    assert_eq!(features[9], 1.0, "viewer_follows_author");
    assert_eq!(features[12], 0.0, "position");
    // A chronological page of the same viewer leaves no row.
    app.feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    app.events.flush_now().await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM feed_impressions")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(n, 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adult_default_is_ranked() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let adult = seed(&app, "adult").await;
    let chooser = seed_with(
        &app,
        "chooser",
        Opts {
            home_default: 1,
            ..Opts::default()
        },
    )
    .await;
    let home = get(&app, &adult, "/api/v1/feed/home").await;
    assert_eq!(home.status, 200, "{}", home.json);
    assert_eq!(home.json["mode"], "ranked");
    assert_eq!(home.json["request_id"].as_str().unwrap().len(), 32);
    let reels = get(&app, &adult, "/api/v1/feed/reels").await;
    assert_eq!(reels.json["mode"], "ranked");
    let chosen = get(&app, &chooser, "/api/v1/feed/home").await;
    assert_eq!(
        chosen.json["mode"], "chronological",
        "a stored choice is kept"
    );
    let asked = get(&app, &adult, "/api/v1/feed/home?mode=chronological").await;
    assert_eq!(asked.json["mode"], "chronological");
    assert_eq!(
        get(&app, &adult, "/api/v1/feed/home?mode=popular")
            .await
            .status,
        422
    );
    assert_eq!(
        get(&app, &adult, "/api/v1/feed/reels?mode=chronological")
            .await
            .status,
        422
    );
    assert_eq!(
        get(&app, &adult, "/api/v1/feed/home?limit=x").await.status,
        400
    );
    assert_eq!(
        get(
            &app,
            &adult,
            "/api/v1/feed/home?mode=chronological&cursor=x"
        )
        .await
        .status,
        400
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minor_gets_no_ranked() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let minor = seed_with(
        &app,
        "minor",
        Opts {
            minor: true,
            ..Opts::default()
        },
    )
    .await;
    let friend = seed(&app, "friend").await;
    follow_row(&app, &minor, &friend).await;
    recount(&app).await;
    post(&app, &friend).await;
    assert_eq!(
        get(&app, &minor, "/api/v1/feed/home?mode=ranked")
            .await
            .status,
        422
    );
    assert_eq!(
        get(&app, &minor, "/api/v1/feed/reels?mode=ranked")
            .await
            .status,
        422
    );
    let home = get(&app, &minor, "/api/v1/feed/home").await;
    assert_eq!(home.json["mode"], "chronological");
    assert_eq!(home.json["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        get(&app, &minor, "/api/v1/feed/reels").await.json["mode"],
        "popular"
    );
    // Even a stored ranked default is lowered for a minor.
    exec(
        &app,
        &format!(
            "UPDATE users SET feed_mode_default = 3, reels_mode_default = 3 WHERE id = {}",
            minor.id
        ),
    )
    .await;
    assert_eq!(
        get(&app, &minor, "/api/v1/feed/home").await.json["mode"],
        "chronological"
    );
    assert_eq!(
        get(&app, &minor, "/api/v1/feed/reels").await.json["mode"],
        "popular"
    );
    let direct = app
        .feed
        .home(&minor.current(), FeedMode::Ranked, None, 20)
        .await;
    assert_eq!(
        direct.unwrap_err().code,
        sn_core::ErrorCode::ValidationFailed
    );
    app.events.flush_now().await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM feed_impressions")
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(n, 0, "nothing of a minor is logged profiled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feed_rate_limit() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), real_rules());
    let user = seed(&app, "reader").await;
    let rule = real_rules()
        .into_iter()
        .find(|r| r.action == sn_core::RateAction::Feed)
        .unwrap();
    let paths = [
        "/api/v1/feed/home?mode=chronological",
        "/api/v1/feed/reels?mode=popular",
        "/api/v1/stories/tray",
    ];
    for i in 0..rule.burst {
        let r = get(&app, &user, paths[usize::try_from(i).unwrap() % 3]).await;
        assert_eq!(r.status, 200, "request {i}: {}", r.json);
    }
    for path in paths {
        let r = get(&app, &user, path).await;
        assert_eq!(r.status, 429, "{path}");
        assert_eq!(r.json["error"]["extra"]["limit"], "rate");
        assert!(r.retry_after.is_some());
    }
    let text = app.metrics.render();
    assert!(
        text.contains("sn_rate_limited_total{action=\"feed\"} 3"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn story_tray_lists_followees_with_live_stories() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let older = seed(&app, "older").await;
    let newer = seed(&app, "newer").await;
    let blocked = seed(&app, "blocked").await;
    let stranger = seed(&app, "stranger").await;
    let restricted = seed(&app, "restricted").await;
    let muted = seed(&app, "muted").await;
    for a in [&older, &newer, &blocked, &restricted, &muted] {
        follow_row(&app, &viewer, a).await;
    }
    let story = |ago: u64| PostOpts {
        kind: PostKind::Story,
        ago: Duration::from_secs(ago),
        ..PostOpts::default()
    };
    post_with(&app, &older, story(600)).await;
    post_with(&app, &older, story(500)).await;
    post_with(&app, &newer, story(10)).await;
    post_with(&app, &blocked, story(5)).await;
    post_with(&app, &stranger, story(5)).await;
    post_with(&app, &muted, story(5)).await;
    post_with(
        &app,
        &restricted,
        PostOpts {
            restricted: true,
            ..story(5)
        },
    )
    .await;
    let expired = post_with(&app, &newer, story(5)).await;
    exec(
        &app,
        &format!(
            "UPDATE posts SET expires_at = now() - interval '1 second' WHERE id = {}",
            expired.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
            viewer.id, blocked.id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO mutes (muter_id, muted_id) VALUES ({}, {})",
            viewer.id, muted.id
        ),
    )
    .await;
    let tray = get(&app, &viewer, "/api/v1/stories/tray").await;
    assert_eq!(tray.status, 200);
    let entries = tray.json.as_array().unwrap();
    let names: Vec<&str> = entries
        .iter()
        .map(|e| e["user"]["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["newer", "older"]);
    assert_eq!(entries[0]["story_count"], 1);
    assert_eq!(entries[1]["story_count"], 2);
    assert!(
        entries[0]["latest_story_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reels_popular_orders_by_score_and_pages_one_snapshot() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    let muted = seed(&app, "muted").await;
    let private = seed_with(
        &app,
        "private",
        Opts {
            private: true,
            ..Opts::default()
        },
    )
    .await;
    let reel = PostOpts {
        kind: PostKind::Reel,
        ..PostOpts::default()
    };
    let mut reels = Vec::new();
    for _ in 0..4 {
        reels.push(post_with(&app, &author, reel).await);
    }
    post_with(&app, &muted, reel).await;
    post_with(&app, &private, reel).await;
    post_with(
        &app,
        &author,
        PostOpts {
            restricted: true,
            ..reel
        },
    )
    .await;
    post_with(
        &app,
        &author,
        PostOpts {
            ago: Duration::from_secs(8 * 86_400),
            ..reel
        },
    )
    .await;
    post(&app, &author).await;
    exec(
        &app,
        &format!(
            "INSERT INTO post_counters (post_id, completion_count) VALUES ({}, 9)",
            reels[0].id
        ),
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO mutes (muter_id, muted_id) VALUES ({}, {})",
            viewer.id, muted.id
        ),
    )
    .await;
    let first = app
        .feed
        .reels(&viewer.current(), FeedMode::Popular, None, 2)
        .await
        .unwrap();
    assert_eq!(first.mode, FeedMode::Popular);
    assert_eq!(ids(&first)[0], reels[0].id, "completions lift a reel");
    let second = app
        .feed
        .reels(
            &viewer.current(),
            FeedMode::Popular,
            first.next_cursor.as_deref(),
            2,
        )
        .await
        .unwrap();
    let all: Vec<i64> = ids(&first).into_iter().chain(ids(&second)).collect();
    let mut expected: Vec<i64> = reels.iter().map(|r| r.id).collect();
    expected.sort_unstable();
    let mut got = all.clone();
    got.sort_unstable();
    assert_eq!(
        got, expected,
        "public, unrestricted reels of the week, the muted author's left out"
    );
    assert!(
        second.next_cursor.is_none()
            || ids(&app
                .feed
                .reels(
                    &viewer.current(),
                    FeedMode::Popular,
                    second.next_cursor.as_deref(),
                    2
                )
                .await
                .unwrap())
            .is_empty()
    );
    // Another viewer's cursor answers a fresh first page, never this viewer's snapshot.
    let other = seed(&app, "other").await;
    let fresh = app
        .feed
        .reels(
            &other.current(),
            FeedMode::Popular,
            first.next_cursor.as_deref(),
            2,
        )
        .await
        .unwrap();
    assert_ne!(fresh.request_id, first.request_id);
    // Popular pages leave counts only; ranked reels pages are profiled with features.
    app.feed
        .reels(&viewer.current(), FeedMode::Ranked, None, 10)
        .await
        .unwrap();
    app.events.flush_now().await;
    let rows: Vec<(String, i16, Option<i32>)> = sqlx::query_as(
        "SELECT model_version, surface, array_length(features, 1) FROM feed_impressions",
    )
    .fetch_all(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|r| r.0 == "ranked-0" && r.1 == sn_core::Surface::Reels as i16 && r.2 == Some(13))
    );
}

/// An author over the fan-out threshold (10,000 followers, the production value) is never
/// loaded by the feed: publishing its posts costs no follower load, whatever the demand.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_author_over_the_threshold_is_never_loaded() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let star = seed(&app, "star").await;
    let viewer = seed(&app, "viewer").await;
    follow_row(&app, &viewer, &star).await;
    exec(
        &app,
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, state, \
                feed_mode_default, reels_mode_default, terms_version) \
                SELECT 9000000000 + g, 'fan' || g, false, false, current_date - 7000, 0, 3, 3, 1 \
                FROM generate_series(1, 10000) g",
    )
    .await;
    exec(
        &app,
        &format!(
            "INSERT INTO follows (follower_id, followee_id) \
                SELECT 9000000000 + g, {} FROM generate_series(1, 10000) g",
            star.id
        ),
    )
    .await;
    recount(&app).await;
    app.feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    let mut posts = Vec::new();
    for _ in 0..20 {
        posts.push(
            post_with(
                &app,
                &star,
                PostOpts {
                    emit: true,
                    ..PostOpts::default()
                },
            )
            .await,
        );
    }
    let newest = posts.last().unwrap().id;
    let ok = eventually(|| async {
        let page = app
            .feed
            .home(&viewer.current(), FeedMode::Chronological, None, 20)
            .await
            .unwrap();
        ids(&page).first() == Some(&newest)
    })
    .await;
    assert!(
        ok,
        "the big author's posts reach the viewer through its list"
    );
    let page = app
        .feed
        .home(&viewer.current(), FeedMode::Chronological, None, 20)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 20);
    let text = app.metrics.render();
    assert!(text.contains("sn_graph_bitmap_rebuilds_total 0"), "{text}");
    assert!(
        text.contains("sn_feed_follower_cache_total{outcome=\"big\"} 20"),
        "{text}"
    );
}

/// Every page of `viewer`'s chronological home equals the SQL pull, each post once, once the
/// listener has applied what was published.
async fn home_settles_to_sql(app: &App, viewer: &User, what: &str) {
    let ok = eventually(|| async {
        let sql = all_sql(app, viewer, 4).await;
        all_home(app, viewer, 4).await == sql
    })
    .await;
    let home = all_home(app, viewer, 4).await;
    let sql = all_sql(app, viewer, 4).await;
    let unique: HashSet<i64> = home.iter().copied().collect();
    assert_eq!(unique.len(), home.len(), "{what}: a post twice in {home:?}");
    assert!(ok, "{what}: home {home:?} sql {sql:?}");
}

/// An author who crosses the fan-out threshold upward while followers' timelines live, then
/// hovers around it, and a random graph with crossings: every page of every viewer equals the
/// SQL pull, each post once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_threshold_crossing_keeps_home_equal_to_the_sql_pull() {
    let _slot = db_slot().await;
    let mut cfg = feed_cfg();
    cfg.timeline_capacity = 12;
    cfg.fanout_follower_threshold = 5;
    let app = db_app!(cfg, open_rules());
    let author = seed(&app, "author").await;
    let mut viewers = Vec::new();
    for i in 0..3 {
        let v = seed(&app, &format!("viewer{i}")).await;
        follow_row(&app, &v, &author).await;
        viewers.push(v);
    }
    let mut fans = Vec::new();
    for i in 0..6 {
        fans.push(seed(&app, &format!("fan{i}")).await);
    }
    recount(&app).await;
    let emit = PostOpts {
        emit: true,
        ..PostOpts::default()
    };
    for v in &viewers {
        all_home(&app, v, 4).await;
    }
    post_with(&app, &author, emit).await;
    // Up: 3 followers become 6, over the threshold of 5, while the timelines live.
    for f in &fans[..3] {
        follow(&app, f, &author).await;
    }
    post_with(&app, &author, emit).await;
    post_with(&app, &author, emit).await;
    for v in &viewers {
        home_settles_to_sql(&app, v, "after crossing up").await;
    }
    // Hovering: 5, 6, 5, 6 followers, a post at each step.
    for f in [&fans[2], &fans[3], &fans[3], &fans[4]] {
        let following: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2)",
        )
        .bind(f.id)
        .bind(author.id)
        .fetch_one(&app.db.owner)
        .await
        .unwrap();
        if following {
            unfollow(&app, f, &author).await;
        } else {
            follow(&app, f, &author).await;
        }
        post_with(&app, &author, emit).await;
        for v in &viewers {
            all_home(&app, v, 4).await;
        }
    }
    for v in &viewers {
        home_settles_to_sql(&app, v, "after hovering").await;
    }

    // A random graph: 24 users, follows, unfollows and publishes through the routes and the
    // bus while the viewers read, so authors cross the threshold both ways.
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut users = Vec::new();
    for i in 0..24 {
        users.push(seed(&app, &format!("rand{i}")).await);
    }
    for (i, u) in users.iter().enumerate() {
        for (j, v) in users.iter().enumerate() {
            if i != j && rng.below(100) < 18 {
                follow_row(&app, u, v).await;
            }
        }
    }
    recount(&app).await;
    for u in &users {
        all_home(&app, u, 4).await;
    }
    let mut crossings = 0;
    for _ in 0..240 {
        let a = usize::try_from(rng.below(24)).unwrap();
        let b = usize::try_from(rng.below(24)).unwrap();
        match rng.below(4) {
            0 | 1 if a != b => {
                let before: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM follows WHERE followee_id = $1")
                        .bind(users[b].id)
                        .fetch_one(&app.db.owner)
                        .await
                        .unwrap();
                let following: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2)",
                )
                .bind(users[a].id)
                .bind(users[b].id)
                .fetch_one(&app.db.owner)
                .await
                .unwrap();
                if following {
                    unfollow(&app, &users[a], &users[b]).await;
                } else {
                    follow(&app, &users[a], &users[b]).await;
                    if before == 5 {
                        crossings += 1;
                    }
                }
            }
            2 => {
                post_with(&app, &users[a], emit).await;
            }
            _ => {
                all_home(&app, &users[a], 4).await;
            }
        }
    }
    assert!(crossings > 0, "no author crossed the threshold upward");
    for (i, u) in users.iter().enumerate() {
        home_settles_to_sql(&app, u, &format!("random viewer {i}")).await;
    }
}

/// A fan-out whose follower read keeps failing leaves no timeline without the post.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_fanout_leaves_no_timeline_wrong() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    follow_row(&app, &viewer, &author).await;
    recount(&app).await;
    post(&app, &author).await;
    assert_eq!(all_home(&app, &viewer, 10).await.len(), 1);
    exec(
        &app,
        "ALTER TABLE user_counters RENAME TO user_counters_away",
    )
    .await;
    let p = post_with(
        &app,
        &author,
        PostOpts {
            emit: true,
            ..PostOpts::default()
        },
    )
    .await;
    let failed = eventually(|| async { metric(&app, "sn_feed_fanout_failures_total") >= 1 }).await;
    exec(
        &app,
        "ALTER TABLE user_counters_away RENAME TO user_counters",
    )
    .await;
    assert!(failed, "the fan-out failed");
    let home = all_home(&app, &viewer, 10).await;
    assert_eq!(home.first(), Some(&p.id), "{home:?}");
    assert_eq!(home, all_sql(&app, &viewer, 10).await);
}

/// A post or an author restricted after the candidates were gathered is served on no page:
/// fresh pages of the cached popular list, and every cursor taken before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restricted_posts_are_never_served() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    let other = seed(&app, "other").await;
    follow_row(&app, &viewer, &author).await;
    follow_row(&app, &viewer, &other).await;
    recount(&app).await;
    let reel = PostOpts {
        kind: PostKind::Reel,
        ..PostOpts::default()
    };
    let mut all = Vec::new();
    for i in 0..6 {
        all.push(post_with(&app, if i % 2 == 0 { &author } else { &other }, reel).await);
        all.push(post(&app, if i % 2 == 0 { &author } else { &other }).await);
    }
    let cur = |p: &sn_feed::FeedPage| p.next_cursor.clone();
    let home_ranked = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, None, 2)
        .await
        .unwrap();
    let reels_ranked = app
        .feed
        .reels(&viewer.current(), FeedMode::Ranked, None, 2)
        .await
        .unwrap();
    let reels_popular = app
        .feed
        .reels(&viewer.current(), FeedMode::Popular, None, 2)
        .await
        .unwrap();
    app.feed
        .home(&viewer.current(), FeedMode::Chronological, None, 2)
        .await
        .unwrap();
    // One post of each author restricted, and the whole of `other`.
    let restricted_post = all[4].id;
    let restricted_photo = all[5].id;
    exec(
        &app,
        &format!(
            "UPDATE posts SET restricted = true WHERE id IN ({restricted_post}, {restricted_photo})"
        ),
    )
    .await;
    exec(
        &app,
        &format!("UPDATE users SET restricted = true WHERE id = {}", other.id),
    )
    .await;
    let barred: HashSet<i64> = all
        .iter()
        .filter(|p| p.id == restricted_post || p.id == restricted_photo || p.author == other.id)
        .map(|p| p.id)
        .collect();
    let mut seen: Vec<(String, Vec<i64>)> = Vec::new();
    seen.push(("home ranked cursor".into(), {
        let mut out = Vec::new();
        let mut c = cur(&home_ranked);
        while let Some(x) = c {
            let p = app
                .feed
                .home(&viewer.current(), FeedMode::Ranked, Some(&x), 2)
                .await
                .unwrap();
            out.extend(ids(&p));
            c = p.next_cursor;
        }
        out
    }));
    seen.push((
        "reels ranked cursor".into(),
        all_reels(&app, &viewer, FeedMode::Ranked, cur(&reels_ranked), 2).await,
    ));
    seen.push((
        "reels popular cursor".into(),
        all_reels(&app, &viewer, FeedMode::Popular, cur(&reels_popular), 2).await,
    ));
    for limit in [1, 2, 3, 50] {
        seen.push((
            format!("reels ranked fresh {limit}"),
            all_reels(&app, &viewer, FeedMode::Ranked, None, limit).await,
        ));
        seen.push((
            format!("reels popular fresh {limit}"),
            all_reels(&app, &viewer, FeedMode::Popular, None, limit).await,
        ));
        seen.push((
            format!("home ranked fresh {limit}"),
            all_pages(&app, &viewer, FeedMode::Ranked, limit).await,
        ));
        seen.push((
            format!("home chronological {limit}"),
            all_pages(&app, &viewer, FeedMode::Chronological, limit).await,
        ));
    }
    let leaks: Vec<String> = seen
        .iter()
        .flat_map(|(what, got)| {
            got.iter()
                .filter(|i| barred.contains(i))
                .map(move |i| format!("{what}: {i}"))
        })
        .collect();
    assert!(leaks.is_empty(), "restricted served: {leaks:?}");
    let fresh = all_pages(&app, &viewer, FeedMode::Chronological, 50).await;
    assert_eq!(fresh.len(), 4, "the author's other posts stay: {fresh:?}");
}

/// Without a store, or with a stored value outside the known set, the default is the mode that
/// profiles nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn defaults_fail_closed() {
    let _slot = db_slot().await;
    let Some(db) = sn_db::testing::test_db(concat!(module_path!(), ":", line!())).await else {
        return;
    };
    let pool = db.app.clone();
    let bare = app_with(db, pool, &feed_cfg(), &open_rules(), false).await;
    let adult = seed(&bare, "adult").await;
    let home = bare
        .feed
        .default_mode(&adult.current(), sn_core::Surface::Home)
        .await
        .unwrap();
    let reels = bare
        .feed
        .default_mode(&adult.current(), sn_core::Surface::Reels)
        .await
        .unwrap();
    assert_eq!(
        (home, reels),
        (FeedMode::Chronological, FeedMode::Popular),
        "no store"
    );
    let app = db_app!(feed_cfg(), open_rules());
    let odd = seed(&app, "odd").await;
    exec(
        &app,
        &format!(
            "UPDATE users SET feed_mode_default = 9, reels_mode_default = 9 WHERE id = {}",
            odd.id
        ),
    )
    .await;
    assert_eq!(
        get(&app, &odd, "/api/v1/feed/home").await.json["mode"],
        "chronological"
    );
    assert_eq!(
        get(&app, &odd, "/api/v1/feed/reels").await.json["mode"],
        "popular"
    );
}

/// A page whose candidates were all filtered since the snapshot is filled from the rest; a
/// cursor is handed out only while items remain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_is_filled_or_ends_the_feed() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    follow_row(&app, &viewer, &author).await;
    recount(&app).await;
    let mut posts = Vec::new();
    for i in 0..9 {
        posts.push(
            post_with(
                &app,
                &author,
                PostOpts {
                    ago: Duration::from_secs(60 * (9 - i)),
                    ..PostOpts::default()
                },
            )
            .await,
        );
    }
    posts.reverse();
    let first = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, None, 3)
        .await
        .unwrap();
    assert_eq!(
        ids(&first),
        posts[..3].iter().map(|p| p.id).collect::<Vec<_>>()
    );
    // Removed since the snapshot: the filters before hydration cannot know, hydration drops them.
    let removed: Vec<String> = posts[3..6].iter().map(|p| p.id.to_string()).collect();
    exec(
        &app,
        &format!(
            "UPDATE posts SET state = 2 WHERE id IN ({})",
            removed.join(", ")
        ),
    )
    .await;
    let second = app
        .feed
        .home(
            &viewer.current(),
            FeedMode::Ranked,
            first.next_cursor.as_deref(),
            3,
        )
        .await
        .unwrap();
    assert_eq!(
        ids(&second),
        posts[6..].iter().map(|p| p.id).collect::<Vec<_>>()
    );
    assert!(second.next_cursor.is_none(), "nothing remains");
}

/// An author unfollowed after a ranked snapshot is taken leaves its later pages, and nothing is
/// logged as followed that is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unfollowed_author_leaves_ranked_pages() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let kept = seed(&app, "kept").await;
    let gone = seed(&app, "gone").await;
    follow(&app, &viewer, &kept).await;
    follow(&app, &viewer, &gone).await;
    let mut gone_posts = HashSet::new();
    for _ in 0..4 {
        post(&app, &kept).await;
        gone_posts.insert(post(&app, &gone).await.id);
    }
    let first = app
        .feed
        .home(&viewer.current(), FeedMode::Ranked, None, 2)
        .await
        .unwrap();
    unfollow(&app, &viewer, &gone).await;
    let mut later = Vec::new();
    let mut c = first.next_cursor.clone();
    while let Some(x) = c {
        let p = app
            .feed
            .home(&viewer.current(), FeedMode::Ranked, Some(&x), 2)
            .await
            .unwrap();
        later.extend(ids(&p));
        c = p.next_cursor;
    }
    assert!(later.iter().all(|i| !gone_posts.contains(i)), "{later:?}");
    assert_eq!(
        later.len() + ids(&first).len()
            - ids(&first)
                .iter()
                .filter(|i| gone_posts.contains(i))
                .count(),
        4
    );
    app.events.flush_now().await;
    let rows: Vec<(i64, Vec<f32>)> =
        sqlx::query_as("SELECT post_id, features FROM feed_impressions")
            .fetch_all(&app.db.owner)
            .await
            .unwrap();
    for (post_id, f) in rows {
        if later.contains(&post_id) {
            assert_eq!(f[9], 1.0, "viewer_follows_author of {post_id}");
        }
    }
}

/// A timeline built while a followee was muted holds none of its posts; the unmute's
/// `HiddenLifted` drops the timeline, so the posts come back. A mute in turn takes them out
/// at once, through the hidden set.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unmute_brings_back_the_posts() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let muted = seed(&app, "muted").await;
    let kept = seed(&app, "kept").await;
    for a in [&muted, &kept] {
        follow(&app, &viewer, a).await;
    }
    let m = post(&app, &muted).await;
    let k = post(&app, &kept).await;
    let home = |mode| {
        let (app, viewer) = (&app, &viewer);
        async move {
            ids(&app
                .feed
                .home(&viewer.current(), mode, None, 20)
                .await
                .unwrap())
        }
    };
    let path = format!("/api/v1/me/mutes/{}", muted.id);
    assert_eq!(call(&app.router, &viewer, "PUT", &path).await.status, 204);
    // Built now, the timeline holds the kept author's post only.
    assert_eq!(home(FeedMode::Chronological).await, vec![k.id]);
    assert_eq!(
        call(&app.router, &viewer, "DELETE", &path).await.status,
        204
    );
    let ok = eventually(|| async { home(FeedMode::Chronological).await == vec![k.id, m.id] }).await;
    assert!(ok, "the unmuted author's post came back");
    assert_eq!(home(FeedMode::Ranked).await.len(), 2);
    assert_eq!(call(&app.router, &viewer, "PUT", &path).await.status, 204);
    assert_eq!(home(FeedMode::Chronological).await, vec![k.id]);
}

/// 50 not interested marks in a row, each followed by a page: the page leaves the marked post
/// out at once through the not interested set read on every page, and the timeline is not built
/// again for any of them, since a mark can only take posts away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn not_interested_marks_keep_the_timeline() {
    let _slot = db_slot().await;
    let app = db_app!(feed_cfg(), open_rules());
    let viewer = seed(&app, "viewer").await;
    let author = seed(&app, "author").await;
    follow(&app, &viewer, &author).await;
    let mut posts = Vec::new();
    for _ in 0..60 {
        posts.push(post(&app, &author).await);
    }
    let page = |app: &App| {
        let current = viewer.current();
        let feed = app.feed.clone();
        async move {
            ids(&feed
                .home(&current, FeedMode::Chronological, None, 50)
                .await
                .unwrap())
        }
    };
    assert_eq!(page(&app).await.len(), 50);
    let builds = metric(&app, "sn_feed_build_total{source=\"timeline\"}");
    let started = std::time::Instant::now();
    for p in posts.iter().rev().take(50) {
        // What sn-social's mark writes and publishes (its route is not mounted here).
        exec(
            &app,
            &format!(
                "INSERT INTO not_interested (user_id, post_id) VALUES ({}, {})",
                viewer.id, p.id
            ),
        )
        .await;
        app.bus.publish(sn_core::SocialEvent::HiddenChanged {
            user_id: viewer.id(),
        });
        assert!(!page(&app).await.contains(&p.id), "a marked post shown");
    }
    let took = started.elapsed();
    // Let the listener apply what the marks published.
    tokio::time::sleep(Duration::from_millis(300)).await;
    page(&app).await;
    let rebuilt = metric(&app, "sn_feed_build_total{source=\"timeline\"}") - builds;
    println!("50 marks with a page after each: {took:?}, timeline builds {rebuilt}");
    assert_eq!(rebuilt, 0, "a mark rebuilt the timeline");
}
