//! A media service on a test database and a blob store in a scratch directory, the routes behind
//! a test session layer, a driver that claims and runs one job like the runner does, the hooks a
//! test arms on the store, and the checkers of the blob invariant of DESIGN 4.6 and of the
//! storage counts.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::Value;
use sn_accounts::{CurrentUser, SessionContext, UserState};
use sn_core::{BoxFut, Id, IdGen, MediaConfig, Metrics, RateAction, RateLimiter, Role};
use sn_db::testing::TestDb;
use sn_jobs::{ClaimedJob, JobError, JobHandler, JobQueue, LeaseStatus};
use sn_media::Media;
use sn_store::{BlobKey, BlobName, BlobStore, Ext, FsStore, KeyDeriver, PutOutcome, StoreError};
use tower::ServiceExt;

/// An async step a test runs inside the store, after a put succeeded.
pub type AfterPut = Arc<dyn Fn() -> BoxFut<'static, ()> + Send + Sync>;

/// A pause a test arms: the store reports on `paused` and waits on `release` (a send or a drop).
pub type Gate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

/// What a test arms on the store the media service uses. Unarmed, every call goes straight to
/// the file store.
#[derive(Default)]
pub struct Hooks {
    /// The next `put_file` fails without touching anything.
    pub fail_next_put: AtomicBool,
    /// Awaited after every successful `put_file`, before the put returns.
    pub after_put: Mutex<Option<AfterPut>>,
    /// Each `.tmp` staging name asked for takes the first gate, if any.
    pub tmp_gates: Mutex<VecDeque<Gate>>,
}

/// The file store behind the hooks of a test.
pub struct HookedStore {
    inner: Arc<FsStore>,
    hooks: Arc<Hooks>,
}

impl BlobStore for HookedStore {
    fn put_file<'a>(
        &'a self,
        name: BlobName,
        src: &'a Path,
    ) -> BoxFut<'a, Result<PutOutcome, StoreError>> {
        Box::pin(async move {
            if self.hooks.fail_next_put.swap(false, Ordering::SeqCst) {
                return Err(StoreError::Io(std::io::Error::other(
                    "a put failed on purpose",
                )));
            }
            let done = self.inner.put_file(name, src).await?;
            let hook = self.hooks.after_put.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook().await;
            }
            Ok(done)
        })
    }

    fn read_range<'a>(
        &'a self,
        name: BlobName,
        range: std::ops::Range<u64>,
    ) -> BoxFut<'a, Result<Vec<u8>, StoreError>> {
        self.inner.read_range(name, range)
    }

    fn delete<'a>(&'a self, name: BlobName) -> BoxFut<'a, Result<(), StoreError>> {
        self.inner.delete(name)
    }

    fn list_prefix<'a>(
        &'a self,
        hex_prefix: &'a str,
    ) -> BoxFut<'a, Result<Vec<BlobName>, StoreError>> {
        self.inner.list_prefix(hex_prefix)
    }

    fn staging_path(&self, file_name: &str) -> PathBuf {
        if file_name.ends_with(".tmp") {
            let gate = self.hooks.tmp_gates.lock().unwrap().pop_front();
            if let Some((paused, release)) = gate {
                let _ = paused.send(());
                let _ = release.recv();
            }
        }
        self.inner.staging_path(file_name)
    }

    fn work_dir(&self, job_id: Id) -> PathBuf {
        self.inner.work_dir(job_id)
    }

    fn blobs_root(&self) -> PathBuf {
        self.inner.blobs_root()
    }
}

use super::{media_config, scratch};

#[derive(Clone)]
pub struct TestState {
    pub media: Media,
    pub limiter: RateLimiter,
}

impl FromRef<TestState> for Media {
    fn from_ref(s: &TestState) -> Media {
        s.media.clone()
    }
}

impl FromRef<TestState> for RateLimiter {
    fn from_ref(s: &TestState) -> RateLimiter {
        s.limiter.clone()
    }
}

