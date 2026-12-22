#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The slices through the assembled application, with images processed by the real
//! `snd media-worker` (DESIGN 4.9.5): sign up, upload, post, follow, home feed;
//! a video, a reel and a story processed by the real FFmpeg.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sn_api::App;
use sn_api::Built;
use sn_core::{Config, RateRule, SignupMode};
use sn_db::testing::TestDb;
use tokio::sync::Notify;
use tower::ServiceExt;

const ORIGIN: &str = "https://app.test";
/// How long the slice waits for a job to finish its work.
const SETTLE_LIMIT: Duration = Duration::from_secs(60);

/// One database at a time in this process, so a run stays far under the server's connections.
static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// True when the media worker of this process is `snd` itself. Edition 2024 makes
/// `std::env::set_var` unsafe and the workspace forbids unsafe code, so when the variable is
/// unset this runs the named test again in a child copy of the test binary whose environment
/// names `snd`, asserts that the child passed, and returns false so the caller returns at once.
fn worker_is_snd(test_name: &str) -> bool {
    if std::env::var_os("SN_MEDIA_WORKER_BIN").is_some() {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test_name, "--exact", "--nocapture", "--test-threads=1"])
        .env("SN_MEDIA_WORKER_BIN", env!("CARGO_BIN_EXE_snd"))
        .status()
        .unwrap();
    assert!(
        status.success(),
        "{test_name} failed with snd as the media worker: {status}"
    );
    false
}

