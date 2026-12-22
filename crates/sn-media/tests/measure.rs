#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! Measurements of the upload path and the media routes, ignored by default. Run in release:
//! `cargo test --release -p sn-media --test measure -- --ignored --nocapture --test-threads=1`
//! with `SN_TEST_DATABASE_URL` set.

mod common;

use std::str::FromStr;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::db::{Env, app_for, generous_limits, test_config};
use common::{photo_pixels, worker_env_ready};
use image::ImageEncoder;
use sn_core::Id;
use sn_media::Media;
use sn_store::BlobStore;
use tower::ServiceExt;

fn quantile(samples: &mut [Duration], q: f64) -> Duration {
    samples.sort();
    let i = ((samples.len() as f64 - 1.0) * q).round() as usize;
    samples[i]
}

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

fn report(what: &str, samples: &mut [Duration]) {
    let (p50, p99) = (quantile(samples, 0.5), quantile(samples, 0.99));
    println!(
        "MEASURE {what}: n {} p50 {} p99 {}",
        samples.len(),
        ms(p50),
        ms(p99)
    );
}

/// Pseudo random bytes, so nothing compresses or repeats.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release"]
async fn measure_upload_throughput_and_complete() {
    let mut cfg = test_config();
    cfg.quota_daily_bytes = u64::MAX / 4;
    cfg.max_open_media_per_user = 1000;
    let Some(env) = Env::with("measure_upload", cfg, generous_limits()).await else {
        return;
    };
    let user = env.user().await;
    const SIZE: usize = 5 * 1024 * 1024;
    const CHUNK: usize = 256 * 1024;
    let mut chunks = Vec::new();
    let mut completes = Vec::new();
    let mut total = Duration::ZERO;
    for round in 0..20 {
        let bytes = noise(SIZE, round + 1);
        let began = Instant::now();
        let (status, body) = env
            .create(user, "post_image", SIZE as u64, "image/jpeg")
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let upload = body["upload_id"].as_str().unwrap().to_owned();
        for (i, piece) in bytes.chunks(CHUNK).enumerate() {
            let t = Instant::now();
            let (status, _, _) = env.put(user, &upload, (i * CHUNK) as u64, piece).await;
            chunks.push(t.elapsed());
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        total += began.elapsed();
        let t = Instant::now();
        let (status, _) = env.complete(user, &upload).await;
        completes.push(t.elapsed());
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    let mb = 20.0 * SIZE as f64 / 1_000_000.0;
    println!(
        "MEASURE upload 5 MiB in 256 KiB chunks through the router: {:.1} MB/s over 20 uploads",
        mb / total.as_secs_f64()
    );
    report("PUT of one 256 KiB chunk", &mut chunks);
    report("complete of a 5 MiB image upload", &mut completes);
}

/// The 12 megapixel picture of the image measurements as a JPEG at quality 90.
fn twelve_megapixel_jpeg() -> Vec<u8> {
    let pixels = photo_pixels();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .write_image(&pixels, 4000, 3000, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release"]
async fn measure_complete_to_ready_12_megapixels() {
    if !worker_env_ready("measure_complete_to_ready_12_megapixels") {
        return;
    }
    let Some(env) = Env::new("measure_complete_to_ready").await else {
        return;
    };
    let user = env.user().await;
    let jpeg = twelve_megapixel_jpeg();
    let mut samples = Vec::new();
    for _ in 0..5 {
        let (status, body) = env
            .create(user, "post_image", jpeg.len() as u64, "image/jpeg")
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let upload = body["upload_id"].as_str().unwrap().to_owned();
        env.put(user, &upload, 0, &jpeg).await;
        let began = Instant::now();
        let (status, body) = env.complete(user, &upload).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let media: Id = body["media"]["id"].as_str().unwrap().parse().unwrap();
        let (_, outcome) = env.drive("media.process_image").await.unwrap();
        assert_eq!(outcome, Ok(()));
        samples.push(began.elapsed());
        assert_eq!(env.media_state(media).await.0, 2);
    }
    println!("12 MP JPEG of {} bytes", jpeg.len());
    report(
        "complete to ready, 12 MP JPEG, one job at a time",
        &mut samples,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release"]
async fn measure_media_and_storage_routes() {
    let Some(env) = Env::new("measure_media_routes").await else {
        return;
    };
    let mut conn = env.db.owner.acquire().await.unwrap();
    for sql in [
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, feed_mode_default, \
         reels_mode_default, terms_version) SELECT g, 'user' || g, false, true, DATE '2000-01-01', 3, 3, 1 \
         FROM generate_series(1, 1000) g",
        "INSERT INTO media_assets (id, owner_id, purpose, state, content_hash, attached_at, width, height, thumbhash) \
         SELECT g, CASE WHEN g <= 100000 THEN 1 ELSE 2 + g % 998 END, 1, \
           CASE WHEN g % 50 = 0 THEN 0 ELSE 2 END, '\\x00', now(), 1200, 800, '\\x0102' \
         FROM generate_series(1, 1000000) g",
        "INSERT INTO media_files (media_id, name, blob_key, blob_ext, width, height, byte_size) \
         SELECT g, n, sha256(int8send(g * 4 + w)), 1, w, w, 1000 \
         FROM generate_series(1, 100000) g, (VALUES ('img_1080', 1080), ('img_640', 640), ('img_320', 320)) f(n, w)",
        "INSERT INTO user_storage (user_id, total_bytes, day_bytes) SELECT g, g * 10, g FROM generate_series(1, 1000) g",
        "ANALYZE",
    ] {
        sqlx::query(sql).execute(&mut *conn).await.unwrap();
    }
    drop(conn);
    let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    for mode in ["auto", "force_generic_plan"] {
        let options = sqlx::postgres::PgConnectOptions::from_str(&url)
            .unwrap()
            .database(&env.db.name);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .after_connect(move |conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE sn_app").execute(&mut *conn).await?;
                    sqlx::query(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await
            .unwrap();
        let media = Media::new(
            pool,
            env.store.clone(),
            env.keys.clone(),
            env.queue.clone(),
            env.ids.clone(),
            &env.cfg,
            "https://media.test/m/",
            env.metrics.clone(),
        );
        let app = app_for(media, &generous_limits());
        let call = |path: String| {
            let app = app.clone();
            async move {
                let req = axum::http::Request::builder()
                    .method(Method::GET)
                    .uri(path)
                    .header("x-test-user", "1")
                    .body(axum::body::Body::empty())
                    .unwrap();
                let t = Instant::now();
                let response = app.oneshot(req).await.unwrap();
                let status = response.status();
                let _ = http_body_util::BodyExt::collect(response.into_body()).await;
                (status, t.elapsed())
            }
        };
        let (mut media_times, mut storage_times) = (Vec::new(), Vec::new());
        for i in 0..3000u64 {
            let id = 1 + (i * 7919) % 100_000;
            let (status, t) = call(format!("/media/{id}")).await;
            assert_eq!(status, StatusCode::OK, "media {id}");
            if i >= 100 {
                media_times.push(t);
            }
            let (status, t) = call("/me/storage".to_owned()).await;
            assert_eq!(status, StatusCode::OK);
            if i >= 100 {
                storage_times.push(t);
            }
        }
        report(
            &format!("GET /media/{{id}} ({mode}, 100,000 of 1,000,000 rows the user's)"),
            &mut media_times,
        );
        report(&format!("GET /me/storage ({mode})"), &mut storage_times);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run in release"]
async fn measure_blob_gc_on_100000_zero_rows() {
    let Some(env) = Env::new("measure_blob_gc").await else {
        return;
    };
    // 100,000 count 0 rows past the grace, each with its file.
    sqlx::query(
        "INSERT INTO blobs (key, ext, byte_size, refcount, zero_since) \
         SELECT sha256(int8send(g)), 5, 16, 0, now() - interval '2 hours' FROM generate_series(1, 100000) g",
    )
    .execute(&env.db.owner)
    .await
    .unwrap();
    let keys: Vec<Vec<u8>> = sqlx::query_scalar("SELECT key FROM blobs")
        .fetch_all(&env.db.owner)
        .await
        .unwrap();
    let root = env.store.blobs_root();
    let names: Vec<sn_store::BlobName> = keys.iter().map(|k| common::db::name_of(k, 5)).collect();
    let paths: Vec<std::path::PathBuf> = names.iter().map(|n| root.join(n.rel_path())).collect();
    tokio::task::spawn_blocking(move || {
        for path in paths {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"0123456789abcdef").unwrap();
        }
    })
    .await
    .unwrap();
    sqlx::query("ANALYZE blobs")
        .execute(&env.db.owner)
        .await
        .unwrap();
    // The statements of one batch, timed alone at the full table.
    let mut longest = Duration::ZERO;
    let batch: Vec<Vec<u8>> = keys.iter().take(100).cloned().collect();
    let exts = vec![5i16; 100];
    for (what, sql) in [
        (
            "candidates",
            "EXPLAIN (ANALYZE, FORMAT JSON) SELECT key, ext FROM blobs WHERE refcount = 0 \
           AND zero_since < now() - interval '1 hour' AND NOT EXISTS (SELECT 1 FROM evidence_holds h \
           WHERE h.blob_key = blobs.key AND h.blob_ext = blobs.ext AND h.until > now()) \
           ORDER BY zero_since LIMIT 100",
        ),
        (
            "lock",
            "EXPLAIN (ANALYZE, FORMAT JSON) SELECT key, ext FROM blobs WHERE (key, ext) IN \
           (SELECT * FROM unnest($1::bytea[], $2::smallint[])) AND refcount = 0 \
           AND zero_since < now() - interval '1 hour' ORDER BY key, ext FOR UPDATE",
        ),
        (
            "delete",
            "EXPLAIN (ANALYZE, FORMAT JSON) DELETE FROM blobs WHERE (key, ext) IN \
           (SELECT * FROM unnest($1::bytea[], $2::smallint[]))",
        ),
    ] {
        let mut tx = env.db.owner.begin().await.unwrap();
        let mut q = sqlx::query(sql);
        if what != "candidates" {
            q = q.bind(&batch).bind(&exts);
        }
        let row = q.fetch_one(&mut *tx).await.unwrap();
        tx.rollback().await.unwrap();
        let text: String = sqlx::Row::try_get_unchecked(&row, 0).unwrap();
        let plan: serde_json::Value = serde_json::from_str(&text).unwrap();
        let t = plan[0]["Execution Time"].as_f64().unwrap();
        println!("MEASURE blob.gc statement {what} at 100,000 rows: {t:.2} ms");
        longest = longest.max(Duration::from_secs_f64(t / 1000.0));
    }
    let began = Instant::now();
    env.run_periodic("blob.gc").await.unwrap();
    let total = began.elapsed();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM blobs")
        .fetch_one(&env.db.owner)
        .await
        .unwrap();
    assert_eq!(left, 0);
    println!(
        "MEASURE blob.gc on 100,000 count 0 rows with their files: total {:.1} s, longest statement {}",
        total.as_secs_f64(),
        ms(longest)
    );
}
