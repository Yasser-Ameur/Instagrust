#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The id rules of DESIGN 4.2.1: one process per node id.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sn_core::{Config, IdGen};
use sn_db::testing::TestDb;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// One database at a time in this process, so a run stays far under the server's connections.
static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

fn dev_toml() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/dev.toml")
}

/// The URL of the test database for its application login role (DESIGN 6.5).
fn app_url(db: &TestDb) -> String {
    let opts = db.app.connect_options();
    format!(
        "postgres://snd_app_test:snd_test@{}:{}/{}",
        opts.get_host(),
        opts.get_port(),
        db.name
    )
}

fn unix_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

async fn invite_count(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM invite_codes")
        .fetch_one(&db.owner)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_node_lock_serialises() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/ids/cli_node_lock_serialises").await else {
        return;
    };
    let cli_node_id = Config::load(&dev_toml()).unwrap().cli_node_id;
    let key = sn_server::ids::CLI_LOCK_BASE + i64::from(cli_node_id);
    // Another process using the same cli_node_id holds its lock.
    let mut holder = db.owner.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_snd"))
        .args(["admin", "create-invites", "--count", "2", "--config"])
        .arg(dev_toml())
        .env("SND_DATABASE_URL", app_url(&db))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let held_until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < held_until {
        if let Some(status) = child.try_wait().unwrap() {
            let out = child.wait_with_output().unwrap();
            panic!(
                "create-invites finished ({status}) while another process held the lock: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        invite_count(&db).await,
        0,
        "invites were minted under another process's lock"
    );

    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .unwrap();
    drop(holder);
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::task::spawn_blocking(move || child.wait_with_output()),
    )
    .await
    .expect("create-invites ends once the lock is free")
    .unwrap()
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert_eq!(invite_count(&db).await, 2);
}

