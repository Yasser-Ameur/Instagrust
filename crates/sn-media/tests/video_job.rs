#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The video job from a completed upload to a settled asset (DESIGN 4.9.2, 4.9.4, 4.11):
//! three rungs stored as blobs, playlists rewritten to blob URLs, the poster with its ThumbHash,
//! the deterministic failures, the timeout retried once, and the per user cap shared with images
//! (THREAT-MODEL T15, T16, T64). The tests that run FFmpeg need it on PATH and print a SKIPPED
//! line without it, unless SN_REQUIRE_FFMPEG=1; every test here needs the test database.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine;
use common::db::{Env, generous_limits};
use common::{media_config, scratch, video_fixture, worker_env_ready};
use serde_json::{Value, json};
use sn_core::Id;
use sn_jobs::NewJob;
use sn_store::{BlobName, BlobStore, Ext};

const VIDEO: &str = "media.process_video";
const IMAGE: &str = "media.process_image";

/// The media service with video on, or None (and the test returns) when FFmpeg is missing, the
/// worker environment is being set up in a child copy, or the database is not configured.
async fn video_env(test: &str) -> Option<Env> {
    sn_media::video::ffmpeg_or_skip(test)?;
    if !worker_env_ready(test) {
        return None;
    }
    Env::with(test, media_config(), generous_limits()).await
}

/// A clip made by FFmpeg's test source in a scratch folder: H.264 at 30 frames per second, AAC.
fn make_clip(label: &str, width: u32, height: u32, seconds: u32) -> Vec<u8> {
    let file = scratch(label).join("clip.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("testsrc2=s={width}x{height}:r=30:d={seconds}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=440:sample_rate=44100:duration={seconds}"
        ))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "64k",
            "-shortest",
        ])
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(file).unwrap()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(video_fixture(name)).unwrap()
}

async fn upload_video(env: &Env, user: Id, purpose: &str, content_type: &str, bytes: &[u8]) -> Id {
    let (status, body) = env.upload(user, purpose, content_type, bytes).await;
    assert_eq!(status, StatusCode::ACCEPTED, "complete: {body}");
    assert_eq!(body["media"]["kind"], "video");
    body["media"]["id"].as_str().unwrap().parse().unwrap()
}

