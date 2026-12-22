#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use std::ffi::OsString;
use std::process::Command;

fn snd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_snd"))
}

#[test]
fn snd_version() {
    let out = snd().arg("--version").output().expect("snd runs");
    assert!(out.status.success());
    let line = String::from_utf8(out.stdout).expect("UTF-8 output");
    let expected = format!(
        "{} snd {} AGPL-3.0\n",
        sn_core::PRODUCT_NAME,
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(line.replace("\r\n", "\n"), expected);
}

/// An argument that is not valid Unicode on this platform.
fn not_unicode() -> OsString {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        // A lone surrogate is not valid UTF-16.
        OsString::from_wide(&[0x0064, 0xD800])
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'd', 0xff])
    }
}

#[test]
fn snd_usage_on_bad_arguments() {
    for args in [vec![], vec![OsString::from("serve")], vec![not_unicode()]] {
        let out = snd().args(&args).output().expect("snd runs");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("usage: snd --version"), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}

/// A serve whose configuration does not load has no logger yet: it says why once, on stderr.
#[test]
fn serve_without_its_configuration_says_why_on_stderr() {
    let missing = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-such-snd.toml");
    let out = snd()
        .args(["serve", "--config"])
        .arg(&missing)
        .output()
        .expect("snd runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert_eq!(err.matches("no-such-snd.toml").count(), 1, "{err}");
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn bootstrap_without_a_superuser_url_names_both_sources() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("bootstrap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let password = dir.join("password");
    std::fs::write(&password, "not-a-real-password\n").unwrap();
    let out = snd()
        .args(["admin", "bootstrap", "--database", "d"])
        .arg("--owner-password-file")
        .arg(&password)
        .arg("--app-password-file")
        .arg(&password)
        .env_remove("SND_SUPERUSER_URL")
        .output()
        .expect("snd runs");
    let _ = std::fs::remove_dir_all(&dir);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains("--superuser-url-file") && err.contains("SND_SUPERUSER_URL"),
        "{err}"
    );
    // Said once, and plain: stderr is a pipe here, not a terminal.
    assert_eq!(err.matches("no superuser URL").count(), 1, "{err}");
    assert!(!err.contains('\u{1b}'), "colour codes on a pipe: {err:?}");
}

#[test]
fn usage_names_the_launcher_modes() {
    let out = snd().output().expect("snd runs");
    let err = String::from_utf8_lossy(&out.stderr);
    for mode in ["snd confine ", "snd confine-probe "] {
        assert!(err.contains(mode), "no {mode:?} in {err}");
    }
}

/// Creates `name` owned by the superuser, runs `snd admin bootstrap` on it, and drops it.
#[tokio::test]
async fn bootstrap_refuses_a_database_of_another_owner() {
    let Ok(superuser) = std::env::var("SN_TEST_DATABASE_URL") else {
        assert_ne!(
            std::env::var("SN_REQUIRE_DB").as_deref(),
            Ok("1"),
            "SN_REQUIRE_DB=1 but SN_TEST_DATABASE_URL is not set"
        );
        eprintln!("SKIPPED bootstrap_refuses_a_database_of_another_owner");
        return;
    };
    let name = format!("sn_boot_{}", std::process::id());
    let pool = sqlx::PgPool::connect(&superuser).await.unwrap();
    let ddl = |sql: String| {
        let pool = pool.clone();
        async move {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    ddl(format!("DROP DATABASE IF EXISTS {name}")).await;
    ddl(format!("CREATE DATABASE {name}")).await;
    let roles_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_roles WHERE rolname IN ('snd_owner', 'snd_app', 'sn_owner', 'sn_app')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("boot-owner-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let password = dir.join("password");
    std::fs::write(&password, "not-a-real-password\n").unwrap();
    let out = tokio::task::spawn_blocking({
        let (name, password) = (name.clone(), password.clone());
        move || {
            snd()
                .args(["admin", "bootstrap", "--database", &name])
                .arg("--owner-password-file")
                .arg(&password)
                .arg("--app-password-file")
                .arg(&password)
                .env("SND_SUPERUSER_URL", &superuser)
                .output()
                .expect("snd runs")
        }
    })
    .await
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let roles_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_roles WHERE rolname IN ('snd_owner', 'snd_app', 'sn_owner', 'sn_app')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    ddl(format!("DROP DATABASE {name}")).await;
    pool.close().await;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("owned by postgres"), "{err}");
    assert_eq!(
        roles_after, roles_before,
        "bootstrap created roles before refusing"
    );
}

/// A configuration whose storage root is `root`: the development one with its root replaced.
fn config_with_root(dir: &std::path::Path, root: &std::path::Path) -> std::path::PathBuf {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/dev.toml"),
    )
    .unwrap();
    let text = text.replace("root = \"./var\"", &format!("root = '{}'", root.display()));
    assert!(
        text.contains(&root.display().to_string()),
        "the root line was not replaced"
    );
    let path = dir.join("snd.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// `snd admin accept-audit-log --by <name>` writes the accept file of DECISIONS Revision 48 under
/// the storage root: one first line naming who accepts, which the next `audit.verify` logs. It
/// refuses a second file, a name that is no name, and a root that is no folder.
#[test]
fn accept_audit_log_writes_the_accept_file() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("accept-{}", std::process::id()));
    let root = dir.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let config = config_with_root(&dir, &root);
    let run = |by: &str| {
        snd()
            .args(["admin", "accept-audit-log", "--config"])
            .arg(&config)
            .args(["--by", by])
            .output()
            .expect("snd runs")
    };
    let out = run("ops: restored the backup of 2026-12-01");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    let written = std::fs::read_to_string(root.join("audit_anchor.accept")).unwrap();
    let first = written.lines().next().unwrap();
    assert!(
        first.starts_with(
            "ops: restored the backup of 2026-12-01: accepted with snd admin accept-audit-log at 20"
        ),
        "{written}"
    );
    assert_eq!(written.lines().count(), 1, "{written}");
    // Nothing is accepted by itself and nothing is replaced: a second run refuses.
    let again = run("someone else");
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("exists"));
    assert_eq!(
        std::fs::read_to_string(root.join("audit_anchor.accept")).unwrap(),
        written
    );
    std::fs::remove_file(root.join("audit_anchor.accept")).unwrap();
    for bad in ["", "   ", "two\nlines", &"x".repeat(101)] {
        let out = run(bad);
        assert_eq!(out.status.code(), Some(1), "{bad:?}");
        assert!(
            !root.join("audit_anchor.accept").exists(),
            "{bad:?} wrote a file"
        );
    }
    // The command needs the name.
    let missing = snd()
        .args(["admin", "accept-audit-log", "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `deploy/config.example.toml` as a production node (node id 1) with sign up as `mode`, written
/// into `dir`.
fn production_config(dir: &std::path::Path, mode: &str, operator: &str) -> std::path::PathBuf {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/config.example.toml"),
    )
    .unwrap();
    assert!(text.contains("node_id = 1\n") || text.contains("node_id = 1\r\n"));
    // The example ends with its own empty `[operator]` table, which the given one replaces.
    let text = text.replace("\r\n", "\n").replace("\n[operator]\n", "\n");
    let text = text
        .lines()
        .map(|line| {
            if line.starts_with("signup_mode") {
                format!("signup_mode = \"{mode}\"\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect::<String>();
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("snd.toml");
    std::fs::write(&path, format!("{text}{operator}")).unwrap();
    path
}

/// A production `snd serve` with sign up open and no operator details refuses to start before it
/// touches the database, and names every missing key; with the details it gets past that rule
/// (and fails later, on the database that is not there).
#[test]
fn serve_refuses_to_start_without_operator_details() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sn-server")
        .join(format!("operator-{}", std::process::id()));
    for mode in ["open", "invite", "closed"] {
        let config = production_config(&dir, mode, "");
        let out = snd()
            .args(["serve", "--config"])
            .arg(&config)
            .output()
            .expect("snd runs");
        let err = said(&out);
        assert_eq!(out.status.code(), Some(1), "{mode}: {err}");
        for key in [
            "operator.name",
            "operator.privacy_contact",
            "operator.supervisory_authority_name",
            "operator.country",
            "operator.transfers",
            "operator.contact_languages",
        ] {
            assert!(err.contains(key), "{mode}: {key} not named in {err}");
        }
        assert!(err.contains("not published"), "{mode}: {err}");
    }
    // Each required key on its own: leaving it out refuses to start and names it alone.
    let keys = [
        ("name", "operator.name"),
        ("privacy_contact", "operator.privacy_contact"),
        (
            "supervisory_authority_name",
            "operator.supervisory_authority_name",
        ),
        ("country", "operator.country"),
        ("transfers", "operator.transfers"),
        ("contact_languages", "operator.contact_languages"),
    ];
    for (left_out, named) in keys {
        let operator: String = std::iter::once("[operator]\n".to_owned())
            .chain(
                COMPLETE_OPERATOR
                    .iter()
                    .filter(|line| !line.starts_with(left_out))
                    .map(|line| format!("{line}\n")),
            )
            .collect();
        let config = production_config(&dir, "open", &operator);
        let out = snd()
            .args(["serve", "--config"])
            .arg(&config)
            .output()
            .expect("snd runs");
        let err = said(&out);
        assert_eq!(out.status.code(), Some(1), "{left_out}: {err}");
        assert!(err.contains(named), "{left_out}: {err}");
        assert_eq!(err.matches("operator.").count(), 1, "{left_out}: {err}");
    }
    let complete = format!("[operator]\n{}\n", COMPLETE_OPERATOR.join("\n"));
    let config = production_config(&dir, "open", &complete);
    let out = snd()
        .args(["serve", "--config"])
        .arg(&config)
        .env("SND_DATABASE_URL", "postgres://snd_app@127.0.0.1:1/snd")
        .output()
        .expect("snd runs");
    let err = said(&out);
    assert!(!err.contains("operator"), "{err}");
    // Closed sign up with the details given is as good as open.
    let config = production_config(&dir, "closed", &complete);
    let out = snd()
        .args(["serve", "--config"])
        .arg(&config)
        .env("SND_DATABASE_URL", "postgres://snd_app@127.0.0.1:1/snd")
        .output()
        .expect("snd runs");
    let err = said(&out);
    assert!(!err.contains("operator"), "{err}");
}

/// Every required key of `[operator]`, and one optional one.
const COMPLETE_OPERATOR: [&str; 7] = [
    "name = \"Example Association\"",
    "privacy_contact = \"privacy@example.org\"",
    "supervisory_authority_name = \"Example Authority\"",
    "country = \"Examplia\"",
    "transfers = \"none\"",
    "contact_languages = \"English\"",
    "processors = \"Example Hosting Ltd\"",
];

/// What a run said on either stream: a serve with its logger installed says its failure as a log
/// line on stdout.
fn said(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
