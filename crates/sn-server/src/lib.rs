//! The commands of `snd` other than the three sandbox modes, which `main` hands over first
//! (DESIGN 4.2.17).

pub mod http;
pub mod ids;
pub mod logging;

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use sn_core::{Config, Role};
use tokio::net::TcpListener;
use tokio::sync::watch;

const USAGE: &str = "usage: snd --version
       snd serve --config <path> [--wait-for-clock]
       snd migrate --config <path>
       snd media-worker <confinement arguments>
       snd confine <confinement arguments> -- <program> [arguments]
       snd confine-probe <confinement arguments>
       snd admin bootstrap [--superuser-url-file <file>] --database <name> --owner-password-file <file> --app-password-file <file>
           (the superuser URL is the first line of --superuser-url-file, else SND_SUPERUSER_URL)
       snd admin grant-role --config <path> --username <name> --role moderator|admin|user
       snd admin create-invites --config <path> --count <n>
       snd admin verify-audit --config <path>
       snd admin accept-audit-log --config <path> --by <name>";

/// How long `serve` waits for the hub's sockets before the HTTP drain: a socket task ends at
/// most `CLOSE_GRACE` plus `DRAIN_LIMIT` plus `ON_DISCONNECT_TIMEOUT` of sn-hub after it is
/// told to close, 11 s.
pub const HUB_CLOSE_LIMIT: Duration = Duration::from_secs(11);
/// How long `serve` waits for the background tasks after the connections have closed: the job
/// runner drains for up to 30 s and waits up to 30 s more for jobs it dropped
/// (`sn_jobs::SHUTDOWN_DRAIN_LIMIT` twice), plus a margin; the flushers' last flushes (at most
/// 10 s each) run beside it.
const BACKGROUND_STOP_LIMIT: Duration = Duration::from_secs(70);
/// How long `serve` waits for the pool to close after the background tasks: a connection
/// still held by a statement blocked on a lock is left behind, and the process exits with it.
/// The hub's sockets (11 s), requests (30 s), background tasks (70 s), this bound and
/// `RUNTIME_STOP_LIMIT` (3 s) sum to 119 s, under the unit's `TimeoutStopSec=120`.
pub const POOL_CLOSE_LIMIT: Duration = Duration::from_secs(5);
/// How long the runtime waits at the exit for blocking work still running (a media probe, a
/// file read); what is left then ends with the process.
pub const RUNTIME_STOP_LIMIT: Duration = Duration::from_secs(3);
/// How often `serve` checks the connection that holds its node lock (design choice), and how
/// long one check may take: ids can be minted without the lock for at most two periods after
/// the database drops that connection or stops answering on it.
pub const LOCK_CHECK_EVERY: Duration = Duration::from_secs(5);
/// Connections a command line pool opens at most.
const CLI_CONNECTIONS: u32 = 2;

enum Cmd {
    Version,
    Serve {
        config: PathBuf,
        wait_for_clock: bool,
    },
    Migrate(PathBuf),
    Bootstrap {
        /// The file whose first line is the superuser URL; None reads `SUPERUSER_URL_ENV`.
        superuser_url_file: Option<PathBuf>,
        database: String,
        owner_password_file: PathBuf,
        app_password_file: PathBuf,
    },
    GrantRole {
        config: PathBuf,
        username: String,
        role: Role,
    },
    CreateInvites {
        config: PathBuf,
        count: u32,
    },
    VerifyAudit(PathBuf),
    AcceptAuditLog {
        config: PathBuf,
        by: String,
    },
}