/// Sends `GET path` and returns the status line.
async fn status_line(addr: std::net::SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// A configuration for `serve_on` with its blob store under a fresh folder named `label`.
fn serve_config(label: &str) -> (Config, PathBuf) {
    let mut cfg = Config::for_tests();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    cfg.storage.root = root.clone();
    cfg.media.video_enabled = false;
    cfg.media.allow_weak_sandbox = true;
    cfg.http.listen = "127.0.0.1:0".parse().unwrap();
    cfg.http.metrics_listen = "127.0.0.1:0".parse().unwrap();
    (cfg, root)
}

/// Runs `serve_on` with the clock wait unbounded, and returns the stop switch, the task and
/// the time at which the listeners were bound, with their addresses.
async fn serve_and_wait_for_bind(
    cfg: Config,
    db: &TestDb,
) -> (
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<Result<(), String>>,
    i64,
    std::net::SocketAddr,
) {
    serve_pool_and_wait_for_bind(cfg, db.app.clone()).await
}

/// `serve_and_wait_for_bind` on `pool`, which serve closes when it stops.
async fn serve_pool_and_wait_for_bind(
    cfg: Config,
    pool: sqlx::PgPool,
) -> (
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<Result<(), String>>,
    i64,
    std::net::SocketAddr,
) {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let (bound, on_bound) = tokio::sync::oneshot::channel();
    let options = sn_server::ServeOptions {
        clock_wait_limit: None,
        bound: Some(bound),
    };
    let server = tokio::spawn(sn_server::serve_on(cfg, pool, stopped, options));
    let (app, _metrics) = tokio::time::timeout(Duration::from_secs(30), on_bound)
        .await
        .expect("serve binds within 30 s")
        .expect("serve binds before it ends");
    (stop, server, unix_ms(), app)
}

async fn stop_serve(
    stop: tokio::sync::watch::Sender<bool>,
    server: tokio::task::JoinHandle<Result<(), String>>,
) {
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(40), server)
        .await
        .expect("serve stops")
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_waits_for_clock() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/ids/serve_waits_for_clock").await else {
        return;
    };
    let (mut cfg, root) = serve_config("clock");
    // A row stored by an earlier run of this node whose clock was 1.5 s ahead of this one.
    let ahead = IdGen::new(cfg.node_id)
        .unwrap()
        .next_id_at(unix_ms() + 1500)
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs (id, kind, dedup_key, payload, state) \
         VALUES ($1, 'clock.probe', 'clock.probe', '{}'::jsonb, 2)",
    )
    .bind(ahead.as_i64())
    .execute(&db.owner)
    .await
    .unwrap();

    // A free port, so the test can knock on it while serve waits.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    cfg.http.listen = free.local_addr().unwrap();
    drop(free);
    let knock = cfg.http.listen;
    let probe = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        (TcpStream::connect(knock).await.is_ok(), unix_ms())
    });
    let (stop, server, bound_ms, addr) = serve_and_wait_for_bind(cfg, &db).await;
    let (accepted, knocked_ms) = probe.await.unwrap();
    // The listeners are bound only after the wait, so no connection waits in a backlog.
    assert!(
        knocked_ms > ahead.unix_ms() || !accepted,
        "a connection was accepted at {knocked_ms} ms, while serve waited for the clock to pass \
         {} ms",
        ahead.unix_ms()
    );
    assert!(
        bound_ms > ahead.unix_ms(),
        "serve started at {bound_ms} ms, before the time of the largest stored id ({} ms)",
        ahead.unix_ms()
    );
    let status = tokio::time::timeout(
        Duration::from_secs(30),
        status_line(addr, "/api/v1/healthz"),
    )
    .await
    .expect("serve answers within 30 s");
    assert_eq!(status, "HTTP/1.1 200 OK");
    stop_serve(stop, server).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_waits_for_a_future_feed_id() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/ids/serve_waits_for_a_future_feed_id").await
    else {
        return;
    };
    let (cfg, root) = serve_config("feed-id");
    let ids = IdGen::new(cfg.node_id).unwrap();
    let now = unix_ms();
    let user = ids.next_id_at(now).unwrap();
    let post = ids.next_id_at(now).unwrap();
    // Only the post's feed id, minted when it was published, is ahead of this clock.
    let feed_id = ids.next_id_at(now + 1500).unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, is_private, show_activity, adult_from, \
         feed_mode_default, reels_mode_default, terms_version) \
         VALUES ($1, 'clock_probe', false, false, '2000-01-01', 3, 3, 1)",
    )
    .bind(user.as_i64())
    .execute(&db.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO posts (id, feed_id, author_id, kind, state, published_at) \
         VALUES ($1, $2, $3, 1, 1, now())",
    )
    .bind(post.as_i64())
    .bind(feed_id.as_i64())
    .bind(user.as_i64())
    .execute(&db.owner)
    .await
    .unwrap();

    let (stop, server, bound_ms, _) = serve_and_wait_for_bind(cfg, &db).await;
    assert!(
        bound_ms > feed_id.unix_ms(),
        "serve started at {bound_ms} ms, before the time of the stored feed id ({} ms)",
        feed_id.unix_ms()
    );
    stop_serve(stop, server).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_refuses_a_clock_far_behind() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/ids/serve_refuses_a_clock_far_behind").await
    else {
        return;
    };
    let (cfg, root) = serve_config("far-behind");
    let ahead = IdGen::new(cfg.node_id)
        .unwrap()
        .next_id_at(unix_ms() + 3_600_000)
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs (id, kind, dedup_key, payload, state) \
         VALUES ($1, 'clock.probe', 'clock.probe', '{}'::jsonb, 2)",
    )
    .bind(ahead.as_i64())
    .execute(&db.owner)
    .await
    .unwrap();
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let options = sn_server::ServeOptions {
        clock_wait_limit: Some(sn_server::CLOCK_WAIT_LIMIT),
        bound: None,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        sn_server::serve_on(cfg, db.app.clone(), stopped, options),
    )
    .await
    .expect("serve refuses at once, without waiting an hour");
    let message = result.expect_err("serve refuses a stored id an hour ahead");
    assert!(
        message.contains("jobs.id") && message.contains("--wait-for-clock"),
        "{message}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Every bigint column that alone is a primary key or unique, and refers to no other table,
/// holds an identifier: each must be in `MINTED_IDS`, or named here with its reason.
const NOT_MINTED: &[(&str, &str, &str)] = &[(
    "_sqlx_migrations",
    "version",
    "the number of a migration file, written by sqlx",
)];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minted_id_columns_are_all_listed() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) = sn_db::testing::test_db("sn-server/ids/minted_id_columns_are_all_listed").await
    else {
        return;
    };
    let found: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT c.relname::text, a.attname::text \
         FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = i.indkey[0] \
         WHERE n.nspname = 'public' AND i.indisunique AND i.indnkeyatts = 1 \
           AND i.indpred IS NULL AND a.atttypid = 'int8'::regtype \
           AND NOT EXISTS (SELECT 1 FROM pg_constraint f \
                           WHERE f.contype = 'f' AND f.conrelid = c.oid \
                             AND a.attnum = ANY (f.conkey)) \
         ORDER BY 1, 2",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    let listed: Vec<(String, String)> = sn_server::ids::MINTED_IDS
        .iter()
        .map(|(t, c)| ((*t).to_owned(), (*c).to_owned()))
        .collect();
    let missing: Vec<&(String, String)> = found
        .iter()
        .filter(|f| !listed.contains(f) && !NOT_MINTED.iter().any(|n| f.0 == n.0 && f.1 == n.1))
        .collect();
    assert!(
        missing.is_empty(),
        "identifier columns missing from MINTED_IDS: {missing:?}"
    );
    let stale: Vec<&(String, String)> = listed.iter().filter(|l| !found.contains(l)).collect();
    assert!(
        stale.is_empty(),
        "MINTED_IDS names columns that are not identifiers: {stale:?}"
    );
}