/// One test's database, store and service.
pub struct Env {
    pub db: TestDb,
    /// A superuser pool on the test database: only a superuser sees the wait events and states
    /// of other roles' sessions in `pg_stat_activity`.
    pub su: sqlx::PgPool,
    pub root: PathBuf,
    pub store: Arc<FsStore>,
    pub hooks: Arc<Hooks>,
    pub keys: Arc<KeyDeriver>,
    pub ids: Arc<IdGen>,
    pub queue: JobQueue,
    pub metrics: Metrics,
    pub media: Media,
    pub cfg: MediaConfig,
    pub app: Router,
    next_user: AtomicI64,
    /// Held for the life of the environment and dropped after every pool above.
    _slot: tokio::sync::SemaphorePermit<'static>,
}

/// At most this many environments are alive at once in one test process. Each holds at most
/// 4 owner and 4 app connections (sn-db's test pools) and 2 superuser connections of its own,
/// plus 2 of sn-db while it creates the database, so a full run stays under 40 connections
/// whatever the number of test threads.
const LIVE_ENVS: usize = 3;
static ENV_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(LIVE_ENVS);

/// The limits of the example configuration with the upload budget raised, so tests that upload
/// many files are not refused; `rate_limited` tests pass the example's own limits.
pub fn generous_limits() -> Vec<sn_core::RateRule> {
    let mut limits = sn_core::Config::for_tests().limits;
    for rule in &mut limits {
        if rule.action == RateAction::Upload {
            rule.per_hour = 1_000_000;
            rule.burst = 100_000;
        }
    }
    limits
}

/// The routes of `media` behind the test session layer.
pub fn app_for(media: Media, limits: &[sn_core::RateRule]) -> Router {
    let state = TestState {
        media,
        limiter: RateLimiter::new(limits),
    };
    Router::new()
        .merge(sn_media::router::<TestState>())
        .layer(axum::middleware::from_fn(test_session))
        .with_state(state)
}

pub fn test_config() -> MediaConfig {
    let mut cfg = media_config();
    cfg.video_enabled = false;
    cfg
}

impl Env {
    /// The configuration of the tests with video off, so no test starts ffmpeg or the
    /// sandbox probe by accident.
    pub async fn new(label: &str) -> Option<Env> {
        Env::with(label, test_config(), generous_limits()).await
    }

    pub async fn with(
        label: &str,
        cfg: MediaConfig,
        limits: Vec<sn_core::RateRule>,
    ) -> Option<Env> {
        let slot = ENV_SLOTS.acquire().await.unwrap();
        let db = sn_db::testing::test_db(label).await?;
        let url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
        let options = <sqlx::postgres::PgConnectOptions as std::str::FromStr>::from_str(&url)
            .unwrap()
            .database(&db.name);
        let su = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .unwrap();
        let root = scratch(label);
        let store = Arc::new(FsStore::open(&root).unwrap());
        let hooks = Arc::new(Hooks::default());
        let hooked = Arc::new(HookedStore {
            inner: store.clone(),
            hooks: hooks.clone(),
        });
        let keys = Arc::new(KeyDeriver::new([7; 32]));
        let ids = Arc::new(IdGen::new(1000).unwrap());
        let metrics = Metrics::new();
        let queue = JobQueue::new(db.app.clone(), ids.clone(), metrics.clone());
        let media = Media::new(
            db.app.clone(),
            hooked,
            keys.clone(),
            queue.clone(),
            ids.clone(),
            &cfg,
            "https://media.test/m/",
            metrics.clone(),
        );
        let app = app_for(media.clone(), &limits);
        Some(Env {
            db,
            su,
            root,
            store,
            hooks,
            keys,
            ids,
            queue,
            metrics,
            media,
            cfg,
            app,
            next_user: AtomicI64::new(1),
            _slot: slot,
        })
    }