/// Runs the command `args` names (without the program name). Exit code 2 with the usage text
/// for arguments it cannot parse, 1 for a command that fails.
pub fn run(args: &[OsString]) -> ExitCode {
    let Some(cmd) = parse(args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if let Cmd::Version = cmd {
        println!(
            "{} snd {} AGPL-3.0",
            sn_core::PRODUCT_NAME,
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let serving = matches!(cmd, Cmd::Serve { .. });
    let done = match on_runtime(execute(cmd)) {
        Ok(done) => done,
        Err(e) => {
            eprintln!("snd: starting the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Said once: `serve` with its logger installed says it as a line of its log on
            // stdout; the other commands, and a serve whose configuration did not load, on
            // stderr.
            if serving && tracing::dispatcher::has_been_set() {
                tracing::error!(error = %e, "snd failed");
            } else {
                eprintln!("snd: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Runs `work` to its end on a new multi thread runtime, then shuts the runtime down, waiting at
/// most `RUNTIME_STOP_LIMIT` for blocking work still running: dropping it would wait for that
/// work without a bound.
fn on_runtime<T>(work: impl Future<Output = T>) -> std::io::Result<T> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let out = runtime.block_on(work);
    runtime.shutdown_timeout(RUNTIME_STOP_LIMIT);
    Ok(out)
}

/// The command, or None for arguments that name none.
fn parse(args: &[OsString]) -> Option<Cmd> {
    let args: Vec<&str> = args.iter().map(|a| a.to_str()).collect::<Option<_>>()?;
    let (head, rest) = match args.as_slice() {
        ["admin", sub, rest @ ..] => (*sub, rest),
        [cmd, rest @ ..] => (*cmd, rest),
        [] => return None,
    };
    let admin = args.first() == Some(&"admin");
    let flags = Flags::parse(rest)?;
    let cmd = match (admin, head) {
        (false, "--version") => flags.done(Cmd::Version)?,
        (false, "serve") => {
            let cmd = Cmd::Serve {
                config: flags.path("--config")?,
                wait_for_clock: flags.switch("--wait-for-clock"),
            };
            flags.done(cmd)?
        }
        (false, "migrate") => {
            let config = flags.path("--config")?;
            flags.done(Cmd::Migrate(config))?
        }
        (true, "bootstrap") => {
            let cmd = Cmd::Bootstrap {
                superuser_url_file: flags.path("--superuser-url-file"),
                database: flags.text("--database")?,
                owner_password_file: flags.path("--owner-password-file")?,
                app_password_file: flags.path("--app-password-file")?,
            };
            flags.done(cmd)?
        }
        (true, "grant-role") => {
            let role = match flags.text("--role")?.as_str() {
                "user" => Role::User,
                "moderator" => Role::Moderator,
                "admin" => Role::Admin,
                _ => return None,
            };
            let cmd = Cmd::GrantRole {
                config: flags.path("--config")?,
                username: flags.text("--username")?,
                role,
            };
            flags.done(cmd)?
        }
        (true, "create-invites") => {
            let cmd = Cmd::CreateInvites {
                config: flags.path("--config")?,
                count: flags.text("--count")?.parse().ok()?,
            };
            flags.done(cmd)?
        }
        (true, "verify-audit") => {
            let config = flags.path("--config")?;
            flags.done(Cmd::VerifyAudit(config))?
        }
        (true, "accept-audit-log") => {
            let cmd = Cmd::AcceptAuditLog {
                config: flags.path("--config")?,
                by: flags.text("--by")?,
            };
            flags.done(cmd)?
        }
        _ => return None,
    };
    Some(cmd)
}

/// `--name value` pairs and the switches of `SWITCHES`, each name at most once, each read
/// exactly once.
struct Flags<'a> {
    pairs: std::cell::RefCell<Vec<(&'a str, &'a str)>>,
}

/// Flags that take no value.
const SWITCHES: &[&str] = &["--wait-for-clock"];

impl<'a> Flags<'a> {
    fn parse(rest: &[&'a str]) -> Option<Flags<'a>> {
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        let mut items = rest.iter();
        while let Some(name) = items.next() {
            if SWITCHES.contains(name) {
                if pairs.iter().any(|(n, _)| n == name) {
                    return None;
                }
                pairs.push((name, ""));
                continue;
            }
            let value = items.next()?;
            if !name.starts_with("--") || pairs.iter().any(|(n, _)| n == name) {
                return None;
            }
            pairs.push((name, value));
        }
        Some(Flags {
            pairs: std::cell::RefCell::new(pairs),
        })
    }

    fn text(&self, name: &str) -> Option<String> {
        let mut pairs = self.pairs.borrow_mut();
        let at = pairs.iter().position(|(n, _)| *n == name)?;
        Some(pairs.remove(at).1.to_owned())
    }

    /// Whether the switch `name` was given.
    fn switch(&self, name: &str) -> bool {
        self.text(name).is_some()
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        self.text(name).map(PathBuf::from)
    }

    /// `cmd` when every flag was read, None when one was not asked for.
    fn done(self, cmd: Cmd) -> Option<Cmd> {
        self.pairs.borrow().is_empty().then_some(cmd)
    }
}

async fn execute(cmd: Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Version => Ok(()),
        Cmd::Serve {
            config,
            wait_for_clock,
        } => serve(load(&config, logging::Sink::Stdout)?, wait_for_clock).await,
        Cmd::Migrate(path) => migrate(load(&path, logging::Sink::Stderr)?).await,
        Cmd::Bootstrap {
            superuser_url_file,
            database,
            owner_password_file,
            app_password_file,
        } => {
            plain_logging();
            let superuser_url = superuser_url(superuser_url_file.as_deref())?;
            bootstrap(
                &superuser_url,
                &database,
                &owner_password_file,
                &app_password_file,
            )
            .await
        }
        Cmd::GrantRole {
            config,
            username,
            role,
        } => grant_role(load(&config, logging::Sink::Stderr)?, &username, role).await,
        Cmd::CreateInvites { config, count } => {
            create_invites(load(&config, logging::Sink::Stderr)?, count).await
        }
        Cmd::VerifyAudit(config) => verify_audit(load(&config, logging::Sink::Stderr)?).await,
        Cmd::AcceptAuditLog { config, by } => {
            accept_audit_log(&load(&config, logging::Sink::Stderr)?, &by)
        }
    }
}

/// Reads the configuration and installs its logger, writing to `sink`.
fn load(path: &Path, sink: logging::Sink) -> Result<Config, String> {
    let cfg = Config::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
    logging::init(&cfg.log, sink)?;
    Ok(cfg)
}

/// The text logger at level info, for the one command that has no configuration.
fn plain_logging() {
    let _ = logging::init(
        &sn_core::LogConfig {
            level: "info".to_owned(),
            json: false,
        },
        logging::Sink::Stderr,
    );
}

/// How far ahead of this clock the largest stored id may be before `serve` refuses to start
/// rather than wait (design choice): a minute covers a clock stepped back by NTP; more means a
/// clock that is wrong, which an operator should see before the service hangs.
pub const CLOCK_WAIT_LIMIT: Duration = Duration::from_secs(60);

/// `snd serve`: runs `serve_on` until SIGTERM or Ctrl-C. `wait_for_clock` lifts the limit on
/// how far ahead the largest stored id may be.
async fn serve(cfg: Config, wait_for_clock: bool) -> Result<(), String> {
    // Refused here too, so a refusal does not wait for the database; `serve_on` is the one that
    // says the warning of a development node.
    cfg.operator_check()?;
    let pool = sn_db::connect(&cfg.database.url, &cfg.database)
        .await
        .map_err(|e| format!("connecting to the database: {e}"))?;
    let (stop, stopped) = watch::channel(false);
    tokio::spawn(async move {
        stop_signal().await;
        tracing::info!("stop requested");
        let _ = stop.send(true);
    });
    let options = ServeOptions {
        clock_wait_limit: (!wait_for_clock).then_some(CLOCK_WAIT_LIMIT),
        bound: None,
    };
    serve_on(cfg, pool, stopped, options).await
}

/// What `serve_on` takes besides the configuration.
#[derive(Default)]
pub struct ServeOptions {
    /// Refuse to start when the largest stored id is further ahead than this; None waits.
    pub clock_wait_limit: Option<Duration>,
    /// Receives the addresses of the application and metrics listeners once they are bound.
    pub bound: Option<tokio::sync::oneshot::Sender<(SocketAddr, SocketAddr)>>,
}

/// Takes the node lock, waits until the clock passes every stored id, binds `http.listen` and
/// `http.metrics_listen`, builds the application and serves it until `stop` turns true, then
/// ends the counter streams, closes the hub's sockets, lets requests in flight finish, stops
/// the background tasks, then closes the pool and releases the node lock, both within
/// `POOL_CLOSE_LIMIT`. The listeners are bound only after
/// the wait, so no connection waits in a backlog while the clock catches up.
pub async fn serve_on(
    cfg: Config,
    pool: sqlx::PgPool,
    mut stop: watch::Receiver<bool>,
    options: ServeOptions,
) -> Result<(), String> {
    // Before anything is taken, bound or opened: a production node without the operator's
    // details does not start; a development node says so once and goes on. The rule is here, not
    // in the command, so no way of starting a server skips it.
    if let Some(warning) = cfg.operator_check()? {
        tracing::warn!("{warning}");
    }
    let node_id = cfg.node_id;
    let mut lock = ids::serve_lock(&pool, cfg.node_id)
        .await
        .map_err(|e| format!("taking the lock of node_id {}: {e}", cfg.node_id))?
        .ok_or_else(|| {
            format!(
                "another snd serve holds node_id {} on this database (advisory lock {}); \
                 one process per node id",
                cfg.node_id,
                ids::SERVE_LOCK_BASE + i64::from(cfg.node_id)
            )
        })?;
    let result = async {
        tokio::select! {
            waited = ids::wait_for_clock(&pool, options.clock_wait_limit) => {
                let waited = waited.map_err(|e| e.to_string())?;
                if !waited.is_zero() {
                    let waited_ms = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
                    tracing::info!(waited_ms, "the clock passed the largest stored id");
                }
            }
            _ = stop.wait_for(|stopped| *stopped) => return Ok(()),
        }
        let app = TcpListener::bind(cfg.http.listen)
            .await
            .map_err(|e| format!("binding {}: {e}", cfg.http.listen))?;
        let metrics = TcpListener::bind(cfg.http.metrics_listen)
            .await
            .map_err(|e| format!("binding {}: {e}", cfg.http.metrics_listen))?;
        let (app_addr, metrics_addr) = (
            app.local_addr().map_err(|e| e.to_string())?,
            metrics.local_addr().map_err(|e| e.to_string())?,
        );
        tracing::info!(listen = %app_addr, metrics = %metrics_addr, "listening");
        if let Some(bound) = options.bound {
            let _ = bound.send((app_addr, metrics_addr));
        }
        let limits = http::Limits {
            header_read: http::HEADER_READ_TIMEOUT,
            drain: http::DRAIN_LIMIT,
            max_connections: cfg.http.max_connections,
            write_stall: http::WRITE_STALL_TIMEOUT,
        };
        let built = sn_api::build(cfg, pool.clone()).await?;
        // The listeners stop on `stop` or when the node lock is lost.
        let (stop_listeners, listeners_stopped) = watch::channel(false);
        let app_task = tokio::spawn(http::serve(
            app,
            built.app.into_service(),
            limits,
            listeners_stopped.clone(),
        ));
        let metrics_task = tokio::spawn(http::serve(
            metrics,
            built.metrics_app,
            limits,
            listeners_stopped,
        ));
        tracing::info!("serving");
        let lost = watch_lock(&mut lock, &mut stop).await;
        if lost {
            // No id is minted from here on: another process may take this node id now.
            built.ids.halt();
            tracing::error!(
                node_id,
                "the connection holding the node lock was lost; stopping without minting ids"
            );
        }
        // The counter streams end first, so the drain does not wait out their 10 minutes; then
        // the hub's sockets, which an upgrade took out of the drain.
        built.state.social.end_streams();
        let left = built.state.hub.close_all(HUB_CLOSE_LIMIT).await;
        if left > 0 {
            tracing::warn!(
                sockets = left,
                "sockets still open after the hub's close limit"
            );
        }
        let _ = stop_listeners.send(true);
        let _ = app_task.await;
        let _ = metrics_task.await;
        let _ = built.shutdown.send(true);
        let background = futures_join(built.background);
        if tokio::time::timeout(BACKGROUND_STOP_LIMIT, background)
            .await
            .is_err()
        {
            tracing::warn!("background tasks still running after the stop limit were left behind");
        }
        if lost {
            return Err(format!(
                "lost the node lock of node_id {node_id}; stopped so no id is minted twice"
            ));
        }
        Ok(())
    }
    .await;
    // A connection held by a statement blocked on a lock would keep `close` waiting until the
    // lock goes, and a lock connection that no longer answers would keep its release waiting;
    // past the bound both are left to end with the process, and the node lock with them.
    let closed = tokio::time::timeout(POOL_CLOSE_LIMIT, async move {
        pool.close().await;
        lock.release().await;
    })
    .await;
    if closed.is_err() {
        tracing::warn!("database connections still in use after the pool close limit were left");
    }
    tracing::info!("stopped");
    result
}

/// Waits until `stop` turns true, false, or until the node lock's connection is gone, true,
/// checking it every `LOCK_CHECK_EVERY`.
async fn watch_lock(lock: &mut ids::NodeLock, stop: &mut watch::Receiver<bool>) -> bool {
    let mut ticks = tokio::time::interval(LOCK_CHECK_EVERY);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick completes at once; the lock was just taken.
    ticks.tick().await;
    loop {
        // The watch guard `wait_for` returns is not Send, so no branch awaits inside select.
        let check = tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => false,
            _ = ticks.tick() => true,
        };
        if !check {
            return false;
        }
        // A backend that no longer answers (suspended, or behind a network gone silent) would
        // hold the check, and the stop with it, for as long as it stays silent; no statement
        // timeout fires then. A check that does not answer within a period counts as lost.
        let held = tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => None,
            held = tokio::time::timeout(LOCK_CHECK_EVERY, lock.held()) => Some(held),
        };
        match held {
            None => return false,
            Some(Ok(true)) => {}
            Some(_) => return true,
        }
    }
}

/// Waits for every task in turn; a task that panicked is logged.
async fn futures_join(tasks: Vec<tokio::task::JoinHandle<()>>) {
    for task in tasks {
        if let Err(e) = task.await {
            tracing::error!(error = %e, "a background task failed");
        }
    }
}

/// Resolves on Ctrl-C, and on Unix also on SIGTERM, which systemd sends to stop the service.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "SIGTERM cannot be watched; stopping on Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// `snd migrate`: runs every migration as the owner login role. It refuses to run without
/// `database.migrate_url`, so it never falls back to the application role.
async fn migrate(cfg: Config) -> Result<(), String> {
    let url = cfg.database.migrate_url.as_deref().ok_or(
        "database.migrate_url is not set (or SND_MIGRATE_DATABASE_URL); snd migrate runs as the owner role only",
    )?;
    let pool = cli_pool(url, &cfg).await?;
    let migrated = sn_db::migrate(&pool).await.map_err(|e| migrate_error(&e));
    pool.close().await;
    migrated?;
    println!("migrations applied");
    Ok(())
}

/// What `snd migrate` says about a migration that failed. A database that holds a migration this
/// binary lacks was migrated by a newer release (or by a branch): sqlx refuses it, and the
/// bare "was previously applied but is missing" does not say what to do.
fn migrate_error(e: &sqlx::migrate::MigrateError) -> String {
    match e {
        sqlx::migrate::MigrateError::VersionMissing(version) => format!(
            "migrating: the database holds migration {version}, which this snd does not have, so it \
             was migrated by a newer release; nothing was changed. Run the release that brought \
             migration {version}, or restore a backup older than it"
        ),
        other => format!("migrating: {other}"),
    }
}

/// `snd admin bootstrap`: creates the roles and the database when missing (DESIGN 4.3.0).
async fn bootstrap(
    superuser_url: &str,
    database: &str,
    owner_password_file: &Path,
    app_password_file: &Path,
) -> Result<(), String> {
    let owner_password = read_password(owner_password_file)?;
    let app_password = read_password(app_password_file)?;
    let superuser = sqlx::postgres::PgPoolOptions::new()
        .max_connections(CLI_CONNECTIONS)
        .connect(superuser_url)
        .await
        .map_err(|e| format!("connecting as the superuser: {e}"))?;
    let done = async {
        let owner: Option<String> = sqlx::query_scalar(
            "SELECT pg_get_userbyid(datdba)::text FROM pg_database WHERE datname = $1",
        )
        .bind(database)
        .fetch_optional(&superuser)
        .await
        .map_err(|e| format!("reading the owner of database {database}: {e}"))?;
        if let Some(owner) = owner.filter(|o| o != "sn_owner") {
            return Err(format!(
                "database {database} exists, owned by {owner}, not sn_owner; \
                 bootstrap changed nothing"
            ));
        }
        let existing: Vec<String> = sqlx::query_scalar(
            "SELECT rolname::text FROM pg_roles WHERE rolname IN ('snd_owner', 'snd_app') \
             ORDER BY rolname",
        )
        .fetch_all(&superuser)
        .await
        .map_err(|e| format!("reading the roles: {e}"))?;
        for role in &existing {
            println!("role {role} exists; its password is unchanged");
        }
        sn_db::roles::ensure_roles(
            &superuser,
            "snd_owner",
            &owner_password,
            "snd_app",
            &app_password,
        )
        .await
        .map_err(|e| format!("creating the roles: {e}"))?;
        sn_db::roles::ensure_database(&superuser, database)
            .await
            .map_err(|e| format!("creating database {database}: {e}"))
    }
    .await;
    superuser.close().await;
    done?;
    println!("roles snd_owner and snd_app and database {database} are in place");
    Ok(())
}

/// The environment variable `snd admin bootstrap` reads the superuser URL from when no
/// `--superuser-url-file` is given. The URL holds a password, so it is never an argument, which
/// any user of the machine could read in the process list.
const SUPERUSER_URL_ENV: &str = "SND_SUPERUSER_URL";

/// The superuser URL: the first line of `file`, or else `SUPERUSER_URL_ENV`.
fn superuser_url(file: Option<&Path>) -> Result<String, String> {
    if let Some(file) = file {
        return read_password(file);
    }
    match std::env::var(SUPERUSER_URL_ENV) {
        Ok(url) if !url.is_empty() => Ok(url),
        _ => Err(format!(
            "no superuser URL: give --superuser-url-file <file> or set {SUPERUSER_URL_ENV}"
        )),
    }
}

/// The first line of a password file, without its line ending. An empty one is refused.
fn read_password(path: &Path) -> Result<String, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let password = text.lines().next().unwrap_or_default().to_owned();
    if password.is_empty() {
        return Err(format!("{} holds no password", path.display()));
    }
    Ok(password)
}

/// `snd admin grant-role`, under the CLI lock, since it writes an audit row.
async fn grant_role(cfg: Config, username: &str, role: Role) -> Result<(), String> {
    with_cli_accounts(&cfg, |accounts| async move {
        let user_id = accounts
            .id_by_username(username)
            .await
            .map_err(|e| format!("finding {username}: {e}"))?
            .ok_or_else(|| format!("no user named {username}"))?;
        accounts
            .grant_role(user_id, role)
            .await
            .map_err(|e| format!("granting the role: {e}"))?;
        println!("{username} now has role {role:?}");
        Ok(())
    })
    .await
}

/// `snd admin create-invites`: prints one code per line, under the CLI lock.
async fn create_invites(cfg: Config, count: u32) -> Result<(), String> {
    with_cli_accounts(&cfg, |accounts| async move {
        let codes = accounts
            .create_invites(count)
            .await
            .map_err(|e| format!("creating invites: {e}"))?;
        for code in codes {
            println!("{code}");
        }
        Ok(())
    })
    .await
}

/// Runs `work` with an `Accounts` minting ids as `cli_node_id`, holding that node's CLI lock
/// from before the first id until after the last (DESIGN 4.2.1).
async fn with_cli_accounts<F, Fut>(cfg: &Config, work: F) -> Result<(), String>
where
    F: FnOnce(sn_accounts::Accounts) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let lock = ids::cli_lock(&cfg.database.url, cfg.cli_node_id)
        .await
        .map_err(|e| format!("taking the lock of cli_node_id {}: {e}", cfg.cli_node_id))?;
    let pool = cli_pool(&cfg.database.url, cfg).await?;
    let result = async {
        let ids = std::sync::Arc::new(
            sn_core::IdGen::new(cfg.cli_node_id).map_err(|e| format!("cli_node_id: {e}"))?,
        );
        let accounts = sn_accounts::Accounts::new(
            pool.clone(),
            ids,
            &cfg.auth,
            sn_core::RateLimiter::new(&cfg.limits),
            &cfg.storage.public_media_prefix,
            sn_core::Metrics::new(),
        )?;
        work(accounts).await
    }
    .await;
    pool.close().await;
    lock.release().await;
    result
}

/// `snd admin verify-audit`: checks the audit chain; a broken chain fails the command.
async fn verify_audit(cfg: Config) -> Result<(), String> {
    let pool = cli_pool(&cfg.database.url, &cfg).await?;
    let status = sn_db::audit::verify_chain(&pool).await;
    pool.close().await;
    match status.map_err(|e| format!("reading the audit log: {e}"))? {
        sn_db::audit::ChainStatus::Intact { rows } => {
            println!("audit chain intact: {rows} rows");
            Ok(())
        }
        sn_db::audit::ChainStatus::Broken { first_bad_id } => {
            Err(format!("audit chain broken at row {first_bad_id}"))
        }
    }
}

/// The longest name `snd admin accept-audit-log --by` takes: the verification logs the first line
/// of the accept file cut at 200 characters, and this line starts with the name.
const ACCEPTER_MAX: usize = 100;

/// `snd admin accept-audit-log`: writes `audit_anchor.accept` beside the anchor under
/// `storage.root`, the step of the runbook of DESIGN 4.3.1. The next `audit.verify` logs its first
/// line at error level, anchors the log as found when its chain verifies and removes the file; a
/// log whose chain does not verify is never accepted. It touches no database and runs nothing
/// by itself: the operator checks first why the log has no anchor.
fn accept_audit_log(cfg: &Config, by: &str) -> Result<(), String> {
    let name = by.trim();
    if name.is_empty() || name.chars().count() > ACCEPTER_MAX || name.chars().any(char::is_control)
    {
        return Err(format!(
            "--by names who accepts: 1 to {ACCEPTER_MAX} characters on one line"
        ));
    }
    let root = &cfg.storage.root;
    if !root.is_dir() {
        return Err(format!(
            "storage.root {} is not a folder; the anchor lives there",
            root.display()
        ));
    }
    let path = root.join(sn_safety::ACCEPT_FILE);
    let at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|e| format!("reading the clock: {e}"))?;
    let line = format!("{name}: accepted with snd admin accept-audit-log at {at}\n");
    // `create_new`: a file waiting for its verification is not replaced, so the line the
    // verification will log is the one of whoever wrote it first.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "{} exists: the next audit.verify has not read it yet",
                    path.display()
                )
            } else {
                format!("writing {}: {e}", path.display())
            }
        })?;
    std::io::Write::write_all(&mut file, line.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("writing {}: {e}", path.display()))?;
    println!(
        "wrote {}; the next audit.verify accepts the log as found if its chain verifies",
        path.display()
    );
    Ok(())
}