async fn view(env: &Env, user: Id, media: Id) -> Value {
    let (status, _, view) = env
        .json(user, Method::GET, &format!("/media/{media}"), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    view
}

async fn settled(env: &Env, media: Id) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'media.settled' AND dedup_key = $1")
        .bind(format!("settled:{media}"))
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// The state, attempts and timeouts of the video job of `media`.
async fn video_job(env: &Env, media: Id) -> (i16, i32, i32) {
    sqlx::query_as("SELECT state, attempts, timeouts FROM jobs WHERE kind = $1 AND dedup_key = $2")
        .bind(VIDEO)
        .bind(format!("media:{media}"))
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// Every file row of an asset: name, blob, width, height, bitrate, size.
type FileRow = (String, BlobName, Option<i32>, Option<i32>, Option<i32>, i64);

async fn file_rows(env: &Env, media: Id) -> Vec<FileRow> {
    type Raw = (
        String,
        Vec<u8>,
        i16,
        Option<i32>,
        Option<i32>,
        Option<i32>,
        i64,
    );
    let rows: Vec<Raw> = sqlx::query_as(
        "SELECT name, blob_key, blob_ext, width, height, bitrate_kbps, byte_size \
             FROM media_files WHERE media_id = $1 ORDER BY name",
    )
    .bind(media.as_i64())
    .fetch_all(&env.db.app)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(n, k, e, w, h, b, s)| (n, common::db::name_of(&k, e), w, h, b, s))
        .collect()
}

/// The blob a media URL names, through the store's own path layout.
fn blob_of_url(url: &str) -> BlobName {
    let rel = url
        .strip_prefix("https://media.test/m/")
        .unwrap_or_else(|| panic!("{url} is not a blob URL"));
    let file = rel.rsplit('/').next().unwrap();
    let name = BlobName::parse(file).unwrap();
    assert_eq!(rel, name.rel_path(), "{url}");
    name
}

/// The work folders left under `work/`.
fn work_left(env: &Env) -> Vec<PathBuf> {
    let dir = env
        .store
        .work_dir(Id::from_i64(1))
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::read_dir(dir)
        .map(|d| d.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

/// The checks every ready video passes: states, settling, files and their counts, storage, the
/// staging file and work folder gone, and the invariant of DESIGN 4.6.
async fn assert_ready(env: &Env, user: Id, media: Id, rungs: &[&str]) -> Vec<FileRow> {
    assert_eq!(env.media_state(media).await, (2, None));
    assert_eq!(settled(env, media).await, 1);
    assert_eq!(video_job(env, media).await.0, 2, "the job completed");
    let rows = file_rows(env, media).await;
    let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert!(names.contains(&"poster"), "{names:?}");
    assert!(names.contains(&"hls/master.m3u8"), "{names:?}");
    for rung in rungs {
        let prefix = format!("hls/{rung}/");
        assert!(
            names.contains(&format!("{prefix}index.m3u8").as_str()),
            "{names:?}"
        );
        assert!(
            names
                .iter()
                .any(|n| n.starts_with(&prefix) && n.ends_with(".mp4")),
            "{rung} has its init: {names:?}"
        );
        assert!(
            names
                .iter()
                .any(|n| n.starts_with(&prefix) && n.ends_with(".m4s")),
            "{rung} has segments: {names:?}"
        );
    }
    let rung_dirs: std::collections::BTreeSet<&str> = names
        .iter()
        .filter_map(|n| n.strip_prefix("hls/")?.split_once('/').map(|(r, _)| r))
        .collect();
    assert_eq!(
        rung_dirs,
        rungs.iter().copied().collect(),
        "only the ladder's rungs"
    );
    let mut total = 0;
    for (name, blob, ..) in &rows {
        let expected = match name.rsplit('.').next() {
            Some("m3u8") => Ext::M3u8,
            Some("m4s") => Ext::M4s,
            Some("mp4") => Ext::Mp4,
            _ => Ext::Jpg,
        };
        assert_eq!(blob.ext, expected, "{name}");
        assert!(env.blob_path(*blob).is_file(), "{name}");
        total += std::fs::metadata(env.blob_path(*blob)).unwrap().len() as i64;
    }
    let (byte_size, staging): (i64, Option<String>) =
        sqlx::query_as("SELECT byte_size, staging_file FROM media_assets WHERE id = $1")
            .bind(media.as_i64())
            .fetch_one(&env.db.app)
            .await
            .unwrap();
    assert_eq!(byte_size, total);
    assert_eq!(staging, None);
    let stored: i64 = sqlx::query_scalar("SELECT total_bytes FROM user_storage WHERE user_id = $1")
        .bind(user.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap();
    assert!(stored >= total);
    let parts: Vec<_> = std::fs::read_dir(env.store.staging_path("x").parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(parts.is_empty(), "staging is empty: {parts:?}");
    assert!(
        work_left(env).is_empty(),
        "work is empty: {:?}",
        work_left(env)
    );
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
    rows
}

#[tokio::test(flavor = "multi_thread")]
async fn video_to_ready_with_three_rungs() {
    let Some(env) = video_env("video_to_ready_with_three_rungs").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("three", 720, 1280, 4),
    )
    .await;
    assert_eq!(env.media_state(media).await, (0, None));
    let (_, outcome) = env.drive(VIDEO).await.expect("a video job was queued");
    assert_eq!(outcome, Ok(()));
    let rows = assert_ready(&env, user, media, &["720", "480", "360"]).await;
    for (rung, w, h, kbps) in [
        ("720", 720, 1280, 1696),
        ("480", 480, 854, 864),
        ("360", 360, 640, 498),
    ] {
        let row = rows
            .iter()
            .find(|r| r.0 == format!("hls/{rung}/index.m3u8"))
            .unwrap();
        assert_eq!(
            (row.2, row.3, row.4),
            (Some(w), Some(h), Some(kbps)),
            "{rung}"
        );
    }
    let view = view(&env, user, media).await;
    assert_eq!(view["kind"], "video");
    assert_eq!(view["state"], "ready");
    assert_eq!(
        (view["width"].clone(), view["height"].clone()),
        (json!(720), json!(1280))
    );
    let duration = view["duration_ms"].as_u64().unwrap();
    assert!((3_900..=4_100).contains(&duration), "{duration}");
    assert_eq!(view["renditions"], json!([]));
    let master = blob_of_url(view["hls"].as_str().unwrap());
    assert_eq!(master.ext, Ext::M3u8);
    assert_eq!(
        rows.iter().find(|r| r.0 == "hls/master.m3u8").unwrap().1,
        master
    );
    assert!(view["poster"]["url"].as_str().is_some());
    assert_eq!(
        env.metrics
            .render()
            .matches("sn_media_worker_exit_total{code=\"ok\"}")
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn playlist_rewritten_to_blob_urls() {
    let Some(env) = video_env("playlist_rewritten_to_blob_urls").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &fixture("vertical_audio.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    let rows = assert_ready(&env, user, media, &["360"]).await;
    let by_blob = |name: BlobName| rows.iter().find(|r| r.1 == name).map(|r| r.0.clone());
    let read =
        |name: BlobName| String::from_utf8(std::fs::read(env.blob_path(name)).unwrap()).unwrap();

    let master_url = view(&env, user, media).await["hls"]
        .as_str()
        .unwrap()
        .to_owned();
    let master = read(blob_of_url(&master_url));
    let uris: Vec<&str> = master
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect();
    assert_eq!(uris.len(), 1, "{master}");
    let rung = blob_of_url(uris[0]);
    assert_eq!(by_blob(rung).as_deref(), Some("hls/360/index.m3u8"));
    assert!(master.contains("#EXT-X-STREAM-INF:"), "{master}");

    let playlist = read(rung);
    let mut seen = Vec::new();
    for line in playlist.lines() {
        let uri = if let Some(rest) = line.strip_prefix("#EXT-X-MAP:URI=\"") {
            rest.strip_suffix('"').unwrap()
        } else if line.starts_with('#') {
            continue;
        } else {
            line
        };
        let blob = blob_of_url(uri);
        let name = by_blob(blob).unwrap_or_else(|| panic!("{uri} is no file of the asset"));
        assert!(name.starts_with("hls/360/"), "{name}");
        assert!(env.blob_path(blob).is_file());
        seen.push(name);
    }
    assert!(seen[0].ends_with(".mp4"), "the init comes first: {seen:?}");
    assert!(seen.len() >= 2, "{playlist}");
    assert!(playlist.ends_with("#EXT-X-ENDLIST\n"), "{playlist}");
    assert!(!playlist.contains("seg_0000") || playlist.contains("https://media.test/m/"));
    for line in playlist.lines().chain(master.lines()) {
        assert!(
            line.starts_with('#') || line.starts_with("https://media.test/m/"),
            "a relative URI is left: {line}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn poster_has_thumbhash() {
    let Some(env) = video_env("poster_has_thumbhash").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &fixture("vertical_audio.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    let rows = assert_ready(&env, user, media, &["360"]).await;
    let view = view(&env, user, media).await;
    let hash = base64::engine::general_purpose::STANDARD
        .decode(view["thumbhash"].as_str().expect("a thumbhash"))
        .unwrap();
    assert!(!hash.is_empty() && hash.len() <= 32, "{} bytes", hash.len());
    let ratio = thumbhash::thumb_hash_to_approximate_aspect_ratio(&hash).unwrap();
    assert!((ratio - 360.0 / 640.0).abs() < 0.1, "aspect {ratio}");
    let poster = &view["poster"];
    let blob = blob_of_url(poster["url"].as_str().unwrap());
    assert_eq!(blob.ext, Ext::Jpg);
    let row = rows.iter().find(|r| r.0 == "poster").unwrap();
    assert_eq!(row.1, blob);
    assert_eq!(
        (row.2, row.3),
        (Some(360), Some(640)),
        "the poster's own size, square pixels"
    );
    assert_eq!(
        (poster["width"].clone(), poster["height"].clone()),
        (json!(360), json!(640))
    );
    let bytes = std::fs::read(env.blob_path(blob)).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xD8], "a JPEG");
}

#[tokio::test(flavor = "multi_thread")]
async fn too_long_fails_media() {
    let Some(env) = video_env("too_long_fails_media").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(&env, user, "post_video", "video/webm", &{
        // The fixture is 61 s, accepted and cut since the limit allows 1 s more; its header
        // made to claim 75 s is too long.
        let mut bytes = fixture("too_long.mkv");
        claim_duration(&mut bytes, true, 75.0, false);
        bytes
    })
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(
        env.media_state(media).await,
        (3, Some("too_long".to_owned()))
    );
    assert_eq!(
        video_job(&env, media).await,
        (2, 1, 0),
        "one attempt, no retry"
    );
    assert_eq!(settled(&env, media).await, 1);
    assert!(file_rows(&env, media).await.is_empty());
    assert_eq!(view(&env, user, media).await["failure"], "too_long");
    assert!(work_left(&env).is_empty());
    env.check_invariant(true).await;
    env.check_storage().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_container_fails_media() {
    let Some(env) = video_env("bad_container_fails_media").await else {
        return;
    };
    let user = env.user().await;
    // AVI is outside the container list; an HLS playlist naming an http:// segment and a concat
    // script naming /etc/passwd are refused by FFmpeg's demuxer whitelist before anything they
    // name is opened (THREAT-MODEL T16), whatever the upload claimed to be.
    let mut cases = Vec::new();
    for name in ["bad_container.avi", "remote.m3u8", "concat.ffconcat"] {
        let media = upload_video(&env, user, "post_video", "video/mp4", &fixture(name)).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{name}");
        cases.push((name, media));
    }
    for (name, media) in cases {
        let (state, failure) = env.media_state(media).await;
        assert_eq!(state, 3, "{name}");
        assert!(
            matches!(failure.as_deref(), Some("bad_container" | "corrupt")),
            "{name}: {failure:?}"
        );
        if name == "bad_container.avi" {
            assert_eq!(failure.as_deref(), Some("bad_container"));
        }
        assert_eq!(video_job(&env, media).await, (2, 1, 0), "{name}");
        assert_eq!(settled(&env, media).await, 1, "{name}");
        assert!(file_rows(&env, media).await.is_empty(), "{name}");
    }
    env.check_invariant(true).await;
    env.check_storage().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn not_vertical_reel_fails_media() {
    let Some(env) = video_env("not_vertical_reel_fails_media").await else {
        return;
    };
    let user = env.user().await;
    let reel = upload_video(
        &env,
        user,
        "reel_video",
        "video/mp4",
        &fixture("horizontal.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(
        env.media_state(reel).await,
        (3, Some("not_vertical".to_owned()))
    );
    assert_eq!(settled(&env, reel).await, 1);
    // The same file is a fine post video, and a source turned upright by its rotation is a fine reel.
    let post = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &fixture("horizontal.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(env.media_state(post).await, (2, None));
    let turned = upload_video(
        &env,
        user,
        "reel_video",
        "video/mp4",
        &fixture("rotated.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(env.media_state(turned).await, (2, None));
    let v = view(&env, user, turned).await;
    assert_eq!(
        (v["width"].clone(), v["height"].clone()),
        (json!(360), json!(640))
    );
    env.check_invariant(true).await;
    env.check_storage().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn timeout_retried_once() {
    let Some(env) = video_env("timeout_retried_once").await else {
        return;
    };
    let user = env.user().await;
    env.media.set_video_timeout(Some(Duration::from_millis(1)));
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &fixture("vertical_audio.mp4"),
    )
    .await;
    let (_, outcome) = env.drive(VIDEO).await.unwrap();
    assert!(
        outcome
            .as_ref()
            .unwrap_err()
            .starts_with("RetryOnce(\"timeout"),
        "{outcome:?}"
    );
    assert_eq!(env.media_state(media).await, (0, None), "back to uploaded");
    assert_eq!(video_job(&env, media).await, (0, 1, 1));
    assert_eq!(settled(&env, media).await, 0);
    // The retry waits the video kind's 30 s floor, not the timeout's own zero delay.
    assert!(env.drive(VIDEO).await.is_none(), "not ready before 30 s");
    let wait: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM run_at - now())::float8 FROM jobs WHERE kind = $1 AND state = 0",
    )
    .bind(VIDEO)
    .fetch_one(&env.db.app)
    .await
    .unwrap();
    assert!((28.0..=30.5).contains(&wait), "{wait}");
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = $1 AND state = 0")
        .bind(VIDEO)
        .execute(&env.db.app)
        .await
        .unwrap();
    let (_, outcome) = env.drive(VIDEO).await.expect("retried after the floor");
    assert!(outcome.unwrap_err().starts_with("RetryOnce(\"timeout"));
    assert_eq!(
        video_job(&env, media).await.0,
        3,
        "dead after the second timeout"
    );
    assert_eq!(
        env.media_state(media).await,
        (3, Some("timeout".to_owned()))
    );
    assert_eq!(settled(&env, media).await, 1);
    assert!(env.drive(VIDEO).await.is_none(), "no third attempt");
    assert!(file_rows(&env, media).await.is_empty());
    assert!(work_left(&env).is_empty());

    // Without the forced timeout the same upload goes through in one attempt.
    env.media.set_video_timeout(None);
    let fine = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &fixture("vertical_audio.mp4"),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(env.media_state(fine).await, (2, None));
    env.check_invariant(true).await;
    env.check_storage().await;
    env.assert_no_open_transaction().await;
}

/// One user runs at most one video job and two media jobs of any kind at once; a running image
/// counts against both, while another user's job still runs (DESIGN 4.9.2, THREAT-MODEL T64). No
/// FFmpeg needed: the jobs are claimed, never run.
#[tokio::test(flavor = "multi_thread")]
async fn per_user_running_cap_all_media() {
    let Some(env) = Env::new("per_user_running_cap_all_media").await else {
        return;
    };
    let (busy, other) = (env.user().await, env.user().await);
    let video = env.handler(VIDEO);
    let image = env.handler(IMAGE);
    assert_eq!(video.per_owner(), 1);
    assert_eq!(image.per_owner(), 2);
    assert_eq!(video.lease(), Duration::from_secs(20 * 60));
    assert_eq!(video.concurrency(), 2);
    enqueue_all(
        &env,
        &[
            (IMAGE, busy),
            (VIDEO, busy),
            (IMAGE, busy),
            (VIDEO, busy),
            (VIDEO, other),
        ],
    )
    .await;
    let claim = |kind: &'static str, max: i64| claim_of(&env, kind, max);
    let first = claim(IMAGE, 1).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].owner_id, Some(busy));
    // The running image counts: none of the user's videos may start, the other user's may.
    let owners: Vec<Option<Id>> = claim(VIDEO, 10).await.iter().map(|j| j.owner_id).collect();
    assert_eq!(owners, [Some(other)]);
    let second = claim(IMAGE, 10).await;
    assert_eq!(second.len(), 1, "images keep a cap of two");
    assert!(claim(IMAGE, 10).await.is_empty());
    assert!(claim(VIDEO, 10).await.is_empty());
    env.queue.complete(&first[0]).await.unwrap();
    assert!(
        claim(VIDEO, 10).await.is_empty(),
        "one media job still runs"
    );
    env.queue.complete(&second[0]).await.unwrap();
    let started = claim(VIDEO, 10).await;
    assert_eq!(started.len(), 1);
    assert!(claim(VIDEO, 10).await.is_empty(), "one video at a time");
}

/// At the shipped two video workers, one user with several videos queued first holds one
/// worker, and another user's video queued after them takes the other.
#[tokio::test(flavor = "multi_thread")]
async fn one_user_cannot_hold_every_video_worker() {
    let Some(env) = Env::new("one_user_cannot_hold_every_video_worker").await else {
        return;
    };
    let (heavy, light) = (env.user().await, env.user().await);
    enqueue_all(
        &env,
        &[
            (VIDEO, heavy),
            (VIDEO, heavy),
            (VIDEO, heavy),
            (VIDEO, light),
        ],
    )
    .await;
    let workers = i64::try_from(env.handler(VIDEO).concurrency()).unwrap();
    assert_eq!(workers, 2);
    let mut owners: Vec<Option<Id>> = claim_of(&env, VIDEO, workers)
        .await
        .iter()
        .map(|j| j.owner_id)
        .collect();
    owners.sort();
    let mut expected = vec![Some(heavy), Some(light)];
    expected.sort();
    assert_eq!(owners, expected);
}

/// A user's failed video waits at least 30 s, so another user's video queued after the failure
/// starts first: 15 s later, the other user's video is the only one ready.
#[tokio::test(flavor = "multi_thread")]
async fn retried_video_waits_behind_another_user() {
    let Some(env) = Env::new("retried_video_waits_behind_another_user").await else {
        return;
    };
    let (first, second) = (env.user().await, env.user().await);
    enqueue_all(&env, &[(VIDEO, first)]).await;
    let handler = env.handler(VIDEO);
    let failed = claim_of(&env, VIDEO, 1).await.remove(0);
    let err = sn_jobs::JobError::Retryable("internal: busy".to_owned());
    env.queue.fail(&failed, &err, &*handler).await.unwrap();
    let mut conn = env.db.app.acquire().await.unwrap();
    env.queue
        .enqueue(
            &mut conn,
            NewJob {
                kind: VIDEO,
                dedup_key: "media:second".to_owned(),
                payload: json!({ "media_id": "900100" }),
                delay: Duration::ZERO,
                owner_id: Some(second),
                max_attempts: 8,
            },
        )
        .await
        .unwrap();
    drop(conn);
    // 15 s pass: the backoff alone (at most 10 s for a first retry) would make both ready.
    sqlx::query("UPDATE jobs SET run_at = run_at - interval '15 seconds' WHERE kind = $1")
        .bind(VIDEO)
        .execute(&env.db.owner)
        .await
        .unwrap();
    let owners: Vec<Option<Id>> = claim_of(&env, VIDEO, 2)
        .await
        .iter()
        .map(|j| j.owner_id)
        .collect();
    assert_eq!(owners, vec![Some(second)]);
}

/// Every variant of the master carries the CODECS of its own init segment, as ffprobe reads that
/// init with the rung's first segment: the H.264 profile and level, and AAC LC as `mp4a.40.2`.
#[tokio::test(flavor = "multi_thread")]
async fn master_codecs_match_each_init() {
    let Some(env) = video_env("master_codecs_match_each_init").await else {
        return;
    };
    let user = env.user().await;
    let clip = make_clip("codecs", 720, 1280, 4);
    let media = upload_video(&env, user, "post_video", "video/mp4", &clip).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_ready(&env, user, media, &["720", "480", "360"]).await;
    let read =
        |name: BlobName| String::from_utf8(std::fs::read(env.blob_path(name)).unwrap()).unwrap();
    let master_url = view(&env, user, media).await["hls"]
        .as_str()
        .unwrap()
        .to_owned();
    let master = read(blob_of_url(&master_url));
    // The variants' order is pinned: 480 first, as Safari plays the first variant listed.
    let order: Vec<&str> = master
        .lines()
        .filter_map(|l| l.split_once("RESOLUTION=")?.1.split(',').next())
        .collect();
    assert_eq!(order, ["480x854", "720x1280", "360x640"], "{master}");
    let mut lines = master.lines();
    let mut variants = 0;
    while let Some(line) = lines.next() {
        let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        variants += 1;
        let codecs = attributes
            .split_once("CODECS=\"")
            .unwrap_or_else(|| panic!("no CODECS: {line}"))
            .1
            .split('"')
            .next()
            .unwrap();
        let playlist = read(blob_of_url(lines.next().unwrap()));
        let init_url = playlist
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\""))
            .unwrap()
            .trim_end_matches('"');
        // ffprobe names the profile and level only once it sees a frame, so it reads the init
        // followed by the rung's first segment, which together are a playable fragmented MP4.
        let first_segment = playlist
            .lines()
            .find(|l| !l.starts_with('#') && !l.is_empty())
            .unwrap();
        let mut joined = std::fs::read(env.blob_path(blob_of_url(init_url))).unwrap();
        joined.extend(std::fs::read(env.blob_path(blob_of_url(first_segment))).unwrap());
        let init = scratch(&format!("codecs-{variants}")).join("init_and_first.mp4");
        std::fs::write(&init, joined).unwrap();
        let probe = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,profile,level",
                "-of",
                "json",
            ])
            .arg(&init)
            .output()
            .unwrap();
        let streams: Value = serde_json::from_slice(&probe.stdout).unwrap();
        let mut expected = Vec::new();
        for s in streams["streams"].as_array().unwrap() {
            match s["codec_name"].as_str().unwrap() {
                "h264" => {
                    let profile = match s["profile"].as_str().unwrap() {
                        "High" => "64",
                        "Main" => "4d",
                        "Baseline" | "Constrained Baseline" => "42",
                        other => panic!("profile {other}"),
                    };
                    let level = s["level"].as_i64().unwrap();
                    expected.push((format!("avc1.{profile}"), format!("{level:02x}")));
                }
                "aac" => {
                    assert_eq!(s["profile"].as_str(), Some("LC"));
                    expected.push(("mp4a.40.2".to_owned(), String::new()));
                }
                other => panic!("codec {other}"),
            }
        }
        let named: Vec<&str> = codecs.split(',').collect();
        assert_eq!(named.len(), expected.len(), "{codecs} for {init_url}");
        for (name, (start, end)) in named.iter().zip(&expected) {
            assert!(name.starts_with(start.as_str()), "{codecs}: {start}");
            assert!(name.ends_with(end.as_str()), "{codecs}: level {end}");
        }
    }
    assert_eq!(variants, 3, "{master}");
}

/// Enqueues one job of each (kind, user), in order, each for a media id that does not exist.
async fn enqueue_all(env: &Env, jobs: &[(&'static str, Id)]) {
    let mut conn = env.db.app.acquire().await.unwrap();
    for (n, (kind, owner)) in jobs.iter().enumerate() {
        env.queue
            .enqueue(
                &mut conn,
                NewJob {
                    kind,
                    dedup_key: format!("media:{n}"),
                    payload: json!({ "media_id": (900_000 + n).to_string() }),
                    delay: Duration::ZERO,
                    owner_id: Some(*owner),
                    max_attempts: 8,
                },
            )
            .await
            .unwrap();
    }
}

/// Claims up to `max` jobs of `kind` as the runner does, with the handler's own per user cap.
async fn claim_of(env: &Env, kind: &'static str, max: i64) -> Vec<sn_jobs::ClaimedJob> {
    let handler = env.handler(kind);
    env.queue
        .claim(&[handler.kind()], handler.lease(), max, handler.per_owner())
        .await
        .unwrap()
}

/// `export_files` for a video: its poster, then the init and the segments of its largest rung in
/// playlist order, under `media/<id>/`, so `init.mp4` followed by the segments is one playable
/// MP4 file.
#[tokio::test(flavor = "multi_thread")]
async fn export_files_lists_largest_video_rendition() {
    let Some(env) = video_env("export_files_lists_largest_video_rendition").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("export", 480, 854, 3),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    let rows = assert_ready(&env, user, media, &["480", "360"]).await;
    let blob = |name: &str| rows.iter().find(|r| r.0 == name).unwrap().1;
    let mut expected = vec![(format!("media/{media}/poster.jpg"), blob("poster"))];
    let init = rows
        .iter()
        .find(|r| r.0.starts_with("hls/480/") && r.0.ends_with(".mp4"))
        .unwrap();
    expected.push((format!("media/{media}/init.mp4"), init.1));
    for row in rows.iter().filter(|r| r.0.starts_with("hls/480/seg_")) {
        let leaf = row.0.rsplit('/').next().unwrap();
        expected.push((format!("media/{media}/{leaf}"), row.1));
    }
    assert!(expected.len() >= 3);
    assert_eq!(env.media.export_files(user).await.unwrap(), expected);
}

/// Runs FFmpeg with `args` in a scratch folder and returns the bytes it wrote to `out` (a name in
/// that folder), or to its standard output when `out` is `pipe:1`, which leaves a WebM or
/// Matroska without a duration, as a browser's recorder does.
fn ffmpeg_make(label: &str, args: &[&str], out: &str) -> Vec<u8> {
    let dir = scratch(label);
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.current_dir(&dir)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(out);
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    if out == "pipe:1" {
        output.stdout
    } else {
        std::fs::read(dir.join(out)).unwrap()
    }
}

/// A small H.264 and AAC clip of `seconds` in `container` (`mp4` or `matroska`).
fn small_clip(label: &str, container: &str, width: u32, height: u32, seconds: u32) -> Vec<u8> {
    let video = format!("testsrc2=s={width}x{height}:r=30:d={seconds}");
    let audio = format!("sine=frequency=440:sample_rate=44100:duration={seconds}");
    ffmpeg_make(
        label,
        &[
            "-f",
            "lavfi",
            "-i",
            &video,
            "-f",
            "lavfi",
            "-i",
            &audio,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "35",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "48k",
            "-shortest",
            "-f",
            container,
        ],
        if container == "mp4" {
            "clip.mp4"
        } else {
            "clip.mkv"
        },
    )
}

/// The duration a header claims, rewritten in place: Matroska's `Duration` element (milliseconds
/// as a float, at the default timestamp scale), or MP4's `mvhd`, `tkhd` and `mdhd` durations,
/// and its edit list's too when `edit_list`. The media stays as long as it was.
fn claim_duration(bytes: &mut [u8], matroska: bool, seconds: f64, edit_list: bool) {
    let find = |b: &[u8], tag: &[u8], from: usize| {
        b.get(from..)?
            .windows(tag.len())
            .position(|w| w == tag)
            .map(|i| i + from)
    };
    let u32_at = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    if matroska {
        let at = find(bytes, &[0x44, 0x89, 0x88], 0).unwrap();
        assert!(at < 4096, "Duration at {at}");
        bytes[at + 3..at + 11].copy_from_slice(&(seconds * 1000.0).to_be_bytes());
        return;
    }
    let mut movie_scale = 1000;
    let tags: &[&[u8; 4]] = if edit_list {
        &[b"mvhd", b"tkhd", b"mdhd", b"elst"]
    } else {
        &[b"mvhd", b"tkhd", b"mdhd"]
    };
    for tag in tags {
        let mut from = 0;
        while let Some(at) = find(bytes, *tag, from) {
            from = at + 4;
            assert_eq!(bytes[at + 4], 0, "version 0 boxes");
            let (scale, field) = match *tag {
                b"mvhd" | b"mdhd" => (u32_at(bytes, at + 16), at + 20),
                b"tkhd" => (movie_scale, at + 24),
                _ => (movie_scale, at + 12),
            };
            if *tag == b"mvhd" {
                movie_scale = scale;
            }
            let ticks = (seconds * f64::from(scale)) as u32;
            bytes[field..field + 4].copy_from_slice(&ticks.to_be_bytes());
        }
    }
}

/// The asset's stored duration.
async fn stored_duration(env: &Env, media: Id) -> Option<i32> {
    sqlx::query_scalar("SELECT duration_ms FROM media_assets WHERE id = $1")
        .bind(media.as_i64())
        .fetch_one(&env.db.app)
        .await
        .unwrap()
}

/// What is decoded counts, not what a header says: a 300 s clip whose Matroska or MP4 header
/// claims 10 s ends ready, cut at 60 s, with the duration the playlists play. An MP4 whose edit
/// list claims 10 s as well plays those 10 s, and that is what is stored.
#[tokio::test(flavor = "multi_thread")]
async fn header_lie_cut_at_sixty_seconds() {
    let Some(env) = video_env("header_lie_cut_at_sixty_seconds").await else {
        return;
    };
    let user = env.user().await;
    for (container, content_type, edit_list, plays) in [
        ("matroska", "video/webm", false, 60_000),
        ("mp4", "video/mp4", false, 60_000),
        ("mp4", "video/mp4", true, 10_000),
    ] {
        let case = format!("{container} edit list {edit_list}");
        let mut bytes = small_clip(&format!("lie-{container}"), container, 160, 288, 300);
        claim_duration(&mut bytes, container == "matroska", 10.0, edit_list);
        let media = upload_video(&env, user, "post_video", content_type, &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{case}");
        assert_ready(&env, user, media, &["src"]).await;
        let stored = stored_duration(&env, media).await.unwrap();
        assert!(
            (plays - 1_000..=plays + 500).contains(&stored),
            "{case}: {stored}"
        );
        assert_eq!(video_job(&env, media).await, (2, 1, 0), "{case}");
    }
}

/// A header up to 61,000 ms passes and the output is cut at 60 s; 61,001 ms is too long.
#[tokio::test(flavor = "multi_thread")]
async fn duration_limit_edges() {
    let Some(env) = video_env("duration_limit_edges").await else {
        return;
    };
    let user = env.user().await;
    let clip = small_clip("edges", "matroska", 160, 288, 62);
    let mut at_limit = clip.clone();
    claim_duration(&mut at_limit, true, 61.0, false);
    let ready = upload_video(&env, user, "post_video", "video/webm", &at_limit).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_ready(&env, user, ready, &["src"]).await;
    let stored = stored_duration(&env, ready).await.unwrap();
    assert!((59_000..=60_500).contains(&stored), "{stored}");
    let mut over = clip;
    claim_duration(&mut over, true, 61.001, false);
    let long = upload_video(&env, user, "post_video", "video/webm", &over).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(
        env.media_state(long).await,
        (3, Some("too_long".to_owned()))
    );
    assert_eq!(video_job(&env, long).await, (2, 1, 0));
}

/// A WebM shaped like Chromium's MediaRecorder output: `bytes` remuxed with each video timestamp
/// moved by up to 19 ms, as a live capture stamps frames, and the revision's `DefaultDuration`
/// turned into a Void element. ffprobe then reports no average frame rate (`0/0`) and the
/// millisecond timebase as `r_frame_rate` (`1000/1`), which this asserts.
fn chromium_shaped(label: &str, bytes: &[u8]) -> Vec<u8> {
    let input = scratch(label).join("plain.webm");
    std::fs::write(&input, bytes).unwrap();
    let mut out = ffmpeg_make(
        label,
        &[
            "-i",
            input.to_str().unwrap(),
            "-map",
            "0",
            "-c",
            "copy",
            "-bsf:v",
            "setts=ts=TS+trunc(random(0)*20)",
            "-f",
            "webm",
        ],
        "pipe:1",
    );
    let at = out
        .windows(3)
        .position(|w| w == [0x23, 0xE3, 0x83])
        .unwrap();
    assert!(at < 4096, "DefaultDuration at {at}");
    let size = usize::from(out[at + 3] & 0x7f);
    assert_ne!(out[at + 3] & 0x80, 0, "one byte size");
    let total = 4 + size;
    out[at] = 0xEC;
    out[at + 1] = 0x80 | u8::try_from(total - 2).unwrap();
    out[at + 2..at + total].fill(0);
    let shaped = scratch(label).join("chromium.webm");
    std::fs::write(&shaped, &out).unwrap();
    let probe = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=avg_frame_rate,r_frame_rate:format=duration",
            "-of",
            "compact=p=0:nk=1",
        ])
        .arg(&shaped)
        .output()
        .unwrap();
    let shape = String::from_utf8_lossy(&probe.stdout).replace("\r\n", "\n");
    assert_eq!(shape, "1000/1|0/0\nN/A\n", "{label}");
    out
}

/// Where a Matroska's DefaultDuration element (ID 0x23E383) sits in its first 4 KiB, with its
/// one byte size: (offset, value length).
fn default_duration_at(bytes: &[u8]) -> (usize, usize) {
    let at = bytes
        .windows(3)
        .position(|w| w == [0x23, 0xE3, 0x83])
        .unwrap();
    assert!(at < 4096, "DefaultDuration at {at}");
    assert_ne!(bytes[at + 3] & 0x80, 0, "one byte size");
    (at, usize::from(bytes[at + 3] & 0x7f))
}

/// ffprobe's `avg_frame_rate` of the first video stream of `bytes`.
fn header_rate(label: &str, bytes: &[u8]) -> String {
    let file = scratch(label).join("probed.mkv");
    std::fs::write(&file, bytes).unwrap();
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=avg_frame_rate",
            "-of",
            "csv=p=0",
        ])
        .arg(&file)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// 160x160 H.264 frames at a thousand a second, `frames` of them, in Matroska.
fn thousand_a_second(label: &str, frames: u32) -> Vec<u8> {
    let frames = frames.to_string();
    ffmpeg_make(
        label,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x160:r=1000",
            "-frames:v",
            &frames,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-bf",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "matroska",
        ],
        "fast.mkv",
    )
}

/// The frame rate cap holds against what the packets show over the whole part the run encodes,
/// not against a header or the first seconds: a Matroska with six frames in its first ten
/// seconds and then a thousand a second, no DefaultDuration, and one whose DefaultDuration claims
/// 60 frames a second over frames a millisecond apart, are both `frame_rate_too_high`.
#[tokio::test(flavor = "multi_thread")]
async fn frame_rate_measured_over_the_whole_cut() {
    let Some(env) = video_env("frame_rate_measured_over_the_whole_cut").await else {
        return;
    };
    let user = env.user().await;
    let plain = scratch("slow-start").join("plain.mkv");
    std::fs::write(&plain, thousand_a_second("slow-start-plain", 2_006)).unwrap();
    let mut slow_start = ffmpeg_make(
        "slow-start",
        &[
            "-i",
            plain.to_str().unwrap(),
            "-c",
            "copy",
            "-bsf:v",
            "setts=ts=if(lt(N\\,6)\\,N*2000\\,10000+N-6)",
            "-f",
            "matroska",
        ],
        "pipe:1",
    );
    let (at, size) = default_duration_at(&slow_start);
    slow_start[at] = 0xEC;
    slow_start[at + 1] = 0x80 | u8::try_from(size + 2).unwrap();
    slow_start[at + 2..at + 4 + size].fill(0);
    assert_eq!(header_rate("slow-start-rate", &slow_start), "0/0");
    let mut lying = thousand_a_second("dd-lie", 2_000);
    let (at, size) = default_duration_at(&lying);
    assert_eq!((size, &lying[at + 4..at + 7]), (3, &[0x0F, 0x42, 0x40][..]));
    lying[at + 4..at + 7].copy_from_slice(&[0xFE, 0x50, 0x2B]);
    assert_eq!(header_rate("dd-lie-rate", &lying), "60/1");
    for (name, bytes) in [("slow start", slow_start), ("lying header", lying)] {
        let media = upload_video(&env, user, "post_video", "video/webm", &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{name}");
        assert_eq!(
            env.media_state(media).await,
            (3, Some("frame_rate_too_high".to_owned())),
            "{name}"
        );
        assert_eq!(video_job(&env, media).await, (2, 1, 0), "{name}");
    }
}

/// A recording piped out as WebM has no duration in its container or its streams, like a
/// browser's MediaRecorder output; here audio comes first, as Chromium writes it, and its frame
/// times jitter, so ffprobe knows no frame rate and reports the timebase, 1000/1, in its place.
/// It is no fault: the packets give the length and the rate, and one over 61 s is too long.
#[tokio::test(flavor = "multi_thread")]
async fn recorder_webm_without_duration() {
    let Some(env) = video_env("recorder_webm_without_duration").await else {
        return;
    };
    let user = env.user().await;
    for (seconds, expect_ready) in [(5, true), (60, true), (65, false)] {
        let video = format!("testsrc2=s=180x320:r=30:d={seconds}");
        let audio = format!("sine=frequency=440:sample_rate=48000:duration={seconds}");
        let bytes = ffmpeg_make(
            &format!("rec-{seconds}"),
            &[
                "-f",
                "lavfi",
                "-i",
                &video,
                "-f",
                "lavfi",
                "-i",
                &audio,
                "-map",
                "1:a",
                "-map",
                "0:v",
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-b:v",
                "300k",
                "-c:a",
                "libopus",
                "-f",
                "webm",
            ],
            "pipe:1",
        );
        let bytes = chromium_shaped(&format!("rec-{seconds}-chromium"), &bytes);
        let media = upload_video(&env, user, "post_video", "video/webm", &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{seconds} s");
        if expect_ready {
            assert_ready(&env, user, media, &["src"]).await;
            let stored = i64::from(stored_duration(&env, media).await.unwrap());
            assert!(
                (stored - i64::from(seconds) * 1000).abs() <= 500,
                "{seconds} s stored {stored}"
            );
        } else {
            assert_eq!(
                env.media_state(media).await,
                (3, Some("too_long".to_owned())),
                "{seconds} s"
            );
        }
        assert_eq!(video_job(&env, media).await, (2, 1, 0), "{seconds} s");
    }
}

/// One video stream is chosen once and used everywhere: a cover picture, first or last, is never
/// the video, and of two real video streams the first wins for the size, the rungs and the poster.
#[tokio::test(flavor = "multi_thread")]
async fn one_video_stream_chosen_everywhere() {
    let Some(env) = video_env("one_video_stream_chosen_everywhere").await else {
        return;
    };
    let user = env.user().await;
    let dir = scratch("streams");
    std::fs::write(dir.join("wide.mp4"), small_clip("wide", "mp4", 640, 360, 2)).unwrap();
    std::fs::write(
        dir.join("tall.mp4"),
        small_clip("tall", "mp4", 720, 1280, 2),
    )
    .unwrap();
    let cover = ffmpeg_make(
        "cover",
        &["-f", "lavfi", "-i", "color=red:s=500x500", "-frames:v", "1"],
        "cover.jpg",
    );
    std::fs::write(dir.join("cover.jpg"), cover).unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (wide, tall, jpg) = (path("wide.mp4"), path("tall.mp4"), path("cover.jpg"));
    let cover_last = ffmpeg_make(
        "cover-last",
        &[
            "-i",
            &wide,
            "-i",
            &jpg,
            "-map",
            "0",
            "-map",
            "1",
            "-c",
            "copy",
            "-disposition:v:1",
            "attached_pic",
            "-f",
            "mp4",
        ],
        "out.mp4",
    );
    let cover_first = ffmpeg_make(
        "cover-first",
        &[
            "-i",
            &jpg,
            "-i",
            &wide,
            "-map",
            "0",
            "-map",
            "1",
            "-c",
            "copy",
            "-disposition:v:0",
            "attached_pic",
            "-f",
            "mp4",
        ],
        "out.mp4",
    );
    let two_video = ffmpeg_make(
        "two-video",
        &[
            "-i", &wide, "-i", &tall, "-map", "0:v", "-map", "1:v", "-map", "0:a", "-c", "copy",
            "-f", "mp4",
        ],
        "out.mp4",
    );
    for (name, bytes) in [
        ("cover last", cover_last),
        ("cover first", cover_first),
        ("two video streams", two_video),
    ] {
        let media = upload_video(&env, user, "post_video", "video/mp4", &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{name}");
        let rows = assert_ready(&env, user, media, &["360"]).await;
        let v = view(&env, user, media).await;
        assert_eq!(
            (v["width"].clone(), v["height"].clone()),
            (json!(640), json!(360)),
            "{name}"
        );
        let poster = rows.iter().find(|r| r.0 == "poster").unwrap();
        assert_eq!((poster.2, poster.3), (Some(640), Some(360)), "{name}");
        let rung = rows.iter().find(|r| r.0 == "hls/360/index.m3u8").unwrap();
        assert_eq!((rung.2, rung.3), (Some(640), Some(360)), "{name}");
    }
}

/// The colour of the middle pixel of the first frame FFmpeg decodes from `bytes`, as RGB.
fn middle_pixel(label: &str, bytes: &[u8]) -> [u8; 3] {
    let file = scratch(label).join("decode.bin");
    std::fs::write(&file, bytes).unwrap();
    let output = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&file)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "crop=2:2,scale=1:1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout.try_into().unwrap()
}

fn is_blue(rgb: [u8; 3]) -> bool {
    rgb[2] > 180 && rgb[0] < 60 && rgb[1] < 60
}

/// A cover stored as an ordinary video track ahead of the video, with no attached picture mark
/// and no frame count (Matroska reports none), is no video: the video is the revision whose packets
/// last longest. Here the cover is green and the video blue, and the middle pixel of every rung's
/// first segment and of the poster is decoded and must be blue, in Matroska with a one frame JPEG
/// or PNG cover or a two frame JPEG track lasting 1 s against the video's 2 s, and in MP4 with a
/// marked one. The two
/// frame track alone, where no track has more than two packets, ends at its first attempt.
#[tokio::test(flavor = "multi_thread")]
async fn cover_track_first_never_encoded() {
    let Some(env) = video_env("cover_track_first_never_encoded").await else {
        return;
    };
    let user = env.user().await;
    let dir = scratch("cover-track");
    let blue = ffmpeg_make(
        "cover-track-blue",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=blue:s=720x1280:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-f",
            "mp4",
        ],
        "blue.mp4",
    );
    std::fs::write(dir.join("blue.mp4"), blue).unwrap();
    for (ext, codec) in [("jpg", "mjpeg"), ("png", "png")] {
        let cover = ffmpeg_make(
            &format!("cover-track-{ext}"),
            &[
                "-f",
                "lavfi",
                "-i",
                "color=green:s=400x400",
                "-frames:v",
                "1",
                "-c:v",
                codec,
                "-f",
                "image2",
            ],
            &format!("cover.{ext}"),
        );
        std::fs::write(dir.join(format!("cover.{ext}")), cover).unwrap();
    }
    let two_frames = ffmpeg_make(
        "cover-track-2pk",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=green:s=400x400:r=2",
            "-frames:v",
            "2",
            "-c:v",
            "mjpeg",
            "-f",
            "matroska",
        ],
        "cover2.mkv",
    );
    std::fs::write(dir.join("cover2.mkv"), &two_frames).unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (video, jpg, png) = (path("blue.mp4"), path("cover.jpg"), path("cover.png"));
    let cover2 = path("cover2.mkv");
    let first = |label: &str, cover: &str, muxer: &str, mark: &[&str]| {
        let mut args = vec![
            "-i", cover, "-i", &video, "-map", "0", "-map", "1", "-c", "copy",
        ];
        args.extend_from_slice(mark);
        args.extend_from_slice(&["-f", muxer]);
        ffmpeg_make(label, &args, "out.bin")
    };
    for (name, content_type, bytes) in [
        (
            "matroska jpeg track",
            "video/webm",
            first("cover-mkv-jpg", &jpg, "matroska", &[]),
        ),
        (
            "matroska png track",
            "video/webm",
            first("cover-mkv-png", &png, "matroska", &[]),
        ),
        (
            "matroska two frame track",
            "video/webm",
            first("cover-mkv-2pk", &cover2, "matroska", &[]),
        ),
        (
            "mp4 marked cover",
            "video/mp4",
            first(
                "cover-mp4",
                &jpg,
                "mp4",
                &["-disposition:v:0", "attached_pic"],
            ),
        ),
    ] {
        let media = upload_video(&env, user, "post_video", content_type, &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{name}");
        let rows = assert_ready(&env, user, media, &["720", "480", "360"]).await;
        let blob = |file: &str| {
            let row = rows
                .iter()
                .find(|r| r.0.starts_with(file))
                .unwrap_or_else(|| panic!("{file}"));
            std::fs::read(env.blob_path(row.1)).unwrap()
        };
        let poster = middle_pixel(&format!("{name} poster"), &blob("poster"));
        assert!(is_blue(poster), "{name} poster {poster:?}");
        for rung in ["720", "480", "360"] {
            let mut segment = blob(&format!("hls/{rung}/init"));
            segment.extend(blob(&format!("hls/{rung}/seg_00000.m4s")));
            let rgb = middle_pixel(&format!("{name} {rung}"), &segment);
            assert!(is_blue(rgb), "{name} {rung} {rgb:?}");
        }
        let v = view(&env, user, media).await;
        assert_eq!(
            (v["width"].clone(), v["height"].clone()),
            (json!(720), json!(1280)),
            "{name}"
        );
    }
    let media = upload_video(&env, user, "post_video", "video/webm", &two_frames).await;
    let _ = env.drive(VIDEO).await.unwrap();
    let (state, attempts, _) = video_job(&env, media).await;
    assert!(
        state != 0 && attempts == 1,
        "{:?} {:?}",
        video_job(&env, media).await,
        env.media_state(media).await
    );
}

/// The 4,096 px limit holds for the shown size: square pixels stretched 16 times are too large at
/// 1,024 and 4,096 stored. A narrower one shown at 4,096 passes, and its poster is at most 1,080
/// px on its long edge.
#[tokio::test(flavor = "multi_thread")]
async fn shown_size_limited_and_poster_bounded() {
    let Some(env) = video_env("shown_size_limited_and_poster_bounded").await else {
        return;
    };
    let user = env.user().await;
    for (side, too_large) in [(1024, true), (4096, true), (256, false)] {
        let source = format!("testsrc2=s={side}x{side}:r=30:d=1");
        let bytes = ffmpeg_make(
            &format!("sar-{side}"),
            &[
                "-f",
                "lavfi",
                "-i",
                &source,
                "-vf",
                "setsar=16",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "mp4",
            ],
            "sar.mp4",
        );
        let media = upload_video(&env, user, "post_video", "video/mp4", &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{side}");
        if too_large {
            assert_eq!(
                env.media_state(media).await,
                (3, Some("too_large".to_owned())),
                "{side}"
            );
            assert_eq!(video_job(&env, media).await, (2, 1, 0), "{side}");
        } else {
            let rows = assert_ready(&env, user, media, &["src"]).await;
            let poster = rows.iter().find(|r| r.0 == "poster").unwrap();
            assert_eq!((poster.2, poster.3), (Some(1080), Some(68)), "{side}");
        }
    }
}

/// A clip of a single frame, shorter than the poster's 0.5 s, still gets its poster from that
/// frame and ends ready in one attempt.
#[tokio::test(flavor = "multi_thread")]
async fn one_frame_video_ready_with_poster() {
    let Some(env) = video_env("one_frame_video_ready_with_poster").await else {
        return;
    };
    let user = env.user().await;
    let bytes = ffmpeg_make(
        "one-frame",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=720x1280:r=30",
            "-frames:v",
            "1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mp4",
        ],
        "one.mp4",
    );
    let media = upload_video(&env, user, "post_video", "video/mp4", &bytes).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    let rows = assert_ready(&env, user, media, &["720", "480", "360"]).await;
    let poster = rows.iter().find(|r| r.0 == "poster").unwrap();
    assert_eq!((poster.2, poster.3), (Some(608), Some(1080)));
    assert_eq!(video_job(&env, media).await, (2, 1, 0));
}

/// A job whose task is aborted mid run removes its work folder and, once it is gone, frees the
/// user's running slot at once, not when its lease ends, its attempt not spent. While the folder
/// stays the job stays leased, so a second attempt never works beside the first.
#[tokio::test(flavor = "multi_thread")]
async fn aborted_job_frees_its_folder_and_slot() {
    let Some(env) = video_env("aborted_job_frees_its_folder_and_slot").await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("abort", 720, 1280, 30),
    )
    .await;
    let job = claim_of(&env, VIDEO, 1).await.pop().unwrap();
    let handler = env.handler(VIDEO);
    let running = tokio::spawn(async move {
        let _ = handler.run(&job).await;
    });
    let started = std::time::Instant::now();
    while work_left(&env).is_empty() && started.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!work_left(&env).is_empty(), "the job began");
    tokio::time::sleep(Duration::from_millis(500)).await;
    // On Windows a file held open without delete sharing keeps the folder for 1.5 s, as a killed
    // FFmpeg's open files would: the job must stay leased all that time.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        let path = work_left(&env).pop().unwrap().join("held");
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    };
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    #[cfg(windows)]
    {
        for _ in 0..30 {
            assert_eq!(
                video_job(&env, media).await.0,
                1,
                "released while its folder stays"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(held);
    }
    let mut freed = false;
    for _ in 0..200 {
        // A new attempt can start only once the job is ready again; by then the old one's
        // folder is gone.
        let (left, state) = (work_left(&env), video_job(&env, media).await.0);
        assert!(
            left.is_empty() || state == 1,
            "ready while {left:?} remains"
        );
        if left.is_empty() && state != 1 {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        freed,
        "work {:?}, job {:?}",
        work_left(&env),
        video_job(&env, media).await
    );
    assert_eq!(
        video_job(&env, media).await,
        (0, 0, 0),
        "queued again, its attempt not spent"
    );
}

/// The runner hands a video job it dropped at shutdown to the handler's `stopped`, which removes
/// that lease's work folder before the runner releases the job.
#[tokio::test(flavor = "multi_thread")]
async fn video_stopped_removes_its_work_folder() {
    let Some(env) = video_env("video_stopped_removes_its_work_folder").await else {
        return;
    };
    let user = env.user().await;
    upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("stopped", 720, 1280, 1),
    )
    .await;
    let job = claim_of(&env, VIDEO, 1).await.pop().unwrap();
    let work = env
        .store
        .work_dir(job.id)
        .with_file_name(format!("{}-{}", job.id, job.lease_token));
    std::fs::create_dir_all(work.join("out").join("720")).unwrap();
    std::fs::write(
        work.join("out").join("720").join("seg_00000.m4s"),
        b"partial",
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), env.handler(VIDEO).stopped(&job))
        .await
        .unwrap();
    assert!(!work.exists(), "{work:?} left");
}

/// A shutdown past the drain limit, then the end of the runtime the runner ran on, as a server
/// process ends: before the runner returns it has released the job's lease and removed its work
/// folder, so neither waits on a task of the ending runtime nor on the 20 minute lease. The job
/// is queued again, its attempt not spent.
#[test]
fn shutdown_past_drain_limit_releases_lease_and_folder() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let Some(mut env) = rt.block_on(video_env(
        "shutdown_past_drain_limit_releases_lease_and_folder",
    )) else {
        return;
    };
    let media = rt.block_on(async {
        let user = env.user().await;
        upload_video(
            &env,
            user,
            "post_video",
            "video/mp4",
            &make_clip("shutdown", 720, 1280, 30),
        )
        .await
    });
    let server = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let runner = {
        let _entered = server.enter();
        sn_jobs::spawn_runner_with_drain_limit(
            env.queue.clone(),
            vec![env.handler(VIDEO)],
            Vec::new(),
            stopped,
            Duration::from_secs(1),
        )
    };
    let began = std::time::Instant::now();
    while work_left(&env).is_empty() && began.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!work_left(&env).is_empty(), "the job began");
    std::thread::sleep(Duration::from_millis(500));
    stop.send(true).unwrap();
    server.block_on(runner).unwrap();
    drop(server);
    assert!(work_left(&env).is_empty(), "work {:?}", work_left(&env));
    rt.block_on(async {
        // The pool may hold connections opened on `server`, which died with it.
        let options = env.db.app.connect_options().as_ref().clone();
        env.db.app = sqlx::PgPool::connect_with(options).await.unwrap();
        let (state, attempts, _) = video_job(&env, media).await;
        let leased: bool = sqlx::query_scalar(
            "SELECT locked_until IS NOT NULL FROM jobs WHERE kind = $1 AND dedup_key = $2",
        )
        .bind(VIDEO)
        .bind(format!("media:{media}"))
        .fetch_one(&env.db.app)
        .await
        .unwrap();
        assert_eq!((state, attempts, leased), (0, 0, false));
        assert_eq!(
            env.media_state(media).await.0,
            1,
            "processing until its retry starts"
        );
    });
}

/// True when the stand in below can run FFmpeg as its child. The full Linux sandbox gives the
/// FFmpeg launcher no `fork`, so there the stand in could only fail, whatever the code under test
/// does; the other platforms and a weak sandbox run it.
fn stand_in_can_spawn(test: &str) -> bool {
    if sn_media::sandbox::level(true) == sn_media::sandbox::SandboxLevel::Full {
        eprintln!("SKIPPED {test}: the full sandbox forbids the stand in to start FFmpeg");
        return false;
    }
    true
}

/// The test binary copied as `ffmpeg-<mode>` beside a file naming the real FFmpeg, so that it
/// runs FFmpeg and then spoils the first rung's output (`media-worker-test`'s stand in).
fn stand_in(mode: &str, ffmpeg: &std::path::Path) -> PathBuf {
    let dir = scratch(mode);
    let fake = dir.join(format!("ffmpeg-{mode}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_media-worker-test"), &fake).unwrap();
    std::fs::write(
        dir.join(format!("ffmpeg-{mode}.txt")),
        ffmpeg.to_str().unwrap(),
    )
    .unwrap();
    fake
}

/// A media playlist that breaks the parser's rules (here a line after `#EXT-X-ENDLIST`, added by
/// a stand in after the real FFmpeg ran) is this upload's output and fails the same way each
/// time: `corrupt`, final at once, the job completed after one attempt.
#[tokio::test(flavor = "multi_thread")]
async fn bad_playlist_is_corrupt_and_final() {
    let test = "bad_playlist_is_corrupt_and_final";
    let Some((ffmpeg, _)) = sn_media::video::ffmpeg_or_skip(test) else {
        return;
    };
    if !worker_env_ready(test) || !stand_in_can_spawn(test) {
        return;
    }
    let mut cfg = media_config();
    cfg.ffmpeg = stand_in("bad-playlist", &ffmpeg);
    let Some(env) = Env::with(test, cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("bad-playlist", 720, 1280, 2),
    )
    .await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_eq!(
        env.media_state(media).await,
        (3, Some("corrupt".to_owned()))
    );
    assert_eq!(video_job(&env, media).await, (2, 1, 0));
    assert_eq!(settled(&env, media).await, 1);
    assert!(work_left(&env).is_empty(), "{:?}", work_left(&env));
}

/// An output FFmpeg wrote that is gone when the parent stages it (here the test binary, started
/// as `ffmpeg-dropping-segment` or `ffmpeg-dropping-playlist`, runs the real FFmpeg and then
/// removes the first rung's first segment or its playlist) fails as `internal` and is retried
/// once, not to the job's eight attempts: the second attempt that finds it missing too ends the
/// job dead and the asset failed.
#[tokio::test(flavor = "multi_thread")]
async fn missing_staged_output_final_after_one_retry() {
    let test = "missing_staged_output_final_after_one_retry";
    let Some((ffmpeg, _)) = sn_media::video::ffmpeg_or_skip(test) else {
        return;
    };
    if !worker_env_ready(test) || !stand_in_can_spawn(test) {
        return;
    }
    for mode in ["dropping-segment", "dropping-playlist"] {
        let mut cfg = media_config();
        cfg.ffmpeg = stand_in(mode, &ffmpeg);
        let Some(env) = Env::with(&format!("{test}_{}", &mode[9..]), cfg, generous_limits()).await
        else {
            return;
        };
        let user = env.user().await;
        let media = upload_video(
            &env,
            user,
            "post_video",
            "video/mp4",
            &make_clip(mode, 720, 1280, 2),
        )
        .await;
        let (_, first) = env.drive(VIDEO).await.unwrap();
        assert!(first.unwrap_err().contains("internal"), "{mode}");
        assert_eq!(video_job(&env, media).await, (0, 1, 1), "{mode}");
        assert_eq!(
            env.media_state(media).await,
            (0, None),
            "{mode}: uploaded again"
        );
        sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = $1 AND state = 0")
            .bind(VIDEO)
            .execute(&env.db.app)
            .await
            .unwrap();
        let (_, second) = env.drive(VIDEO).await.unwrap();
        assert!(second.is_err(), "{mode}");
        assert_eq!(video_job(&env, media).await, (3, 2, 1), "{mode}");
        assert_eq!(
            env.media_state(media).await,
            (3, Some("internal".to_owned())),
            "{mode}"
        );
        assert!(work_left(&env).is_empty(), "{mode}: {:?}", work_left(&env));
    }
}

/// A file the server itself fails to write while staging (here the store's staging folder is
/// removed after FFmpeg ran) is no missing output: an ordinary retryable `internal` failure,
/// retried to the job's attempts, not once.
#[tokio::test(flavor = "multi_thread")]
async fn staging_write_failure_is_an_ordinary_retry() {
    let test = "staging_write_failure_is_an_ordinary_retry";
    let Some((ffmpeg, _)) = sn_media::video::ffmpeg_or_skip(test) else {
        return;
    };
    if !worker_env_ready(test) || !stand_in_can_spawn(test) {
        return;
    }
    let mut cfg = media_config();
    let fake = stand_in("dropping-staging", &ffmpeg);
    cfg.ffmpeg = fake.clone();
    let Some(env) = Env::with(test, cfg, generous_limits()).await else {
        return;
    };
    let staging = env.store_staging("x");
    std::fs::write(
        fake.with_extension("dir"),
        staging.parent().unwrap().to_str().unwrap(),
    )
    .unwrap();
    let user = env.user().await;
    let media = upload_video(
        &env,
        user,
        "post_video",
        "video/mp4",
        &make_clip("dropping-staging", 720, 1280, 2),
    )
    .await;
    let (_, first) = env.drive(VIDEO).await.unwrap();
    let first = first.unwrap_err();
    assert!(
        first.starts_with("Retryable(") && first.contains("internal"),
        "{first}"
    );
    assert_eq!(video_job(&env, media).await, (0, 1, 0));
}

/// RFC 8216 section 4.3.4.2 for a 12.1 s clip, whose rungs end in a 0.1 s segment: each
/// variant's `BANDWIDTH` is the highest rate over the contiguous runs of its segments lasting 0.5
/// to 1.5 target durations, computed here from the stored playlist and segment sizes, so the
/// short last segment counts together with its neighbour.
#[tokio::test(flavor = "multi_thread")]
async fn bandwidth_counts_a_short_tail_with_its_neighbour() {
    let Some(env) = video_env("bandwidth_counts_a_short_tail_with_its_neighbour").await else {
        return;
    };
    let user = env.user().await;
    let clip = ffmpeg_make(
        "short-tail",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=720x1280:r=30:d=12.1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=12.1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-f",
            "mp4",
        ],
        "tail.mp4",
    );
    let media = upload_video(&env, user, "post_video", "video/mp4", &clip).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    assert_ready(&env, user, media, &["720", "480", "360"]).await;
    let read =
        |name: BlobName| String::from_utf8(std::fs::read(env.blob_path(name)).unwrap()).unwrap();
    let master_url = view(&env, user, media).await["hls"]
        .as_str()
        .unwrap()
        .to_owned();
    let master = read(blob_of_url(&master_url));
    let mut lines = master.lines();
    let mut variants = 0;
    while let Some(line) = lines.next() {
        let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        variants += 1;
        let declared: u64 = attributes
            .split_once("BANDWIDTH=")
            .unwrap()
            .1
            .split(',')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let playlist = read(blob_of_url(lines.next().unwrap()));
        let target_ms: u64 = playlist
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))
            .unwrap()
            .parse::<u64>()
            .unwrap()
            * 1000;
        let mut segments: Vec<(u64, u64)> = Vec::new();
        let mut pending = None;
        for l in playlist.lines() {
            if let Some(seconds) = l.strip_prefix("#EXTINF:") {
                let s: f64 = seconds.trim_end_matches(',').parse().unwrap();
                pending = Some((s * 1000.0).round() as u64);
            } else if let Some(ms) = pending.take() {
                let bytes = std::fs::metadata(env.blob_path(blob_of_url(l)))
                    .unwrap()
                    .len();
                segments.push((ms, bytes));
            }
        }
        assert_eq!(segments.len(), 3, "{playlist}");
        assert!(segments[2].0 <= 200, "a short tail: {segments:?}");
        let mut expected = 0;
        for start in 0..segments.len() {
            let (mut ms, mut bytes) = (0, 0);
            for &(m, b) in &segments[start..] {
                ms += m;
                bytes += b;
                if 2 * ms >= target_ms && 2 * ms <= 3 * target_ms {
                    expected = expected.max((bytes * 8000).div_ceil(ms));
                }
            }
        }
        let (tail_ms, tail_bytes) = (segments[1].0 + segments[2].0, segments[1].1 + segments[2].1);
        assert!(declared >= tail_bytes * 8000 / tail_ms, "{line}");
        assert_eq!(declared, expected, "{line} {segments:?}");
    }
    assert_eq!(variants, 3);
}