/// `deploy/dev.toml` with both listeners on free ports and the blob store under `root`.
fn scratch_toml(root: &Path) -> PathBuf {
    let text = std::fs::read_to_string(dev_toml())
        .unwrap()
        .replace("127.0.0.1:8080", "127.0.0.1:0")
        .replace("127.0.0.1:9091", "127.0.0.1:0")
        .replace(
            "root = \"./var\"",
            &format!("root = '{}'", root.join("var").display()),
        )
        .replace("video_enabled = true", "video_enabled = false");
    let path = root.join("snd.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// Sends a JSON `POST path` from a foreign origin and returns the whole response as text.
///
/// The server answers a refused write without reading its body and closes. On some systems the
/// close with unread bytes resets the connection, and the reset can drop the response the client
/// had not read yet. That is the transport, not the answer, so a reset is retried on a fresh
/// connection; every other failure, and a response that is not a 403, still fails the test.
async fn foreign_post(addr: std::net::SocketAddr, path: &str) -> String {
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: test\r\nOrigin: https://evil.test\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let mut resets = 0;
    loop {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut buf = Vec::new();
        let sent = stream.write_all(request.as_bytes()).await;
        let read = match sent {
            Ok(()) => stream.read_to_end(&mut buf).await,
            Err(e) => Err(e),
        };
        match read {
            Ok(_) => return String::from_utf8_lossy(&buf).into_owned(),
            Err(e)
                if resets < 5
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::BrokenPipe
                    ) =>
            {
                resets += 1;
            }
            Err(e) => panic!("POST {path}: {e}"),
        }
    }
}

/// `n` paths drawn from `seed` by xorshift: even ones under `/api/v1/`, odd ones at the root,
/// each of one or two segments of 1 to 16 characters.
fn random_paths(seed: u64, n: usize) -> Vec<String> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_-";
    let mut state = seed | 1;
    let mut below = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % u64::try_from(limit).unwrap()).unwrap()
    };
    (0..n)
        .map(|i| {
            let mut path = if i % 2 == 0 {
                "/api/v1".to_owned()
            } else {
                String::new()
            };
            for _ in 0..=below(2) {
                path.push('/');
                for _ in 0..=below(16) {
                    path.push(char::from(CHARS[below(CHARS.len())]));
                }
            }
            path
        })
        .collect()
}

/// The server as `serve_on` runs it refuses a write from a foreign origin with 403 and a
/// request id, on a served path, on fixed paths no route serves and on 16 random paths, half
/// under `/api/v1/` and half at the root (`SN_PATH_SEED` replays a run; the seed is in every
/// failure). It samples and does not prove: code between the connection and the sealed
/// application that answered one fixed path neither listed here nor drawn would pass it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_refuses_foreign_origin_writes_on_every_path() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_refuses_foreign_origin_writes").await
    else {
        return;
    };
    let seed = std::env::var("SN_PATH_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            u64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
                    % u128::from(u64::MAX),
            )
            .unwrap()
        });
    let mut paths: Vec<String> = [
        "/api/v1/posts",
        "/api/v1/gate_write",
        "/nowhere",
        "/gate_write",
    ]
    .map(str::to_owned)
    .into();
    paths.extend(random_paths(seed, 16));
    let (cfg, root) = serve_config("origin");
    let (stop, server, _, addr) = serve_and_wait_for_bind(cfg, &db).await;
    for path in &paths {
        let response = foreign_post(addr, path).await;
        assert!(
            response.starts_with("HTTP/1.1 403"),
            "POST {path} (SN_PATH_SEED={seed}): {response}"
        );
        assert!(
            response.to_ascii_lowercase().contains("\r\nx-request-id: "),
            "POST {path} without a request id (SN_PATH_SEED={seed}): {response}"
        );
    }
    stop_serve(stop, server).await;
    let _ = std::fs::remove_dir_all(&root);
}