/// A small pool with the configured timeouts, for one command.
async fn cli_pool(url: &str, cfg: &Config) -> Result<sqlx::PgPool, String> {
    let mut db = cfg.database.clone();
    db.max_connections = db.max_connections.min(CLI_CONNECTIONS);
    sn_db::connect(url, &db)
        .await
        .map_err(|e| format!("connecting to the database: {e}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn blocking_work_left_running_does_not_hold_the_exit() {
        let started = std::time::Instant::now();
        let out = super::on_runtime(async {
            // A blocking task the stop never ends, such as a stuck read.
            drop(tokio::task::spawn_blocking(|| {
                std::thread::sleep(std::time::Duration::from_secs(20));
            }));
            7
        })
        .unwrap();
        assert_eq!(out, 7);
        let took = started.elapsed();
        assert!(
            took < super::RUNTIME_STOP_LIMIT + std::time::Duration::from_secs(1),
            "the runtime took {took:?} to end"
        );
    }

    use super::*;

    #[test]
    fn a_migration_the_binary_lacks_is_named_in_a_sentence() {
        let said = migrate_error(&sqlx::migrate::MigrateError::VersionMissing(9999));
        assert!(said.contains("migration 9999"), "{said}");
        assert!(said.contains("newer release"), "{said}");
        assert!(said.contains("nothing was changed"), "{said}");
    }

    /// The real refusal, from a database holding a version the binary has no file for: sqlx
    /// answers `VersionMissing` before it applies anything.
    #[tokio::test]
    async fn migrating_a_database_from_a_newer_release_says_so() {
        let Some(db) = sn_db::testing::test_db("sn-server/migrate-newer").await else {
            return;
        };
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
             VALUES (9999, 'newer', true, '\\x00', 0)",
        )
        .execute(&db.owner)
        .await
        .unwrap();
        let err = sn_db::migrate(&db.owner).await.unwrap_err();
        assert!(
            matches!(err, sqlx::migrate::MigrateError::VersionMissing(9999)),
            "{err:?}"
        );
        assert!(migrate_error(&err).contains("migration 9999"));
    }

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_each_command() {
        assert!(matches!(parse(&args(&["--version"])), Some(Cmd::Version)));
        assert!(matches!(
            parse(&args(&["serve", "--config", "c.toml"])),
            Some(Cmd::Serve { config, wait_for_clock: false }) if config == Path::new("c.toml")
        ));
        assert!(matches!(
            parse(&args(&["serve", "--wait-for-clock", "--config", "c.toml"])),
            Some(Cmd::Serve {
                wait_for_clock: true,
                ..
            })
        ));
        assert!(matches!(
            parse(&args(&["admin", "accept-audit-log", "--by", "ops", "--config", "c"])),
            Some(Cmd::AcceptAuditLog { by, .. }) if by == "ops"
        ));
        assert!(matches!(
            parse(&args(&["admin", "grant-role", "--role", "moderator", "--config", "c", "--username", "ana"])),
            Some(Cmd::GrantRole { role: Role::Moderator, username, .. }) if username == "ana"
        ));
        assert!(matches!(
            parse(&args(&[
                "admin",
                "create-invites",
                "--config",
                "c",
                "--count",
                "5"
            ])),
            Some(Cmd::CreateInvites { count: 5, .. })
        ));
    }

    #[test]
    fn bootstrap_reads_the_superuser_url_from_a_file_or_the_environment() {
        let base = [
            "admin",
            "bootstrap",
            "--database",
            "d",
            "--owner-password-file",
            "o",
        ];
        let mut with_file = base.to_vec();
        with_file.extend(["--app-password-file", "a", "--superuser-url-file", "s"]);
        assert!(matches!(
            parse(&args(&with_file)),
            Some(Cmd::Bootstrap { superuser_url_file: Some(f), .. }) if f == Path::new("s")
        ));
        let mut from_env = base.to_vec();
        from_env.extend(["--app-password-file", "a"]);
        assert!(matches!(
            parse(&args(&from_env)),
            Some(Cmd::Bootstrap {
                superuser_url_file: None,
                ..
            })
        ));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        for bad in [
            &["serve"][..],
            &["serve", "--config"],
            &["serve", "--config", "a", "--config", "b"],
            &["serve", "--config", "a", "--extra", "x"],
            &[
                "admin",
                "grant-role",
                "--config",
                "c",
                "--username",
                "a",
                "--role",
                "root",
            ],
            &[
                "admin",
                "create-invites",
                "--config",
                "c",
                "--count",
                "many",
            ],
            &["grant-role", "--config", "c"],
            &["admin", "serve", "--config", "c"],
            &["--version", "--config", "c"],
            // The superuser URL holds a password, so it never travels in argv.
            &[
                "admin",
                "bootstrap",
                "--superuser-url",
                "postgres://u:p@h/d",
                "--database",
                "d",
                "--owner-password-file",
                "o",
                "--app-password-file",
                "a",
            ],
        ] {
            assert!(parse(&args(bad)).is_none(), "{bad:?}");
        }
    }
}