fn scratch(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The example configuration as the slice runs it: the test node, rate rules raised, sign up
/// open, video off, the weak sandbox allowed (it names the worker binary on every platform).
fn config(root: &Path) -> Config {
    let mut cfg = Config::for_tests();
    cfg.http.public_origin = ORIGIN.to_owned();
    cfg.storage.root = root.to_path_buf();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.auth.signup_mode = SignupMode::Open;
    cfg.limits = cfg
        .limits
        .into_iter()
        .map(|r| RateRule {
            per_hour: 1_000_000,
            burst: 100_000,
            ..r
        })
        .collect();
    cfg
}

struct Env {
    db: TestDb,
    built: Built,
    root: PathBuf,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

impl Env {
    async fn new(label: &str) -> Option<Env> {
        Env::with(label, |_| {}).await
    }

    async fn with(label: &str, change: impl FnOnce(&mut Config)) -> Option<Env> {
        let slot = SLOT.acquire().await.unwrap();
        let db = sn_db::testing::test_db(&format!("sn-server/slice/{label}")).await?;
        let root = scratch(label);
        let mut cfg = config(&root);
        change(&mut cfg);
        let built = sn_api::build(cfg, db.app.clone()).await.unwrap();
        Some(Env {
            db,
            built,
            root,
            _slot: slot,
        })
    }

    fn app(&self) -> &App {
        &self.built.app
    }

    async fn finish(self) {
        let _ = self.built.shutdown.send(true);
        for task in self.built.background {
            task.await.unwrap();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }

    async fn scalar(&self, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.db.owner)
            .await
            .unwrap()
    }
}

struct Resp {
    status: u16,
    body: Value,
    sid: Option<String>,
}

/// One request as the browser on ORIGIN sends it, from a loopback peer.
async fn call(
    app: &App,
    method: &str,
    path: &str,
    sid: Option<&str>,
    headers: &[(&str, &str)],
    body: Body,
) -> Resp {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ORIGIN, ORIGIN);
    if let Some(sid) = sid {
        builder = builder.header(header::COOKIE, format!("sid={sid}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut req = builder.body(body).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let resp = app.clone().into_service().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let sid = resp
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .find_map(|c| {
            c.to_str()
                .unwrap()
                .strip_prefix("sid=")
                .map(|v| v.split(';').next().unwrap_or("").to_owned())
        });
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Resp { status, body, sid }
}

async fn call_json(app: &App, method: &str, path: &str, sid: &str, body: Value) -> Resp {
    call(
        app,
        method,
        path,
        Some(sid),
        &[("content-type", "application/json")],
        Body::from(body.to_string()),
    )
    .await
}

/// Signs up `username`; the session token.
async fn signup(app: &App, username: &str) -> String {
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let body = json!({
        "username": username,
        "password": "correct horse battery staple",
        "birth_month": "1990-05",
        "terms_version": 1,
        "invite_code": null,
        "identity": {
            "identity_key": b64(&[7u8; 32]),
            "escrow": b64(&[9u8; 48]),
            "escrow_salt": b64(&[5u8; 16]),
        },
    });
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        &[("content-type", "application/json")],
        Body::from(body.to_string()),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    resp.sid.unwrap()
}

/// Uploads the fixture photo as a post image and completes it; the media id. The image job is
/// queued and runs in the background.
async fn upload_photo(app: &App, sid: &str) -> String {
    upload(app, sid, "post_image", "images/landscape.jpg", "image/jpeg").await
}

/// Uploads `fixtures/{file}` for `purpose` and completes it; the media id.
async fn upload(app: &App, sid: &str, purpose: &str, file: &str, content_type: &str) -> String {
    let bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(file),
    )
    .unwrap();
    let created = call_json(
        app,
        "POST",
        "/api/v1/uploads",
        sid,
        json!({"purpose": purpose, "byte_size": bytes.len(), "content_type": content_type}),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let upload = created.body["upload_id"].as_str().unwrap().to_owned();
    let put = call(
        app,
        "PUT",
        &format!("/api/v1/uploads/{upload}"),
        Some(sid),
        &[
            ("upload-offset", "0"),
            ("content-type", "application/offset+octet-stream"),
        ],
        Body::from(bytes),
    )
    .await;
    assert_eq!(put.status, 204, "{}", put.body);
    let done = call_json(
        app,
        "POST",
        &format!("/api/v1/uploads/{upload}/complete"),
        sid,
        json!({}),
    )
    .await;
    assert_eq!(done.status, 202, "{}", done.body);
    done.body["media"]["id"].as_str().unwrap().to_owned()
}

async fn create_post(app: &App, sid: &str, media_id: &str) -> Resp {
    create(app, sid, "photo", media_id).await
}

async fn create(app: &App, sid: &str, kind: &str, media_id: &str) -> Resp {
    call_json(
        app,
        "POST",
        "/api/v1/posts",
        sid,
        json!({"kind": kind, "caption": "first light", "media_ids": [media_id]}),
    )
    .await
}

/// Polls `check` every 50 ms until it holds or `SETTLE_LIMIT` passes.
async fn until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let end = Instant::now() + SETTLE_LIMIT;
    while Instant::now() < end {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} within {SETTLE_LIMIT:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slice_signup_post_follow_feed() {
    if !worker_is_snd("slice_signup_post_follow_feed") {
        return;
    }
    let Some(env) = Env::new("slice").await else {
        return;
    };
    let app = env.app().clone();
    let ana = signup(&app, "ana").await;
    let bea = signup(&app, "bea").await;

    let media = upload_photo(&app, &ana).await;
    let post = create_post(&app, &ana, &media).await;
    assert_eq!(post.status, 201, "{}", post.body);
    let post_id = post.body["id"].as_str().unwrap().to_owned();

    let profile = call(
        &app,
        "GET",
        "/api/v1/users/by-username/ana",
        Some(&bea),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(profile.status, 200, "{}", profile.body);
    let ana_id = profile.body["user"]["id"].as_str().unwrap().to_owned();
    let follow = call_json(
        &app,
        "PUT",
        &format!("/api/v1/users/{ana_id}/follow"),
        &bea,
        json!({}),
    )
    .await;
    assert!(
        follow.status == 200 || follow.status == 204,
        "{}: {}",
        follow.status,
        follow.body
    );

    // The image job runs `snd media-worker`, the media settle and the post is published.
    let end = Instant::now() + SETTLE_LIMIT;
    let item = loop {
        let home = call(
            &app,
            "GET",
            "/api/v1/feed/home?mode=chronological",
            Some(&bea),
            &[],
            Body::empty(),
        )
        .await;
        assert_eq!(home.status, 200, "{}", home.body);
        if let Some(item) = home.body["items"]
            .as_array()
            .and_then(|items| items.iter().find(|p| p["id"] == post_id.as_str()))
        {
            break item.clone();
        }
        assert!(
            Instant::now() < end,
            "the post never reached the follower's feed: {}",
            home.body
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(item["author"]["username"], "ana", "{item}");
    assert_eq!(item["state"], "published", "{item}");
    let image = &item["media"][0];
    assert_eq!(image["state"], "ready", "{item}");
    assert!(image["width"].as_u64().is_some_and(|w| w > 0), "{item}");
    assert!(
        image["renditions"]
            .as_array()
            .is_some_and(|r| !r.is_empty()),
        "{item}"
    );
    // The worker wrote real derivatives: the stored files of the medium exist.
    let files = env
        .scalar(&format!(
            "SELECT count(*) FROM media_files WHERE media_id = {media}"
        ))
        .await;
    assert!(files > 0, "no derivative files for the medium");
    env.finish().await;
}

/// Holds the post transaction of the next create at `attached`, once.
fn hold_attached(reached: Arc<Notify>, release: Arc<Notify>) -> sn_social::Seam {
    let armed = Arc::new(AtomicBool::new(true));
    Arc::new(move |point| {
        let (reached, release, armed) = (reached.clone(), release.clone(), armed.clone());
        Box::pin(async move {
            if point == "attached" && armed.swap(false, Ordering::SeqCst) {
                reached.notify_one();
                release.notified().await;
            }
        })
    })
}

/// Whether a backend waits on a lock in the image job's statement that locks the medium.
/// Read through the application role's pool: pg_stat_activity shows a statement's text only to
/// its own role (or a superuser), and the job runs as that role.
async fn job_waits_on_the_medium(env: &Env) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM pg_stat_activity \
         WHERE datname = current_database() AND wait_event_type = 'Lock' \
           AND query LIKE 'SELECT owner_id FROM media_assets%'",
    )
    .fetch_one(&env.db.app)
    .await
    .unwrap()
        > 0
}

/// The state of medium `media` (0 uploaded, 1 processing, 2 ready, 3 failed).
async fn media_state(env: &Env, media: &str) -> i64 {
    env.scalar(&format!(
        "SELECT state::bigint FROM media_assets WHERE id = {media}"
    ))
    .await
}

/// The media finish processing while the post transaction that attaches them is open: the
/// create attaches a medium the image job is processing and holds its transaction open; the
/// job, done with the image, waits on the medium's row lock; once the post commits, the medium
/// settles and publishes the post. A run where the image was done before the create attached
/// it is not the race, so it is tried again, at most `ATTEMPTS` times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settle_race() {
    const ATTEMPTS: usize = 5;
    if !worker_is_snd("settle_race") {
        return;
    }
    let Some(env) = Env::new("settle-race").await else {
        return;
    };
    let app = env.app().clone();
    let ana = signup(&app, "ana").await;
    let mut raced = false;
    for attempt in 1..=ATTEMPTS {
        let (reached, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        env.built
            .state
            .social
            .set_seam(Some(hold_attached(reached.clone(), release.clone())));
        let media = upload_photo(&app, &ana).await;
        // Create once the job has moved the medium into processing: its start takes the row
        // lock for a moment, and a create that held the row first would make it wait there.
        let end = Instant::now() + SETTLE_LIMIT;
        while media_state(&env, &media).await == 0 {
            assert!(Instant::now() < end, "the image job never started");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let create = tokio::spawn({
            let (app, ana, media) = (app.clone(), ana.clone(), media.clone());
            async move { create_post(&app, &ana, &media).await }
        });
        reached.notified().await;
        let processing = media_state(&env, &media).await == 1;
        if processing {
            until("the image job waits on the medium", || {
                job_waits_on_the_medium(&env)
            })
            .await;
        }
        release.notify_one();
        let post = create.await.unwrap();
        assert_eq!(post.status, 201, "attempt {attempt}: {}", post.body);
        let post_id = post.body["id"].as_str().unwrap().to_owned();
        until("the post is published", || async {
            env.scalar(&format!(
                "SELECT count(*) FROM posts WHERE id = {post_id} AND state = 1"
            ))
            .await
                == 1
        })
        .await;
        assert_eq!(
            media_state(&env, &media).await,
            2,
            "attempt {attempt}: the medium is not ready"
        );
        if processing {
            assert_eq!(post.body["state"], "processing", "{}", post.body);
            raced = true;
            break;
        }
    }
    env.built.state.social.set_seam(None);
    assert!(
        raced,
        "the image was done before the create attached it in all {ATTEMPTS} attempts"
    );
    env.finish().await;
}

/// How long the video slice waits for FFmpeg's work on this machine.
const VIDEO_LIMIT: Duration = Duration::from_secs(300);

/// A GET as `sid`.
async fn read(app: &App, path: &str, sid: &str) -> Resp {
    call(app, "GET", path, Some(sid), &[], Body::empty()).await
}

fn has(page: &Value, id: &str) -> bool {
    page["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|p| p["id"] == id))
}

/// Video on, the real FFmpeg and `snd media-worker`: a video post and a reel are transcoded and
/// reach the follower's home and the reels feed, a story reaches the tray and never home.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slice_video_reel_story() {
    let Some((ffmpeg, ffprobe)) = sn_media::video::ffmpeg_or_skip("slice_video_reel_story") else {
        return;
    };
    if !worker_is_snd("slice_video_reel_story") {
        return;
    }
    let Some(env) = Env::with("video", |cfg| {
        cfg.media.video_enabled = true;
        cfg.media.ffmpeg = ffmpeg;
        cfg.media.ffprobe = ffprobe;
    })
    .await
    else {
        return;
    };
    assert!(
        env.built.state.media.video_available(),
        "video is not available with ffmpeg present"
    );
    let app = env.app().clone();
    let meta = call(&app, "GET", "/api/v1/meta", None, &[], Body::empty()).await;
    assert_eq!(meta.body["video_enabled"], true, "{}", meta.body);
    let ana = signup(&app, "ana").await;
    let bea = signup(&app, "bea").await;
    let profile = read(&app, "/api/v1/users/by-username/ana", &bea).await;
    let ana_id = profile.body["user"]["id"].as_str().unwrap().to_owned();
    let follow = call_json(
        &app,
        "PUT",
        &format!("/api/v1/users/{ana_id}/follow"),
        &bea,
        json!({}),
    )
    .await;
    assert_eq!(follow.status, 200, "{}", follow.body);

    let video = upload(
        &app,
        &ana,
        "post_video",
        "video/horizontal.mp4",
        "video/mp4",
    )
    .await;
    let reel = upload(
        &app,
        &ana,
        "reel_video",
        "video/vertical_audio.mp4",
        "video/mp4",
    )
    .await;
    let story = upload_photo(&app, &ana).await;
    let mut posts = Vec::new();
    for (kind, media) in [("video", &video), ("reel", &reel), ("story", &story)] {
        let r = create(&app, &ana, kind, media).await;
        assert_eq!(r.status, 201, "{kind}: {}", r.body);
        posts.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let (video_post, reel_post, story_post) = (&posts[0], &posts[1], &posts[2]);

    let end = Instant::now() + VIDEO_LIMIT;
    loop {
        let published = env
            .scalar("SELECT count(*) FROM posts WHERE state = 1")
            .await;
        if published == 3 {
            break;
        }
        let failed = env
            .scalar("SELECT count(*) FROM media_assets WHERE state = 3")
            .await;
        assert_eq!(failed, 0, "a medium failed processing");
        assert!(Instant::now() < end, "{published} of 3 posts published");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let home = read(&app, "/api/v1/feed/home?mode=chronological", &bea).await;
    assert!(has(&home.body, video_post), "{}", home.body);
    assert!(has(&home.body, reel_post), "{}", home.body);
    assert!(!has(&home.body, story_post), "{}", home.body);
    let item = home.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == video_post.as_str())
        .unwrap()
        .clone();
    assert_eq!(item["media"][0]["state"], "ready", "{item}");
    assert_eq!(item["media"][0]["kind"], "video", "{item}");
    for mode in ["ranked", "popular"] {
        let reels = read(&app, &format!("/api/v1/feed/reels?mode={mode}"), &bea).await;
        assert_eq!(reels.status, 200, "{}", reels.body);
        assert!(has(&reels.body, reel_post), "{mode}: {}", reels.body);
        assert!(!has(&reels.body, video_post), "{mode}: {}", reels.body);
    }
    let tray = read(&app, "/api/v1/stories/tray", &bea).await;
    assert_eq!(tray.body[0]["user"]["username"], "ana", "{}", tray.body);
    assert_eq!(tray.body[0]["story_count"], 1, "{}", tray.body);
    let stories = read(&app, &format!("/api/v1/users/{ana_id}/stories"), &bea).await;
    assert_eq!(stories.status, 200, "{}", stories.body);
    let files = env
        .scalar(&format!(
            "SELECT count(*) FROM media_files WHERE media_id IN ({video}, {reel})"
        ))
        .await;
    assert!(files > 2, "no renditions written for the videos");
    env.finish().await;
}

/// Gives `username` the role `role` (1 moderator, 2 admin), as `snd admin grant-role` does.
async fn grant(env: &Env, username: &str, role: i16) {
    sqlx::query("UPDATE users SET role = $2 WHERE username = $1")
        .bind(username)
        .bind(role)
        .execute(&env.db.owner)
        .await
        .unwrap();
}

async fn user_id(env: &Env, username: &str) -> String {
    env.scalar(&format!(
        "SELECT id FROM users WHERE username = '{username}'"
    ))
    .await
    .to_string()
}

/// A post is reported over HTTP, a moderator acts on it, and its author reads the
/// statement of reasons; the reporter is told; a notice sent signed out is decided, and its
/// status page, read by the token alone, gives the decision.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slice_report_to_statement() {
    if !worker_is_snd("slice_report_to_statement") {
        return;
    }
    let Some(env) = Env::new("report-statement").await else {
        return;
    };
    let app = env.app().clone();
    let ana = signup(&app, "ana").await;
    let bob = signup(&app, "bob").await;
    let mia = signup(&app, "mia").await;
    grant(&env, "mia", 1).await;

    let media = upload_photo(&app, &bob).await;
    let post = create_post(&app, &bob, &media).await;
    assert_eq!(post.status, 201, "{}", post.body);
    let post_id = post.body["id"].as_str().unwrap().to_owned();
    until("the post is published", || async {
        env.scalar(&format!(
            "SELECT state::bigint FROM posts WHERE id = {post_id}"
        ))
        .await
            == 1
    })
    .await;

    // Ana reports it; a user who is not staff cannot see the queue.
    let report = call_json(
        &app,
        "POST",
        "/api/v1/reports",
        &ana,
        json!({
            "target_type": "post", "target_id": post_id,
            "category": "terms_spam", "explanation": "An advertisement.",
        }),
    )
    .await;
    assert_eq!(report.status, 201, "{}", report.body);
    let report_id = report.body["id"].as_str().unwrap().to_owned();
    assert_eq!(read(&app, "/api/v1/mod/queue", &ana).await.status, 403);
    let queue = read(&app, "/api/v1/mod/queue", &mia).await;
    assert_eq!(queue.status, 200, "{}", queue.body);
    assert!(
        queue.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["report"]["id"] == report_id.as_str() || i["id"] == report_id.as_str()),
        "{}",
        queue.body
    );

    // Mia removes the post, citing the report. Bob reads why.
    assert_eq!(
        read(&app, "/api/v1/me/statements", &bob).await.body["items"],
        json!([])
    );
    let action = call_json(
        &app,
        "POST",
        "/api/v1/mod/actions",
        &mia,
        json!({
            "target_type": "post", "target_id": post_id, "action": "remove",
            "ground": "terms", "reference": "Terms of service 5.1",
            "facts": "The post is an advertisement.", "report_ids": [report_id],
        }),
    )
    .await;
    assert_eq!(action.status, 201, "{}", action.body);
    let statements = read(&app, "/api/v1/me/statements", &bob).await;
    assert_eq!(statements.status, 200, "{}", statements.body);
    let items = statements.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{}", statements.body);
    assert_eq!(items[0]["action"], "remove");
    assert_eq!(items[0]["reference"], "Terms of service 5.1");
    assert_eq!(items[0]["automated"], false);
    let statement_id = items[0]["id"].as_str().unwrap();
    let one = read(&app, &format!("/api/v1/me/statements/{statement_id}"), &bob).await;
    assert_eq!(one.status, 200, "{}", one.body);
    // Nobody else reads it.
    let other = read(&app, &format!("/api/v1/me/statements/{statement_id}"), &ana).await;
    assert_eq!(other.status, 404, "{}", other.body);
    // The post is gone for everyone; the moderation job tells the reporter.
    let gone = read(&app, &format!("/api/v1/posts/{post_id}"), &ana).await;
    assert_eq!(gone.status, 404, "{}", gone.body);
    until("the reporter is told", || async {
        read(&app, "/api/v1/notifications", &ana)
            .await
            .body
            .to_string()
            .contains("report_decision")
    })
    .await;

    // A notice, signed out, about another post of Bob's.
    let second = upload_photo(&app, &bob).await;
    let second = create_post(&app, &bob, &second).await;
    let second_id = second.body["id"].as_str().unwrap().to_owned();
    until("the second post is published", || async {
        env.scalar(&format!(
            "SELECT state::bigint FROM posts WHERE id = {second_id}"
        ))
        .await
            == 1
    })
    .await;
    let notice = call(
        &app,
        "POST",
        "/api/v1/notices",
        None,
        &[("content-type", "application/json")],
        Body::from(
            json!({
                "target_url": format!("{ORIGIN}/p/{second_id}"),
                "category": "terms_spam", "explanation": "More advertising.",
                "good_faith": true,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(notice.status, 201, "{}", notice.body);
    let notice_id = notice.body["id"].as_str().unwrap().to_owned();
    let token = notice.body["status_url"]
        .as_str()
        .and_then(|u| u.split_once('#'))
        .unwrap()
        .1
        .to_owned();
    let path = format!("/api/v1/notices/{notice_id}?token={token}");
    let open = call(&app, "GET", &path, None, &[], Body::empty()).await;
    assert_eq!(open.status, 200, "{}", open.body);
    let before = open.body.clone();
    let wrong = call(
        &app,
        "GET",
        &format!("/api/v1/notices/{notice_id}?token=wrong"),
        None,
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(wrong.status, 404, "{}", wrong.body);

    // The notice is in the queue; Mia dismisses it.
    let queue = read(&app, "/api/v1/mod/queue", &mia).await;
    assert!(
        queue.body.to_string().contains(&notice_id),
        "{}",
        queue.body
    );
    let dismiss = call_json(
        &app,
        "POST",
        "/api/v1/mod/actions",
        &mia,
        json!({
            "target_type": "post", "target_id": second_id, "action": "dismiss",
            "ground": "terms", "reference": "Terms of service 5.1",
            "facts": "The post follows the terms.", "report_ids": [notice_id],
        }),
    )
    .await;
    assert_eq!(dismiss.status, 201, "{}", dismiss.body);
    let decided = call(&app, "GET", &path, None, &[], Body::empty()).await;
    assert_eq!(decided.status, 200, "{}", decided.body);
    assert_ne!(decided.body, before, "the status page did not change");
    assert!(
        decided.body.to_string().contains("no action was taken"),
        "{}",
        decided.body
    );
    // The page answers state and decision only: no facts, no moderator, no reporter.
    let text = decided.body.to_string();
    assert!(!text.contains("The post follows the terms."), "{text}");
    env.finish().await;
}

const DAY_MS: i64 = 86_400_000;

fn b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// A fresh identity from the native sn-mls: (seed, public key).
fn identity() -> (Vec<u8>, Vec<u8>) {
    let v: Value = serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
    (
        unb64(v["seed"].as_str().unwrap()),
        unb64(v["public"].as_str().unwrap()),
    )
}

/// The escrow of `seed` under a new recovery key, as the client uploads it: (escrow, salt).
fn escrow(seed: &[u8]) -> (String, String) {
    let recovery = sn_mls::recovery_key_parse(&sn_mls::recovery_key_generate()).unwrap();
    let v: Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(seed, &recovery).unwrap()).unwrap();
    (
        v["escrow"].as_str().unwrap().to_owned(),
        v["escrow_salt"].as_str().unwrap().to_owned(),
    )
}

/// Signs `username` up with the identity `key`; the session and the user id.
async fn signup_with_identity(
    app: &App,
    username: &str,
    seed: &[u8],
    key: &[u8],
) -> (String, String) {
    let (escrow, salt) = escrow(seed);
    let body = json!({
        "username": username, "password": "correct horse battery staple",
        "birth_month": "1990-05", "terms_version": 1, "invite_code": null,
        "identity": {"identity_key": b64(key), "escrow": escrow, "escrow_salt": salt},
    });
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        &[("content-type", "application/json")],
        Body::from(body.to_string()),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    (
        resp.sid.unwrap(),
        resp.body["me"]["id"].as_str().unwrap_or("").to_owned(),
    )
}

/// A new session of `username`, as a device signing in has.
async fn sign_in(app: &App, username: &str) -> String {
    let resp = call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        &[("content-type", "application/json")],
        Body::from(
            json!({"username": username, "password": "correct horse battery staple"}).to_string(),
        ),
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    resp.sid.unwrap()
}

/// A device, as the client registers and certifies it from its own new session: (session,
/// device id, key pair, public key).
async fn certified_device(
    app: &App,
    username: &str,
    user: &str,
    seed: &[u8],
    seq: i64,
    name: &str,
) -> (String, String, Vec<u8>, Vec<u8>) {
    let session = sign_in(app, username).await;
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let public = sn_mls::signature_public_key(&pair).unwrap();
    let registered = call_json(
        app,
        "POST",
        "/api/v1/devices",
        &session,
        json!({"name": name, "signature_key": b64(&public)}),
    )
    .await;
    assert_eq!(registered.status, 201, "{}", registered.body);
    let device = registered.body["id"].as_str().unwrap().to_owned();
    let issued = now_ms();
    let expires = issued + 14 * DAY_MS;
    let certificate =
        sn_mls::sign_device_certificate(seed, user, &device, &public, issued, expires).unwrap();
    let certified = call_json(
        app,
        "PUT",
        &format!("/api/v1/devices/{device}/certificate"),
        &session,
        json!({
            "identity_seq": seq, "issued_at_ms": issued, "expires_at_ms": expires,
            "certificate": b64(&certificate),
        }),
    )
    .await;
    assert_eq!(certified.status, 200, "{}", certified.body);
    (session, device, pair, public)
}

/// With the native sn-mls crate as the client: two devices are registered and
/// certified, one is revoked, the identity is rotated, and the revoked device is refused; a
/// device uploads key packages and another user claims one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slice_devices_identity() {
    let Some(env) = Env::new("devices-identity").await else {
        return;
    };
    let app = env.app().clone();
    let (seed, key) = identity();
    let (ana_session, _) = signup_with_identity(&app, "ana", &seed, &key).await;
    let ana_id = user_id(&env, "ana").await;
    let (bea_session, _) = {
        let (s, k) = identity();
        signup_with_identity(&app, "bea", &s, &k).await
    };

    let (session_a, device_a, pair_a, public_a) =
        certified_device(&app, "ana", &ana_id, &seed, 1, "laptop").await;
    let (session_b, device_b, _pair_b, public_b) =
        certified_device(&app, "ana", &ana_id, &seed, 1, "phone").await;
    let devices = read(&app, "/api/v1/me/devices", &session_a).await;
    assert_eq!(devices.status, 200, "{}", devices.body);
    let states: Vec<&str> = devices.body["devices"]
        .as_array()
        .or_else(|| devices.body.as_array())
        .unwrap()
        .iter()
        .map(|d| d["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["active", "active"], "{}", devices.body);
    // Others read the directory: both devices, no name.
    let directory = read(
        &app,
        &format!("/api/v1/users/{ana_id}/devices"),
        &bea_session,
    )
    .await;
    assert_eq!(directory.status, 200, "{}", directory.body);
    assert_eq!(directory.body["devices"].as_array().unwrap().len(), 2);
    assert_eq!(directory.body["identity_seq"], 1);
    assert!(
        !directory.body.to_string().contains("laptop"),
        "{}",
        directory.body
    );

    // The phone is revoked from its own session: the identity is due for rotation, and the
    // session bound to the phone ends.
    let revoked = call(
        &app,
        "DELETE",
        &format!("/api/v1/me/devices/{device_b}"),
        Some(&session_b),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(revoked.status, 204, "{}", revoked.body);
    let after = read(
        &app,
        &format!("/api/v1/users/{ana_id}/devices"),
        &bea_session,
    )
    .await;
    assert_eq!(after.body["rotation_due"], true, "{}", after.body);
    assert_eq!(after.body["devices"].as_array().unwrap().len(), 1);
    assert_eq!(
        read(&app, "/api/v1/me/devices", &session_b).await.status,
        401
    );

    // The laptop rotates the identity with the old seed's signature and certifies itself again
    // under the new key, with its password as the step up.
    let (new_seed, new_key) = identity();
    let signature = sn_mls::sign_rotation(&seed, &ana_id, 2, &new_key).unwrap();
    let (new_escrow, new_salt) = escrow(&new_seed);
    let issued = now_ms();
    let expires = issued + 14 * DAY_MS;
    let renewed =
        sn_mls::sign_device_certificate(&new_seed, &ana_id, &device_a, &public_a, issued, expires)
            .unwrap();
    let rotated = call_json(
        &app,
        "POST",
        "/api/v1/me/identity/rotate",
        &session_a,
        json!({
            "new_identity": {"identity_key": b64(&new_key), "escrow": new_escrow, "escrow_salt": new_salt},
            "new_seq": 2,
            "rotation_signature": b64(&signature),
            "certificates": [{
                "device_id": device_a, "issued_at_ms": issued, "expires_at_ms": expires,
                "certificate": b64(&renewed),
            }],
            "password": "correct horse battery staple",
        }),
    )
    .await;
    assert_eq!(rotated.status, 204, "{}", rotated.body);
    let directory = read(
        &app,
        &format!("/api/v1/users/{ana_id}/devices"),
        &bea_session,
    )
    .await;
    assert_eq!(directory.body["identity_seq"], 2, "{}", directory.body);
    assert_eq!(directory.body["rotation_due"], false, "{}", directory.body);
    assert_eq!(directory.body["identity_key"], b64(&new_key));
    assert_eq!(directory.body["prev_identity_key"], b64(&key));

    // The revoked phone is refused whatever it tries: a certificate under the new key, a
    // package upload, and a place in the directory.
    let again = call_json(
        &app,
        "PUT",
        &format!("/api/v1/devices/{device_b}/certificate"),
        &session_b,
        json!({"identity_seq": 2, "issued_at_ms": issued, "expires_at_ms": expires,
               "certificate": b64(&sn_mls::sign_device_certificate(
                   &new_seed, &ana_id, &device_b, &public_b, issued, expires).unwrap())}),
    )
    .await;
    assert_eq!(again.status, 401, "{}", again.body);
    let on_laptop = call_json(
        &app,
        "PUT",
        &format!("/api/v1/devices/{device_b}/certificate"),
        &session_a,
        json!({"identity_seq": 2, "issued_at_ms": issued, "expires_at_ms": expires,
               "certificate": b64(&sn_mls::sign_device_certificate(
                   &new_seed, &ana_id, &device_b, &public_b, issued, expires).unwrap())}),
    )
    .await;
    assert_eq!(
        on_laptop.status, 404,
        "a revoked device was certified again: {}",
        on_laptop.body
    );

    // The laptop stocks key packages made by the native client; Bea claims one, for the laptop.
    let mut client = sn_mls::MlsClient::create(&pair_a, &ana_id, &device_a).unwrap();
    let packages: Vec<String> = serde_json::from_str(&client.new_key_packages(3).unwrap()).unwrap();
    let last: String =
        serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
    let uploaded = call_json(
        &app,
        "POST",
        &format!("/api/v1/devices/{device_a}/key-packages"),
        &session_a,
        json!({"key_packages": packages, "last_resort": last}),
    )
    .await;
    assert_eq!(uploaded.status, 204, "{}", uploaded.body);
    let count = read(
        &app,
        &format!("/api/v1/devices/{device_a}/key-packages/count"),
        &session_a,
    )
    .await;
    assert_eq!(count.status, 200, "{}", count.body);
    // Strangers cannot claim (it looks like a user that does not exist); followers of each other can.
    let denied = call_json(
        &app,
        "POST",
        &format!("/api/v1/users/{ana_id}/key-packages/claim"),
        &bea_session,
        json!({}),
    )
    .await;
    assert_eq!(denied.status, 404, "{}", denied.body);
    let bea_id = user_id(&env, "bea").await;
    for (who, whom) in [(&bea_session, &ana_id), (&ana_session, &bea_id)] {
        let r = call_json(
            &app,
            "PUT",
            &format!("/api/v1/users/{whom}/follow"),
            who,
            json!({}),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let claim = call_json(
        &app,
        "POST",
        &format!("/api/v1/users/{ana_id}/key-packages/claim"),
        &bea_session,
        json!({}),
    )
    .await;
    assert_eq!(claim.status, 200, "{}", claim.body);
    let text = claim.body.to_string();
    assert!(text.contains(&device_a), "{text}");
    assert!(!text.contains(&device_b), "{text}");
    env.finish().await;
}