/// When the database drops the connection that holds the node lock, serve stops minting,
/// stops and fails within the check period and its stop, and a second serve can then start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_exits_when_its_node_lock_is_lost() {
    use sqlx::Connection;

    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_exits_when_its_node_lock_is_lost").await
    else {
        return;
    };
    let (cfg, root) = serve_config("lock-lost");
    let key = sn_server::ids::SERVE_LOCK_BASE + i64::from(cfg.node_id);
    let (stop, server, _, _) = serve_and_wait_for_bind(cfg.clone(), &db).await;

    // Advisory locks are per database: a process on another database of the same server, such
    // as a developer's `snd serve`, may hold the same key and must be left alone.
    let admin_url = std::env::var("SN_TEST_DATABASE_URL").unwrap();
    let mut bystander = sqlx::PgConnection::connect(&admin_url).await.unwrap();
    let elsewhere: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_lock($1) AND current_database() <> $2")
            .bind(key)
            .bind(&db.name)
            .fetch_one(&mut bystander)
            .await
            .unwrap();
    assert!(
        elsewhere,
        "the bystander could not hold the key on another database"
    );

    // The superuser ends the backend that holds the lock on the test database, as an operator or
    // a failover would.
    let mut admin = sqlx::PgConnection::connect(&admin_url).await.unwrap();
    let ended: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_locks \
         WHERE locktype = 'advisory' AND granted AND classid = 0 AND objid = $1::oid \
           AND objsubid = 1 \
           AND database = (SELECT oid FROM pg_database WHERE datname = $2)",
    )
    .bind(key)
    .bind(&db.name)
    .fetch_all(&mut admin)
    .await
    .unwrap();
    assert_eq!(
        ended,
        vec![true],
        "not exactly the lock's backend was ended"
    );
    let started = Instant::now();

    let budget =
        sn_server::LOCK_CHECK_EVERY + sn_server::POOL_CLOSE_LIMIT + Duration::from_secs(10);
    let ended = tokio::time::timeout(budget, server).await;
    let elapsed = started.elapsed();
    let _ = stop.send(true);
    let _ = admin.close().await;
    let bystander_alive = sqlx::query("SELECT 1")
        .execute(&mut bystander)
        .await
        .is_ok();
    let _ = bystander.close().await;
    assert!(bystander_alive, "a backend on another database was ended");
    let result = ended
        .unwrap_or_else(|_| panic!("serve kept running {budget:?} after its node lock was lost"))
        .unwrap();
    let error = result.expect_err("serve ended without an error after losing its node lock");
    assert!(error.contains("node lock"), "{error}");
    assert!(elapsed < budget, "{elapsed:?}");

    // The node id is free again: a second serve, on a pool of its own since the first closed
    // its pool, takes it and serves.
    let second = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_lazy_with(db.app.connect_options().as_ref().clone());
    let (stop, server, _, addr) = serve_pool_and_wait_for_bind(cfg, second).await;
    assert_eq!(
        status_line(addr, "/api/v1/healthz").await,
        "HTTP/1.1 200 OK"
    );
    stop_serve(stop, server).await;
    let _ = std::fs::remove_dir_all(&root);
}