/// The end of the last packet of each stream of a rung (its init followed by its segments,
/// joined), in seconds: (video, audio).
fn rung_stream_ends(env: &Env, rows: &[FileRow], rung: &str) -> (f64, f64) {
    let mut joined = Vec::new();
    let mut names: Vec<&FileRow> = rows
        .iter()
        .filter(|r| r.0.starts_with(&format!("hls/{rung}/")) && !r.0.ends_with(".m3u8"))
        .collect();
    names.sort_by_key(|r| (!r.0.contains("init"), r.0.clone()));
    for row in names {
        joined.extend(std::fs::read(env.blob_path(row.1)).unwrap());
    }
    let file = scratch(&format!("ends-{rung}")).join("joined.mp4");
    std::fs::write(&file, joined).unwrap();
    let end = |stream: &str| {
        let output = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                stream,
                "-show_entries",
                "packet=pts_time,duration_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&file)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|l| {
                let (pts, length) = l.split_once(',')?;
                Some(pts.parse::<f64>().ok()? + length.parse::<f64>().unwrap_or(0.0))
            })
            .fold(0.0, f64::max)
    };
    (end("v:0"), end("a:0"))
}

/// Audio never outlasts the video: a 10 s video with 40 s of audio is cut at the video's end in
/// every rung, and the stored duration is the video's. So too a 4 s video with 12 s of audio whose
/// timestamps start 5 s in: the cut is the video's end counted from the file's start, not from 0.
#[tokio::test(flavor = "multi_thread")]
async fn audio_never_outlasts_the_video() {
    let Some(env) = video_env("audio_never_outlasts_the_video").await else {
        return;
    };
    let user = env.user().await;
    let clip = |label: &str, video_s: &str, audio_s: &str, offset: &str| {
        let video = format!("testsrc2=s=720x1280:r=30:d={video_s}");
        let audio = format!("sine=frequency=440:sample_rate=44100:duration={audio_s}");
        ffmpeg_make(
            label,
            &[
                "-f",
                "lavfi",
                "-i",
                &video,
                "-f",
                "lavfi",
                "-i",
                &audio,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-output_ts_offset",
                offset,
                "-f",
                "mp4",
            ],
            "outlasts.mp4",
        )
    };
    for (bytes, seconds) in [
        (clip("audio-outlasts", "10", "40", "0"), 10.0),
        (clip("audio-outlasts-late", "4", "12", "5"), 4.0),
    ] {
        let media = upload_video(&env, user, "post_video", "video/mp4", &bytes).await;
        assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()), "{seconds}");
        let rows = assert_ready(&env, user, media, &["720", "480", "360"]).await;
        let stored = f64::from(stored_duration(&env, media).await.unwrap()) / 1000.0;
        assert!((stored - seconds).abs() <= 0.1, "{seconds}: {stored}");
        for rung in ["720", "480", "360"] {
            let (video, audio) = rung_stream_ends(&env, &rows, rung);
            assert!(
                (video - seconds).abs() <= 0.1,
                "{seconds}: {rung} video ends at {video}"
            );
            assert!(
                audio <= video + 0.1,
                "{seconds}: {rung} audio ends at {audio}, video at {video}"
            );
        }
    }
}

