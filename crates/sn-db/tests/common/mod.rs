#![allow(
    dead_code,
    reason = "each test file uses its own part of these helpers"
)]

use std::process::{Command, Output};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The superuser URL the tests run against, or `None` when the database tests are skipped.
pub fn su_url() -> Option<String> {
    std::env::var("SN_TEST_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
}

/// Connection options for the cluster of `SN_TEST_DATABASE_URL`, as `user` on `database`.
pub fn options(user: &str, password: &str, database: &str) -> PgConnectOptions {
    let url = su_url().expect("SN_TEST_DATABASE_URL is set");
    PgConnectOptions::from_str(&url)
        .expect("SN_TEST_DATABASE_URL parses")
        .username(user)
        .password(password)
        .database(database)
}

/// A superuser pool on `database`.
pub async fn su_pool(database: &str) -> PgPool {
    let url = su_url().expect("SN_TEST_DATABASE_URL is set");
    let opts = PgConnectOptions::from_str(&url)
        .expect("SN_TEST_DATABASE_URL parses")
        .database(database);
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await
        .expect("superuser connects")
}

/// The SQLSTATE of a database error, if it is one.
pub fn sqlstate(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db) => db.code().map(|c| c.into_owned()),
        _ => None,
    }
}

/// Eight random hex digits, for throwaway names that start with `sn_` or `snd_`.
pub fn random_hex() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("random bytes");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Runs this test binary again with only the ignored helper `test` selected, its output not
/// captured, and `SN_DB_CHILD` set to `role` so the helper knows its parent started it.
pub fn child(test: &str, role: &str, without_db: bool) -> Command {
    let mut cmd = Command::new(std::env::current_exe().expect("test binary path"));
    cmd.args([
        test,
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("SN_DB_CHILD", role);
    if without_db {
        cmd.env_remove("SN_TEST_DATABASE_URL")
            .env_remove("SN_REQUIRE_DB");
    }
    cmd
}

/// True in a child process started by `child` with this role.
pub fn is_child(role: &str) -> bool {
    std::env::var("SN_DB_CHILD").as_deref() == Ok(role)
}

/// Stdout and stderr of a finished child, for assertion messages.
pub fn describe(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Log output captured from `tracing`, sqlx's logs included.
#[derive(Clone, Default)]
pub struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

/// Captures every event at TRACE and above for the rest of the process. A global subscriber
/// sees every thread, so the capture runs in a child process started by `child`, where no
/// other test shares it.
pub fn capture_logs() -> Captured {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");
    captured
}

/// Runs the ignored helper `test` in a child process and fails unless it ran and passed.
pub fn run_child(test: &str, role: &str) {
    let out = child(test, role, false).output().expect("child runs");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{}",
        describe(&out)
    );
}