/// A TCP relay in front of the database whose first connection, the one serve opens for its
/// node lock, can be frozen: from then on it passes no byte either way, as a suspended backend
/// or a network gone silent, so a query on it never returns. `held` is told when a byte is held.
struct Relay {
    addr: std::net::SocketAddr,
    frozen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    held: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(host: String, port: u16) -> Relay {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let frozen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = std::sync::Arc::new(tokio::sync::Notify::new());
        let (f, h) = (frozen.clone(), held.clone());
        let task = tokio::spawn(async move {
            // Dropped with the accept loop, which aborts every relayed connection.
            let mut conns = tokio::task::JoinSet::new();
            let mut first = true;
            while let Ok((mut client, _)) = listener.accept().await {
                let Ok(mut server) = TcpStream::connect((host.as_str(), port)).await else {
                    continue;
                };
                if std::mem::take(&mut first) {
                    let (client_read, client_write) = client.into_split();
                    let (server_read, server_write) = server.into_split();
                    conns.spawn(pump(client_read, server_write, f.clone(), h.clone()));
                    conns.spawn(pump(server_read, client_write, f.clone(), h.clone()));
                } else {
                    conns.spawn(async move {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    });
                }
            }
        });
        Relay {
            addr,
            frozen,
            held,
            task,
        }
    }

    /// A lazy pool like the test database's application pool, through this relay.
    fn pool(&self, db: &TestDb) -> sqlx::PgPool {
        let opts = db
            .app
            .connect_options()
            .as_ref()
            .clone()
            .host("127.0.0.1")
            .port(self.addr.port());
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(opts)
    }