/// A clip just past the 384 s that 64 segments of 6 s hold reaches ready when the limit allows
/// ten minutes: the playlist cap and the file quota follow the limit, so a long clip is not
/// refused as too large or corrupt. The source is small, so one rung of 66 segments is made.
#[tokio::test(flavor = "multi_thread")]
async fn a_clip_past_the_old_segment_wall_reaches_ready() {
    let test = "a_clip_past_the_old_segment_wall_reaches_ready";
    if sn_media::video::ffmpeg_or_skip(test).is_none() || !worker_env_ready(test) {
        return;
    }
    let mut cfg = media_config();
    cfg.max_video_duration_ms = 600_000;
    let Some(env) = Env::with(test, cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    let bytes = small_clip("past-the-wall", "mp4", 160, 288, 392);
    let media = upload_video(&env, user, "post_video", "video/mp4", &bytes).await;
    assert_eq!(env.drive(VIDEO).await.unwrap().1, Ok(()));
    let rows = assert_ready(&env, user, media, &["src"]).await;
    let segments = rows
        .iter()
        .filter(|r| r.0.starts_with("hls/src/") && r.0.ends_with(".m4s"))
        .count();
    assert!(segments > 64, "{segments} segments");
    let stored = stored_duration(&env, media).await.unwrap();
    assert!(stored >= 390_000, "{stored}");
}