    /// A new user row; the id is small and readable in failures.
    pub async fn user(&self) -> Id {
        let n = self.next_user.fetch_add(1, Ordering::Relaxed);
        let id = Id::from_i64(1_000 + n);
        sqlx::query(
            "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
             feed_mode_default, reels_mode_default, terms_version) \
             VALUES ($1, $2, false, true, DATE '2000-01-01', 3, 3, 1)",
        )
        .bind(id.as_i64())
        .bind(format!("user{n}"))
        .execute(&self.db.app)
        .await
        .unwrap();
        id
    }

    /// Arms a pause on the next `.tmp` staging name the service asks for: the first channel
    /// reports that the service reached it, a send on (or the drop of) the second lets it go on.
    pub fn gate_tmp(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        self.hooks
            .tmp_gates
            .lock()
            .unwrap()
            .push_back((paused_tx, release_rx));
        (paused_rx, release_tx)
    }

    /// One request through the routes on a task of its own, so a test can wait for it with a
    /// timeout even when the handler blocks a runtime thread.
    pub fn spawn_call(
        &self,
        user: Id,
        method: Method,
        path: &str,
        headers: &[(&str, String)],
        body: Body,
    ) -> tokio::task::JoinHandle<(StatusCode, HeaderMap, Vec<u8>)> {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-test-user", user.to_string());
        for (name, value) in headers {
            req = req.header(*name, value.as_str());
        }
        let req = req.body(body).unwrap();
        let app = self.app.clone();
        tokio::spawn(async move {
            let response = app.oneshot(req).await.unwrap();
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, headers, bytes.to_vec())
        })
    }

    /// One request through the routes as `user` (None: no session).
    pub async fn call(
        &self,
        user: Option<Id>,
        method: Method,
        path: &str,
        headers: &[(&str, String)],
        body: Vec<u8>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(user) = user {
            req = req.header("x-test-user", user.to_string());
        }
        for (name, value) in headers {
            req = req.header(*name, value.as_str());
        }
        let response = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, bytes.to_vec())
    }

    pub async fn json(
        &self,
        user: Id,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, bytes) = self
            .call(
                Some(user),
                method,
                path,
                &[("content-type", "application/json".to_owned())],
                body.to_string().into_bytes(),
            )
            .await;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, headers, value)
    }

    /// POST /uploads; the upload id on 201.
    pub async fn create(
        &self,
        user: Id,
        purpose: &str,
        size: u64,
        content_type: &str,
    ) -> (StatusCode, Value) {
        let (status, _, body) = self
            .json(
                user,
                Method::POST,
                "/uploads",
                serde_json::json!({"purpose": purpose, "byte_size": size, "content_type": content_type}),
            )
            .await;
        (status, body)
    }

    pub async fn put(
        &self,
        user: Id,
        upload: &str,
        offset: u64,
        bytes: &[u8],
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, body) = self
            .call(
                Some(user),
                Method::PUT,
                &format!("/uploads/{upload}"),
                &[
                    ("upload-offset", offset.to_string()),
                    ("content-type", "application/offset+octet-stream".to_owned()),
                ],
                bytes.to_vec(),
            )
            .await;
        let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, headers, value)
    }

    pub async fn complete(&self, user: Id, upload: &str) -> (StatusCode, Value) {
        let (status, _, body) = self
            .json(
                user,
                Method::POST,
                &format!("/uploads/{upload}/complete"),
                serde_json::json!({}),
            )
            .await;
        (status, body)
    }

    /// Creates, sends in one piece and completes an upload; the completion's status and body.
    pub async fn upload(
        &self,
        user: Id,
        purpose: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> (StatusCode, Value) {
        let (status, body) = self
            .create(user, purpose, bytes.len() as u64, content_type)
            .await;
        assert_eq!(status, StatusCode::CREATED, "create: {body}");
        let upload = body["upload_id"].as_str().unwrap().to_owned();
        let (status, _, body) = self.put(user, &upload, 0, bytes).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "put: {body}");
        self.complete(user, &upload).await
    }

    /// An image upload completed into a media asset; its id.
    pub async fn image(&self, user: Id, bytes: &[u8]) -> Id {
        let (status, body) = self.upload(user, "post_image", "image/jpeg", bytes).await;
        assert_eq!(status, StatusCode::ACCEPTED, "complete: {body}");
        body["media"]["id"].as_str().unwrap().parse().unwrap()
    }

    /// A ciphertext upload completed into a blob; its name.
    pub async fn ciphertext(&self, user: Id, bytes: &[u8]) -> BlobName {
        let (status, body) = self
            .upload(user, "chat_attachment", "application/octet-stream", bytes)
            .await;
        assert_eq!(status, StatusCode::CREATED, "complete: {body}");
        BlobName::parse(body["blob"].as_str().unwrap()).unwrap()
    }

    pub fn handler(&self, kind: &str) -> Arc<dyn JobHandler> {
        self.media
            .handlers()
            .into_iter()
            .find(|h| h.kind() == kind)
            .unwrap_or_else(|| panic!("no handler for {kind}"))
    }

    /// Claims one job of `kind` and runs it as the runner does: complete on Ok, fail otherwise.
    /// None when no job was ready.
    pub async fn drive(&self, kind: &str) -> Option<(ClaimedJob, Result<(), String>)> {
        let handler = self.handler(kind);
        let mut jobs = self
            .queue
            .claim(&[handler.kind()], handler.lease(), 1, handler.per_owner())
            .await
            .unwrap();
        let job = jobs.pop()?;
        let outcome = handler.run(&job).await;
        let recorded = match &outcome {
            Ok(()) => self.queue.complete(&job).await.unwrap(),
            Err(err) => self.queue.fail(&job, err, handler.as_ref()).await.unwrap(),
        };
        assert_eq!(recorded, LeaseStatus::Held, "{kind} lost its lease");
        Some((job, outcome.map_err(|e| format!("{e:?}"))))
    }

    /// Runs `kind` until no job of it is ready, readying retries at once; the number run.
    pub async fn drain(&self, kind: &str) -> usize {
        let mut n = 0;
        loop {
            sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = $1 AND state = 0")
                .bind(kind)
                .execute(&self.db.app)
                .await
                .unwrap();
            if self.drive(kind).await.is_none() {
                return n;
            }
            n += 1;
        }
    }

    /// Runs a periodic kind once now, as its periodic job would, whatever is queued.
    pub async fn run_periodic(&self, kind: &str) -> Result<(), JobError> {
        let job = ClaimedJob {
            id: self.ids.next_id().unwrap(),
            kind: kind.to_owned(),
            payload: serde_json::json!({}),
            attempt: 1,
            max_attempts: 8,
            lease_token: 0,
            owner_id: None,
        };
        self.handler(kind).run(&job).await
    }

    /// The weekly sweep of `blob.gc`, run now.
    pub async fn sweep(&self) -> Result<(), JobError> {
        let job = ClaimedJob {
            id: self.ids.next_id().unwrap(),
            kind: "blob.gc".to_owned(),
            payload: serde_json::json!({"sweep": true}),
            attempt: 1,
            max_attempts: 8,
            lease_token: 0,
            owner_id: None,
        };
        self.handler("blob.gc").run(&job).await
    }

    /// The staging file of an upload (DESIGN 4.6 `staging/{upload_id}.part`).
    pub fn store_staging(&self, upload: &str) -> PathBuf {
        self.store.staging_path(&format!("{upload}.part"))
    }

    pub fn blob_path(&self, name: BlobName) -> PathBuf {
        self.store.blobs_root().join(name.rel_path())
    }

    pub async fn refcount(&self, name: BlobName) -> Option<i32> {
        sqlx::query_scalar("SELECT refcount FROM blobs WHERE key = $1 AND ext = $2")
            .bind(name.key.0.to_vec())
            .bind(name.ext.as_i16())
            .fetch_optional(&self.db.app)
            .await
            .unwrap()
    }

    pub async fn media_state(&self, media: Id) -> (i16, Option<String>) {
        sqlx::query_as("SELECT state, failure FROM media_assets WHERE id = $1")
            .bind(media.as_i64())
            .fetch_one(&self.db.app)
            .await
            .unwrap()
    }

    /// The blob names of a media asset's files.
    pub async fn files_of(&self, media: Id) -> Vec<BlobName> {
        let rows: Vec<(Vec<u8>, i16)> = sqlx::query_as(
            "SELECT blob_key, blob_ext FROM media_files WHERE media_id = $1 ORDER BY name",
        )
        .bind(media.as_i64())
        .fetch_all(&self.db.app)
        .await
        .unwrap();
        rows.into_iter().map(|(k, e)| name_of(&k, e)).collect()
    }

    /// Makes every count 0 row old enough for `blob.gc`.
    pub async fn age_zero_rows(&self) {
        sqlx::query("UPDATE blobs SET zero_since = now() - interval '2 hours' WHERE refcount = 0")
            .execute(&self.db.app)
            .await
            .unwrap();
    }

    /// Sets a blob file's modification time back by `hours`.
    pub fn age_file(&self, name: BlobName, hours: u64) {
        let file = std::fs::File::options()
            .write(true)
            .open(self.blob_path(name))
            .unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
        file.set_modified(when).unwrap();
    }

    /// The deadlocks PostgreSQL has counted in this database.
    pub async fn deadlocks(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
        )
        .fetch_one(&self.su)
        .await
        .unwrap()
    }

    /// Fails unless the invariant of DESIGN 4.6 holds: every row with a count above 0 has its
    /// file, and every file in the store has a row. With `exact`, every count also equals the
    /// references the tables hold: the files of assets that are not deleted, and completed
    /// ciphertext uploads.
    pub async fn check_invariant(&self, exact: bool) {
        self.check_invariant_allowing(exact, |_, _| false).await;
    }

    /// `check_invariant`, where a file without a row is excused when `allow` says so for its
    /// name and age: a put whose transaction rolled back leaves such a file for the sweep.
    pub async fn check_invariant_allowing(
        &self,
        exact: bool,
        allow: impl Fn(BlobName, Duration) -> bool,
    ) {
        let rows: Vec<(Vec<u8>, i16, i32)> = sqlx::query_as("SELECT key, ext, refcount FROM blobs")
            .fetch_all(&self.db.owner)
            .await
            .unwrap();
        let mut counted = BTreeMap::new();
        for (key, ext, count) in &rows {
            let name = name_of(key, *ext);
            if *count > 0 {
                assert!(
                    self.blob_path(name).is_file(),
                    "row {} has count {count} and no file",
                    name.to_api()
                );
            }
            counted.insert(name.to_api(), *count);
        }
        let files: BTreeSet<String> = self
            .store
            .list_prefix("")
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.to_api())
            .collect();
        for file in &files {
            if counted.contains_key(file) {
                continue;
            }
            let name = BlobName::parse(file).unwrap();
            assert!(allow(name, self.file_age(name)), "file {file} has no row");
        }
        if !exact {
            return;
        }
        let refs: Vec<(Vec<u8>, i16, i64)> = sqlx::query_as(
            "SELECT k, e, sum(n)::bigint FROM ( \
               SELECT f.blob_key AS k, f.blob_ext AS e, count(*) AS n FROM media_files f \
                 JOIN media_assets m ON m.id = f.media_id WHERE m.state <> 4 GROUP BY 1, 2 \
               UNION ALL \
               SELECT result_blob, result_ext, count(*) FROM uploads \
                 WHERE state = 1 AND result_blob IS NOT NULL AND released_at IS NULL \
                 GROUP BY 1, 2) r GROUP BY 1, 2",
        )
        .fetch_all(&self.db.owner)
        .await
        .unwrap();
        let mut expected: BTreeMap<String, i64> = counted.keys().map(|k| (k.clone(), 0)).collect();
        for (key, ext, n) in refs {
            expected.insert(name_of(&key, ext).to_api(), n);
        }
        for (name, n) in &expected {
            let count = counted.get(name).copied().map_or(-1, i64::from);
            assert_eq!(count, *n, "blob {name}: count {count}, references {n}");
        }
    }

    /// How long ago a blob file was last modified; zero when it is gone.
    pub fn file_age(&self, name: BlobName) -> Duration {
        std::fs::metadata(self.blob_path(name))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .unwrap_or(Duration::ZERO)
    }

    /// The blob invariant while other work runs. A committed row with a count above 0 whose file
    /// is missing is read again under a share lock, which `blob.gc` must wait for before it can
    /// unlink: still above 0, the file must be there. A file without a committed row is probed by
    /// inserting a count 0 row in a transaction that always rolls back, which waits for any
    /// writer that raised the row and has not committed; a row inserted by the probe means no
    /// row and no writer, and then `allow` must excuse the file, if it is still there.
    pub async fn check_invariant_live(&self, allow: impl Fn(BlobName, Duration) -> bool) {
        let rows: Vec<(Vec<u8>, i16, i32)> = sqlx::query_as("SELECT key, ext, refcount FROM blobs")
            .fetch_all(&self.db.owner)
            .await
            .unwrap();
        let listed: Vec<BlobName> = self.store.list_prefix("").await.unwrap();
        let counted: BTreeSet<String> = rows
            .iter()
            .map(|(k, e, _)| name_of(k, *e).to_api())
            .collect();
        for (key, ext, count) in &rows {
            let name = name_of(key, *ext);
            if *count == 0 || self.blob_path(name).is_file() {
                continue;
            }
            let mut tx = self.db.owner.begin().await.unwrap();
            let now: Option<i32> = sqlx::query_scalar(
                "SELECT refcount FROM blobs WHERE key = $1 AND ext = $2 FOR SHARE",
            )
            .bind(key)
            .bind(ext)
            .fetch_optional(&mut *tx)
            .await
            .unwrap();
            let missing = now.is_some_and(|c| c > 0) && !self.blob_path(name).is_file();
            tx.rollback().await.unwrap();
            assert!(
                !missing,
                "row {} has count {now:?} and no file",
                name.to_api()
            );
        }
        for name in listed {
            if counted.contains(&name.to_api()) {
                continue;
            }
            let mut tx = self.db.owner.begin().await.unwrap();
            let inserted = sqlx::query(
                "INSERT INTO blobs (key, ext, byte_size, refcount, zero_since) \
                 VALUES ($1, $2, 0, 0, now()) ON CONFLICT (key, ext) DO NOTHING",
            )
            .bind(name.key.0.to_vec())
            .bind(name.ext.as_i16())
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected()
                == 1;
            let rowless = inserted && self.blob_path(name).is_file();
            let age = self.file_age(name);
            tx.rollback().await.unwrap();
            assert!(
                !rowless || allow(name, age),
                "file {} has no row and no writer ({age:?} old)",
                name.to_api()
            );
        }
    }

    /// Fails unless every user's `total_bytes` equals the bytes their live assets hold plus the
    /// declared sizes of their completed ciphertext uploads that neither `upload.gc` nor
    /// `Media::release_blob` has given back.
    pub async fn check_storage(&self) {
        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT s.user_id, s.total_bytes, \
               coalesce((SELECT sum(byte_size) FROM media_assets m \
                         WHERE m.owner_id = s.user_id AND m.state <> 4), 0)::bigint \
             + coalesce((SELECT sum(declared_size) FROM uploads u WHERE u.owner_id = s.user_id \
                         AND u.state = 1 AND u.result_blob IS NOT NULL \
                         AND u.released_at IS NULL), 0)::bigint \
             FROM user_storage s ORDER BY 1",
        )
        .fetch_all(&self.db.owner)
        .await
        .unwrap();
        for (user, total, held) in rows {
            assert_eq!(total, held, "user {user}: total_bytes {total}, held {held}");
        }
    }

    /// Fails when a connection of this database is idle inside a transaction, which a path that
    /// forgot its commit or rollback leaves behind.
    pub async fn assert_no_open_transaction(&self) {
        let open: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND state LIKE 'idle in transaction%' AND pid <> pg_backend_pid()",
        )
        .fetch_one(&self.su)
        .await
        .unwrap();
        assert_eq!(open, 0, "a connection was left inside a transaction");
    }
}

impl Drop for Env {
    /// The store's scratch directory goes with the test.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub fn name_of(key: &[u8], ext: i16) -> BlobName {
    BlobName {
        key: BlobKey(key.try_into().unwrap()),
        ext: Ext::from_i16(ext).unwrap(),
    }
}

/// The session layer of the tests: the user named by `x-test-user` is signed in, as
/// `sn_accounts::session_layer` would put them into the request.
async fn test_session(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v: &HeaderValue| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok())
        .map(|id| CurrentUser {
            user_id: Id::from_i64(id),
            dense_id: 1,
            session_id: Id::from_i64(id),
            session_created_at: time::OffsetDateTime::now_utc(),
            role: Role::User,
            is_minor: false,
            state: UserState::Active,
        });
    req.extensions_mut().insert(SessionContext { user });
    next.run(req).await
}