    fn freeze(&self) {
        self.frozen.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Copies `from` to `to` until either ends, or forever holds what it read once `frozen` is set.
async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    frozen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    held: std::sync::Arc<tokio::sync::Notify>,
) {
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if frozen.load(std::sync::atomic::Ordering::SeqCst) {
            held.notify_one();
            std::future::pending::<()>().await;
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// Starts serve with its database behind a relay, and returns it with the relay.
async fn serve_behind_relay(
    cfg: Config,
    db: &TestDb,
) -> (
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<Result<(), String>>,
    Relay,
) {
    let opts = db.app.connect_options();
    let relay = Relay::start(opts.get_host().to_owned(), opts.get_port()).await;
    let pool = relay.pool(db);
    let (stop, server, _, _) = serve_pool_and_wait_for_bind(cfg, pool).await;
    (stop, server, relay)
}

/// A lock check that never returns, as on a suspended backend, counts as a lost lock: serve
/// stops minting and fails within two check periods and its stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_exits_when_its_node_lock_check_hangs() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_exits_when_its_node_lock_check_hangs").await
    else {
        return;
    };
    let (cfg, root) = serve_config("lock-hung");
    let (stop, server, relay) = serve_behind_relay(cfg, &db).await;
    relay.freeze();
    let started = Instant::now();

    let budget =
        sn_server::LOCK_CHECK_EVERY * 2 + sn_server::POOL_CLOSE_LIMIT + Duration::from_secs(10);
    let ended = tokio::time::timeout(budget, server).await;
    let elapsed = started.elapsed();
    let _ = stop.send(true);
    drop(relay);
    let result = ended
        .unwrap_or_else(|_| panic!("serve kept running {budget:?} after its lock check hung"))
        .unwrap();
    let error = result.expect_err("serve ended without an error after its lock check hung");
    assert!(error.contains("node lock"), "{error}");
    eprintln!("serve exited {elapsed:?} after the lock connection froze");
    let _ = std::fs::remove_dir_all(&root);
}

/// A stop while the lock check hangs is honoured at once, not after the check ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_stops_at_once_during_a_hung_lock_check() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_stops_at_once_during_a_hung_lock_check").await
    else {
        return;
    };
    let (cfg, root) = serve_config("lock-hung-stop");
    let (stop, server, relay) = serve_behind_relay(cfg, &db).await;
    relay.freeze();
    tokio::time::timeout(
        sn_server::LOCK_CHECK_EVERY + Duration::from_secs(5),
        relay.held.notified(),
    )
    .await
    .expect("the lock check reaches the frozen connection");
    let started = Instant::now();
    let _ = stop.send(true);

    let budget = Duration::from_secs(3);
    let ended = tokio::time::timeout(budget, server).await;
    let elapsed = started.elapsed();
    drop(relay);
    let result = ended
        .unwrap_or_else(|_| {
            panic!("serve kept running {budget:?} after a stop during a hung lock check")
        })
        .unwrap();
    assert_eq!(result, Ok(()), "a stop is not a lost lock");
    eprintln!("serve stopped {elapsed:?} after the stop");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_exits_past_a_statement_blocked_on_a_lock() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_exits_past_a_statement_blocked_on_a_lock")
            .await
    else {
        return;
    };
    let (cfg, root) = serve_config("blocked");
    let node_lock = sn_server::ids::SERVE_LOCK_BASE + i64::from(cfg.node_id);
    // Another session holds a lock that a statement on the serving pool then waits for.
    let key = 4_242_001_i64;
    let mut holder = db.owner.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .unwrap();
    let (stop, server, _, _) = serve_and_wait_for_bind(cfg, &db).await;
    let pool = db.app.clone();
    let blocked = tokio::spawn(async move {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&pool)
            .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !blocked.is_finished(),
        "the statement did not wait for the lock"
    );

    let started = Instant::now();
    let _ = stop.send(true);
    // No request is in flight, so the drain ends at once and only the pool bound remains.
    let budget = sn_server::POOL_CLOSE_LIMIT + Duration::from_secs(3);
    let ended = tokio::time::timeout(budget + Duration::from_secs(10), server).await;
    let elapsed = started.elapsed();
    // The node lock went with its own connection.
    let node_free: Option<bool> = if ended.is_ok() {
        Some(
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(node_lock)
                .fetch_one(&mut *holder)
                .await
                .unwrap(),
        )
    } else {
        None
    };
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut *holder)
        .await
        .unwrap();
    drop(holder);
    let _ = blocked.await;
    assert!(
        ended.is_ok() && elapsed < budget,
        "serve ended after {elapsed:?} (or not at all), past the pool close bound of {budget:?}"
    );
    ended.unwrap().unwrap().unwrap();
    assert_eq!(node_free, Some(true), "the node lock outlived serve");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_node_lock_refuses_a_second_process() {
    let _slot = SLOT.acquire().await.unwrap();
    let Some(db) =
        sn_db::testing::test_db("sn-server/ids/serve_node_lock_refuses_a_second_process").await
    else {
        return;
    };
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("node-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = scratch_toml(&root);
    let spawn = || {
        Command::new(env!("CARGO_BIN_EXE_snd"))
            .args(["serve", "--config"])
            .arg(&config)
            .env("SND_DATABASE_URL", app_url(&db))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut first = spawn();
    let first_out = first.stdout.take().unwrap();
    // The first process logs `serving` once it holds the lock and listens.
    let serving = tokio::task::spawn_blocking(move || {
        use std::io::BufRead;
        std::io::BufReader::new(first_out)
            .lines()
            .map_while(Result::ok)
            .any(|line| line.contains("\"serving\""))
    });
    let serving = tokio::time::timeout(Duration::from_secs(60), serving)
        .await
        .expect("the first snd serve starts within 60 s")
        .unwrap();
    assert!(serving, "the first snd serve ended before serving");

    let mut second = spawn();
    let deadline = Instant::now() + Duration::from_secs(60);
    let exited = loop {
        if second.try_wait().unwrap().is_some() {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // Stops both processes by their own handles, whatever the assertions below say.
    let _ = first.kill();
    let _ = first.wait();
    if !exited {
        let _ = second.kill();
    }
    let out = second.wait_with_output().unwrap();
    assert!(
        exited,
        "the second snd serve kept running instead of exiting"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}{stderr}");
    // Said once, as a JSON line of the log on stdout; nothing on stderr.
    let said: Vec<&str> = stdout
        .lines()
        .filter(|line| line.contains("another snd serve holds node_id"))
        .collect();
    assert!(
        said.len() == 1 && said[0].starts_with('{'),
        "stdout: {stdout}"
    );
    assert!(
        !stderr.contains("another snd serve holds node_id"),
        "printed twice, on stderr too: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// `serve_on` is public, so the rule for the operator's details lives in it and not only in the
/// command: a production node without them is refused before anything is bound or opened.
#[tokio::test]
async fn serve_on_refuses_a_production_node_without_operator_details() {
    let (mut cfg, _root) = serve_config("serve-operator");
    cfg.environment = sn_core::Environment::Production;
    let pool = sqlx::PgPool::connect_lazy("postgres://snd_app@127.0.0.1:1/snd").unwrap();
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let options = sn_server::ServeOptions {
        clock_wait_limit: None,
        bound: None,
    };
    let err = sn_server::serve_on(cfg, pool, stopped, options)
        .await
        .unwrap_err();
    assert!(err.contains("operator.name"), "{err}");
    assert!(err.contains("not published"), "{err}");
}
