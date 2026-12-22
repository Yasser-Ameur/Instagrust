#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

use std::path::{Path, PathBuf};

use sn_core::{Config, ConfigError, RateAction, RateKeyKind};

fn deploy(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy")
        .join(file)
}

/// The file's lines joined by a line feed, whatever line endings the checkout gave it.
fn read_normalised(file: &str) -> String {
    let text = std::fs::read_to_string(deploy(file)).expect("deploy file is readable");
    text.lines().map(|line| format!("{line}\n")).collect()
}

fn example_text() -> String {
    read_normalised("config.example.toml")
}

/// `text` with the line assigning `key` replaced by `line`. Panics when no line assigns `key`,
/// so a test can never pass because its edit silently did nothing.
fn set_line(text: &str, key: &str, line: &str) -> String {
    let mut found = false;
    let out = text
        .lines()
        .map(|current| {
            let assigns = current
                .split_once('=')
                .is_some_and(|(left, _)| left.trim() == key);
            if assigns {
                found = true;
                format!("{line}\n")
            } else {
                format!("{current}\n")
            }
        })
        .collect();
    assert!(found, "no line assigns {key}");
    out
}

/// `text` with `line` inserted right after the table header `header`.
fn insert_after(text: &str, header: &str, line: &str) -> String {
    let marker = format!("{header}\n");
    assert!(text.contains(&marker), "no table {header}");
    text.replacen(&marker, &format!("{marker}{line}\n"), 1)
}

/// Writes `text` to a file of its own under the system temporary directory and loads it.
fn load_text(name: &str, text: &str) -> Result<Config, ConfigError> {
    let path = std::env::temp_dir().join(format!(
        "sn-core-config-{}-{}.toml",
        name,
        std::process::id()
    ));
    std::fs::write(&path, text).expect("temporary config is writable");
    let result = Config::load(&path);
    std::fs::remove_file(&path).expect("temporary config is removable");
    result
}

#[test]
fn config_example_loads() {
    let cfg = Config::load(&deploy("config.example.toml")).expect("example config loads");
    assert_eq!(cfg.node_id, 1);
    assert_eq!(cfg.cli_node_id, 2);
    assert_eq!(cfg.http.max_json_body_bytes, 65_536);
    assert_eq!(cfg.media.image_widths, vec![1080, 640, 320]);
    assert_eq!(cfg.chat.message_body_limit_bytes, 2_097_152);
    assert_eq!(cfg.auth.signup_mode, sn_core::SignupMode::Invite);
    assert!(!cfg.media.allow_weak_sandbox);

    // The 25 rows of DESIGN 4.12, in order.
    use RateAction as A;
    use RateKeyKind as K;
    let expected = [
        (A::Signup, K::Ip, 5, 2),
        (A::Login, K::Ip, 30, 10),
        (A::Login, K::Name, 10, 5),
        (A::PasskeyLogin, K::Ip, 120, 30),
        (A::PasskeyLogin, K::User, 30, 10),
        (A::PasskeyFinish, K::Ip, 240, 60),
        (A::PasskeyFinishCeiling, K::Ip, 36000, 600),
        (A::Recover, K::Ip, 10, 3),
        (A::Recover, K::Name, 5, 2),
        (A::StepUp, K::User, 10, 5),
        (A::Post, K::User, 10, 10),
        (A::Comment, K::User, 60, 20),
        (A::Like, K::User, 300, 60),
        (A::Follow, K::User, 100, 30),
        (A::FollowNewUser, K::User, 50, 15),
        (A::Report, K::User, 30, 10),
        (A::Notice, K::Ip, 20, 5),
        (A::Upload, K::User, 60, 20),
        (A::ChatSend, K::User, 1200, 120),
        (A::ConversationCreate, K::User, 30, 10),
        (A::KeyPackageClaim, K::User, 120, 30),
        (A::KeyPackageClaim, K::Pair, 1, 5),
        (A::Search, K::User, 600, 60),
        (A::Feed, K::User, 3600, 120),
        (A::Export, K::User, 1, 1),
        (A::GraphRead, K::User, 600, 120),
        (A::PostDelete, K::User, 60, 20),
        (A::Device, K::User, 10, 10),
        (A::Block, K::User, 200, 60),
        (A::Note, K::User, 10, 10),
    ];
    let actual: Vec<_> = cfg
        .limits
        .iter()
        .map(|rule| (rule.action, rule.key, rule.per_hour, rule.burst))
        .collect();
    assert_eq!(actual, expected);
    assert!(
        cfg.limits
            .iter()
            .any(|rule| rule.action == RateAction::FollowNewUser)
    );

    let for_tests = Config::for_tests();
    assert!(for_tests.node_id >= 1000);
    assert_ne!(for_tests.node_id, for_tests.cli_node_id);
    assert_eq!(for_tests.limits.len(), 30);
}

#[test]
fn config_rejects_unknown_key() {
    // A key before the first table header is a top level key of Config.
    let top = format!("surprise = 1\n{}", example_text());
    assert!(matches!(
        load_text("unknown-top", &top),
        Err(ConfigError::Parse(_))
    ));

    let nested = insert_after(&example_text(), "[log]", "surprise = 1");
    assert!(matches!(
        load_text("unknown-nested", &nested),
        Err(ConfigError::Parse(_))
    ));

    let in_rule = example_text().replacen(
        "{ action = \"export\", key = \"user\", per_hour = 1, burst = 1 }",
        "{ action = \"export\", key = \"user\", per_hour = 1, burst = 1, extra = 1 }",
        1,
    );
    assert_ne!(in_rule, example_text(), "the export rule was edited");
    assert!(matches!(
        load_text("unknown-rule", &in_rule),
        Err(ConfigError::Parse(_))
    ));

    let missing = Config::load(&deploy("does-not-exist.toml"));
    assert!(matches!(missing, Err(ConfigError::Io(_))));
}

#[cfg(target_os = "linux")]
#[test]
fn config_rejects_weak_sandbox_in_production() {
    let weak = set_line(
        &example_text(),
        "allow_weak_sandbox",
        "allow_weak_sandbox = true",
    );
    assert!(matches!(
        load_text("weak", &weak),
        Err(ConfigError::Invalid(_))
    ));

    // A development node may run without the sandbox, whatever its node id.
    let development = set_line(&weak, "environment", "environment = \"development\"");
    assert!(load_text("weak-development", &development).is_ok());
}

#[test]
fn config_requires_distinct_cli_node() {
    let same = set_line(&example_text(), "cli_node_id", "cli_node_id = 1");
    assert!(matches!(
        load_text("same-node", &same),
        Err(ConfigError::Invalid(_))
    ));

    let high_cli = set_line(&example_text(), "cli_node_id", "cli_node_id = 1024");
    assert!(matches!(
        load_text("high-cli-node", &high_cli),
        Err(ConfigError::Invalid(_))
    ));

    let high_server = set_line(&example_text(), "node_id", "node_id = 1024");
    assert!(matches!(
        load_text("high-server-node", &high_server),
        Err(ConfigError::Invalid(_))
    ));

    let text = example_text();
    let start = text.find("limits = [").expect("example has limits");
    let end = text.find("[http]").expect("example has [http]");
    let no_limits = format!("{}limits = []\n{}", &text[..start], &text[end..]);
    assert!(matches!(
        load_text("no-limits", &no_limits),
        Err(ConfigError::Invalid(_))
    ));

    // The first `max_connections` is the one of [http].
    let no_connections = example_text().replacen("max_connections = 512", "max_connections = 0", 1);
    assert!(matches!(
        load_text("no-connections", &no_connections),
        Err(ConfigError::Invalid(_))
    ));

    let no_source = set_line(&example_text(), "source_url", "source_url = \"\"");
    assert!(matches!(
        load_text("no-source", &no_source),
        Err(ConfigError::Invalid(_))
    ));
}

#[test]
fn config_dev_url_has_no_password() {
    // Parsed without the environment overrides, so this checks the file itself.
    let cfg: Config = toml::from_str(&read_normalised("dev.toml")).expect("dev config parses");
    for url in std::iter::once(cfg.database.url.as_str()).chain(cfg.database.migrate_url.as_deref())
    {
        let authority = url
            .split_once("://")
            .map(|(_, rest)| rest)
            .expect("database url has a scheme");
        let userinfo = authority
            .split_once('@')
            .map(|(user, _)| user)
            .unwrap_or("");
        assert!(
            !userinfo.contains(':'),
            "the dev database url carries no password"
        );
        assert!(!url.contains("password="), "no password parameter");
    }
    assert_eq!(cfg.database.url, "postgres://snd_app@127.0.0.1:5433/snd");

    assert!(cfg.media.allow_weak_sandbox);
    assert_eq!(cfg.auth.signup_mode, sn_core::SignupMode::Open);

    // The dev and bench files are complete configurations that pass validation on every target;
    // the dev file uses test node ids, so its weak sandbox is accepted on Linux too.
    let dev = Config::load(&deploy("dev.toml")).expect("dev config loads");
    assert_eq!((dev.node_id, dev.cli_node_id), (1000, 1001));
    let bench = Config::load(&deploy("bench.toml")).expect("bench config loads");
    assert_eq!(bench.node_id, 1000);
}

#[test]
fn config_secrets_never_shown() {
    let secret = "Hunter2-secret";
    let url_line = format!("\"postgres://snd_app:{secret}@127.0.0.1:5432/snd\"");

    // A typo key on the line holding the database URL: the error must not quote the line.
    let typo = set_line(&example_text(), "url", &format!("urll = {url_line}"));
    // A malformed value on that line.
    let bad_value = set_line(&example_text(), "url", &format!("url = {url_line} 7"));
    // A value of the wrong type in a key that holds secrets.
    let wrong_type = set_line(
        &example_text(),
        "max_connections",
        &format!("max_connections = {url_line}"),
    );

    for (name, text) in [
        ("secret-typo", typo),
        ("secret-value", bad_value),
        ("secret-type", wrong_type),
    ] {
        let err = load_text(name, &text).expect_err("the file is refused");
        assert!(matches!(err, ConfigError::Parse(_)), "{name}: {err:?}");
        for shown in [err.to_string(), format!("{err:?}")] {
            assert!(!shown.contains(secret), "{name}: {shown}");
            assert!(shown.contains("line"), "{name} keeps the position: {shown}");
        }
    }
}

#[test]
fn config_limits_hold_exactly_the_rows_of_the_design() {
    let text = example_text();
    let export = "  { action = \"export\", key = \"user\", per_hour = 1, burst = 1 },\n";
    assert!(text.contains(export), "the example's export row moved");
    let invalid = |name: &str, edited: String| {
        assert_ne!(edited, text, "{name}: the edit changed nothing");
        assert!(
            matches!(load_text(name, &edited), Err(ConfigError::Invalid(_))),
            "{name} was accepted"
        );
    };
    invalid("limits-missing-row", text.replace(export, ""));
    invalid(
        "limits-duplicate-row",
        text.replace(export, &format!("{export}{export}")),
    );
    invalid(
        "limits-extra-key-kind",
        text.replace(
            export,
            &format!(
                "{export}  {{ action = \"export\", key = \"ip\", per_hour = 1, burst = 1 }},\n"
            ),
        ),
    );
    invalid(
        "limits-zero-rate",
        text.replace(
            export,
            "  { action = \"export\", key = \"user\", per_hour = 0, burst = 1 },\n",
        ),
    );
    invalid(
        "limits-zero-burst",
        text.replace(
            export,
            "  { action = \"export\", key = \"user\", per_hour = 1, burst = 0 },\n",
        ),
    );
    // The three shipped files all pass.
    for file in ["config.example.toml", "dev.toml", "bench.toml"] {
        Config::load(&deploy(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    }
}

#[test]
fn config_limit_error_text_is_one_clean_sentence() {
    let text = example_text();
    let export = "  { action = \"export\", key = \"user\", per_hour = 1, burst = 1 },\n";
    let edited = text.replace(export, &format!("{export}{export}"));
    let Err(ConfigError::Invalid(message)) = load_text("limits-message", &edited) else {
        panic!("a duplicate row was accepted");
    };
    assert!(!message.contains("  "), "{message:?}");
    assert!(message.contains("Export"), "{message:?}");
}

#[test]
fn config_signup_resume_window() {
    // The sign up resume window of DESIGN 4.4.3: 10 minutes in every deploy file.
    for file in ["config.example.toml", "dev.toml", "bench.toml"] {
        let cfg = Config::load(&deploy(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(cfg.auth.signup_resume_minutes, 10, "{file}");
    }
    assert_eq!(Config::for_tests().auth.signup_resume_minutes, 10);
    // At least a minute and at most an hour.
    for (name, value) in [("resume-zero", 0), ("resume-long", 61)] {
        let text = set_line(
            &example_text(),
            "signup_resume_minutes",
            &format!("signup_resume_minutes = {value}"),
        );
        assert!(
            matches!(load_text(name, &text), Err(ConfigError::Invalid(_))),
            "{value}"
        );
    }
    let text = set_line(
        &example_text(),
        "signup_resume_minutes",
        "signup_resume_minutes = 60",
    );
    assert!(load_text("resume-hour", &text).is_ok());
}

/// The WebSocket hub's keys (DESIGN 4.2.11, 4.13): the check refuses exactly what
/// `sn_hub::HubConfig::new` refuses, so a configuration that loads never fails at the hub.
#[test]
fn config_hub_keys_take_what_the_hub_takes() {
    let example = Config::load(&deploy("config.example.toml")).unwrap();
    assert_eq!(
        (
            example.hub.max_connections,
            example.hub.unconfirmed_close_minutes
        ),
        (20_000, 10)
    );
    // A file without the section takes the defaults.
    for file in ["dev.toml", "bench.toml"] {
        let cfg = Config::load(&deploy(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(
            (cfg.hub.max_connections, cfg.hub.unconfirmed_close_minutes),
            (20_000, 10),
            "{file}"
        );
    }
    // The hub's lines of the example, by their whole text: other tables have a
    // `max_connections` too.
    let hub_line = |from: &str, to: &str| {
        let text = example_text();
        let from = format!("[hub]\n{from}");
        assert!(text.contains(&from), "the example has no {from}");
        text.replacen(&from, &format!("[hub]\n{to}"), 1)
    };
    let cap = "max_connections = 20000\n";
    let minutes = "max_connections = 20000\nunconfirmed_close_minutes = 10\n";
    let refused = [
        (cap, "max_connections = 0\n"),
        (cap, "max_connections = 1000001\n"),
        (
            minutes,
            "max_connections = 20000\nunconfirmed_close_minutes = 0\n",
        ),
        (
            minutes,
            "max_connections = 20000\nunconfirmed_close_minutes = 1441\n",
        ),
    ];
    for (n, (from, line)) in refused.iter().enumerate() {
        let text = hub_line(from, line);
        assert!(
            matches!(
                load_text(&format!("hub-refused-{n}"), &text),
                Err(ConfigError::Invalid(_))
            ),
            "{line}"
        );
    }
    let taken = [
        (cap, "max_connections = 1\n"),
        (cap, "max_connections = 1000000\n"),
        (
            minutes,
            "max_connections = 20000\nunconfirmed_close_minutes = 1\n",
        ),
        (
            minutes,
            "max_connections = 20000\nunconfirmed_close_minutes = 1440\n",
        ),
    ];
    for (n, (from, line)) in taken.iter().enumerate() {
        let text = hub_line(from, line);
        assert!(
            load_text(&format!("hub-taken-{n}"), &text).is_ok(),
            "{line}"
        );
    }
}

/// Stage 2 ranking (DESIGN 4.8.5): the table may be left out and then ranking is off; its keys
/// are checked, and a value model must name every event it weights.
#[test]
fn config_rank_table_defaults_to_off_and_is_checked() {
    for file in ["config.example.toml", "dev.toml", "bench.toml"] {
        let cfg = Config::load(&deploy(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(!cfg.rank.enabled, "{file}: off by default");
        assert_eq!(cfg.rank.budget_ms, 150, "{file}");
        assert!(cfg.rank.model_dir.is_empty(), "{file}");
        assert!(cfg.rank.value_model.is_none(), "{file}");
    }
    // The example's own table is replaced, never repeated.
    let own = "[rank]\nenabled = false\nmodel_dir = \"\"\nbudget_ms = 150\n";
    let with = |rank: &str| {
        let text = example_text();
        assert!(text.contains(own), "the example has no {own}");
        text.replacen(own, rank, 1)
    };
    let table = "[rank]\nenabled = true\nmodel_dir = \"models\"\nbudget_ms = 200\nrecords_days = 14\n\
                 [rank.value_model]\ncompletion = 5.0\nrewatch = 3\nshare = 4.5\ncomment = 13.5\n\
                 fast_skip = -2.0\nnot_interested = -50\n";
    let cfg = load_text("rank-taken", &with(table)).unwrap();
    assert!(cfg.rank.enabled);
    assert_eq!(
        (cfg.rank.model_dir.as_str(), cfg.rank.budget_ms),
        ("models", 200)
    );
    assert_eq!(cfg.rank.records_days, Some(14));
    let v = cfg.rank.value_model.unwrap();
    assert_eq!(
        (v.completion, v.rewatch, v.comment, v.save),
        (5.0, 3.0, 13.5, 0.0)
    );
    for (n, budget) in ["9", "5001", "0"].iter().enumerate() {
        let text = with(&format!("[rank]\nbudget_ms = {budget}\n"));
        assert!(
            matches!(
                load_text(&format!("rank-budget-{n}"), &text),
                Err(ConfigError::Invalid(_))
            ),
            "budget_ms = {budget}"
        );
    }
    for (n, budget) in ["10", "5000"].iter().enumerate() {
        let text = with(&format!("[rank]\nbudget_ms = {budget}\n"));
        assert!(
            load_text(&format!("rank-edge-{n}"), &text).is_ok(),
            "{budget}"
        );
    }
    // An unknown key, or a value model missing an event, is a parse error: nothing is guessed.
    let unknown = with("[rank]\nmodel = 1\n");
    assert!(matches!(
        load_text("rank-unknown", &unknown),
        Err(ConfigError::Parse(_))
    ));
    let missing = with("[rank]\n[rank.value_model]\ncompletion = 1.0\n");
    assert!(matches!(
        load_text("rank-missing", &missing),
        Err(ConfigError::Parse(_))
    ));
}

/// How long the files made from the records may be kept is the operator's to declare, and
/// stage 2 does not start without it.
#[test]
fn ranking_on_needs_the_days_its_files_are_kept() {
    let own = "[rank]\nenabled = false\nmodel_dir = \"\"\nbudget_ms = 150\n";
    let with = |rank: &str| {
        let text = example_text();
        assert!(text.contains(own), "the example has no {own}");
        text.replacen(own, rank, 1)
    };
    let on = |days: &str| format!("[rank]\nenabled = true\nmodel_dir = \"models\"\n{days}");
    // Missing: refused, and the message names the key.
    let Err(ConfigError::Invalid(message)) = load_text("rank-days-missing", &with(&on(""))) else {
        panic!("ranking on without rank.records_days was accepted");
    };
    assert!(message.contains("rank.records_days"), "{message}");
    // From 1 to 90.
    for (n, days) in ["0", "91", "365"].iter().enumerate() {
        let text = with(&on(&format!("records_days = {days}\n")));
        let Err(ConfigError::Invalid(message)) = load_text(&format!("rank-days-bad-{n}"), &text)
        else {
            panic!("records_days = {days} was accepted");
        };
        assert!(message.contains("rank.records_days"), "{message}");
    }
    for (n, days) in ["1", "14", "90"].iter().enumerate() {
        let text = with(&on(&format!("records_days = {days}\n")));
        let cfg = load_text(&format!("rank-days-good-{n}"), &text).expect(days);
        assert_eq!(cfg.rank.records_days, Some(days.parse().unwrap()));
    }
    // A value that is not a whole number of days is refused naming the key and the range, not
    // with the type the parser expected.
    for (n, days) in ["-1", "\"14\"", "1.5", "true"].iter().enumerate() {
        let text = with(&on(&format!("records_days = {days}\n")));
        let message = match load_text(&format!("rank-days-type-{n}"), &text) {
            Err(ConfigError::Parse(m) | ConfigError::Invalid(m)) => m,
            other => panic!("records_days = {days} gave {other:?}"),
        };
        assert!(message.contains("rank.records_days"), "{days}: {message}");
        assert!(message.contains("1 to 90"), "{days}: {message}");
        assert!(!message.contains("expected u32"), "{days}: {message}");
    }
    // Ignored while ranking is off: absent or out of range changes nothing.
    for (n, off) in ["", "records_days = 400\n"].iter().enumerate() {
        let text = with(&format!("[rank]\nenabled = false\n{off}"));
        assert!(load_text(&format!("rank-days-off-{n}"), &text).is_ok());
    }
}

/// The shard budget of the rate limiter keeps 20 percent of room over the key budgets of every
/// rule of the table spread over its 16 shards.
#[test]
fn shard_budget_covers_every_rule() {
    let rules = Config::for_tests().limits.len();
    let per_shard = rules * sn_core::MAX_KEYS_PER_RULE / 16;
    assert!(
        sn_core::MAX_KEYS_PER_SHARD * 5 >= per_shard * 6,
        "{rules} rules need {per_shard} keys a shard and 20 percent more, the shard holds {}",
        sn_core::MAX_KEYS_PER_SHARD
    );
}

/// `storage.public_media_prefix` is a base the server puts before a blob path: `https://`, a
/// local development `http://` address, or a path from the root, and it ends with a slash.
#[test]
fn config_media_prefix_is_a_base_url_or_a_path() {
    for good in [
        "https://media.example.org/m/",
        "http://localhost:8080/m/",
        "http://127.0.0.1:8080/m/",
        "/m/",
    ] {
        let text = set_line(
            &example_text(),
            "public_media_prefix",
            &format!("public_media_prefix = \"{good}\""),
        );
        assert!(load_text("prefix-good", &text).is_ok(), "{good}");
    }
    for bad in [
        "",
        "https://media.example.org/m",
        "javascript:alert(1)//",
        "data:text/plain,x/",
        "http://media.example.org/m/",
        "media.example.org/m/",
        "//media.example.org/m/",
    ] {
        let text = set_line(
            &example_text(),
            "public_media_prefix",
            &format!("public_media_prefix = \"{bad}\""),
        );
        assert!(
            matches!(load_text("prefix-bad", &text), Err(ConfigError::Invalid(_))),
            "{bad:?}"
        );
    }
}

/// The example with its (empty) `[operator]` table replaced by one of these lines.
fn with_operator(lines: &[&str]) -> String {
    let text = example_text();
    assert!(text.ends_with("[operator]\n") || text.contains("\n[operator]\n"));
    let at = text.find("\n[operator]\n").unwrap() + 1;
    format!("{}[operator]\n{}\n", &text[..at], lines.join("\n"))
}

const FULL_OPERATOR: [&str; 11] = [
    "name = \"Example Association\"",
    "postal_address = \"1 Example Street\\n1000 Example City\"",
    "privacy_contact = \"privacy@example.org\"",
    "supervisory_authority_name = \"Example Data Protection Authority\"",
    "supervisory_authority_url = \"https://dpa.example.org/complaints\"",
    "country = \"Examplia\"",
    "eu_representative = \"Representative Ltd, 2 Example Road\"",
    "dpo_contact = \"mailto:dpo@example.org\"",
    "transfers = \"none\"",
    "contact_languages = \"English, French\"",
    "processors = \"Example Hosting Ltd (servers)\"",
];

#[test]
fn operator_section_is_optional_and_empty_by_default() {
    let cfg = Config::load(&deploy("config.example.toml")).unwrap();
    assert!(cfg.operator.name.is_empty());
    assert_eq!(
        cfg.operator.missing_required(),
        [
            "operator.name",
            "operator.privacy_contact",
            "operator.supervisory_authority_name",
            "operator.country",
            "operator.transfers",
            "operator.contact_languages"
        ]
    );
    let cfg = load_text("operator-full", &with_operator(&FULL_OPERATOR)).unwrap();
    assert_eq!(cfg.operator.name, "Example Association");
    assert_eq!(cfg.operator.dpo_contact, "mailto:dpo@example.org");
    assert!(cfg.operator.missing_required().is_empty());
}

#[test]
fn operator_addresses_take_only_https_or_mailto() {
    for key in [
        "privacy_contact",
        "dpo_contact",
        "supervisory_authority_url",
    ] {
        for good in [
            "https://example.org/privacy",
            "mailto:privacy@example.org",
            "privacy@example.org",
        ] {
            // A bare email address is not an address of an authority's web page.
            if key == "supervisory_authority_url" && !good.contains("://") {
                continue;
            }
            let text = with_operator(&[&format!("{key} = \"{good}\"")]);
            assert!(load_text("operator-good", &text).is_ok(), "{key} {good}");
        }
        for bad in [
            "http://example.org/privacy",
            "javascript:alert(1)",
            "data:text/html,x",
            "ftp://example.org/x",
            "https://",
            "https://example.org/a b",
            "mailto:",
            "two@@example.org",
            "a b@example.org",
            "//example.org/x",
        ] {
            let text = with_operator(&[&format!("{key} = \"{bad}\"")]);
            assert!(
                matches!(
                    load_text("operator-bad", &text),
                    Err(ConfigError::Invalid(_))
                ),
                "{key} {bad:?} was accepted"
            );
        }
    }
}

#[test]
fn operator_text_has_length_limits_and_no_control_characters() {
    for (key, limit) in [
        ("name", 200),
        ("postal_address", 500),
        ("supervisory_authority_name", 200),
        ("country", 100),
        ("eu_representative", 500),
        ("privacy_contact", 254),
        ("dpo_contact", 254),
    ] {
        // A web address of exactly `limit` characters, so the contact fields stay well formed.
        let value = |len: usize| {
            if key.ends_with("contact") {
                format!("https://example.org/{}", "a".repeat(len - 20))
            } else {
                "a".repeat(len)
            }
        };
        let at = with_operator(&[&format!("{key} = \"{}\"", value(limit))]);
        assert!(load_text("operator-limit", &at).is_ok(), "{key} at {limit}");
        let over = with_operator(&[&format!("{key} = \"{}\"", value(limit + 1))]);
        assert!(
            matches!(
                load_text("operator-over", &over),
                Err(ConfigError::Invalid(_))
            ),
            "{key} over {limit}"
        );
    }
    let too_long = with_operator(&[&format!(
        "supervisory_authority_url = \"https://example.org/{}\"",
        "a".repeat(2_048)
    )]);
    assert!(matches!(
        load_text("operator-url-long", &too_long),
        Err(ConfigError::Invalid(_))
    ));
    // A line break is allowed in the two address fields only.
    let lines = with_operator(&["postal_address = \"1 Street\\n1000 City\""]);
    assert!(load_text("operator-lines", &lines).is_ok());
    // A Windows line break in a multi line field is a line feed in the value, and a lone carriage
    // return is still a control character.
    for key in [
        "postal_address",
        "eu_representative",
        "transfers",
        "processors",
    ] {
        let text = with_operator(&[&format!("{key} = \"1 Street\\r\\n1000 City\"")]);
        let cfg = load_text("operator-crlf", &text).unwrap_or_else(|e| panic!("{key}: {e}"));
        let op = &cfg.operator;
        let value = match key {
            "postal_address" => &op.postal_address,
            "eu_representative" => &op.eu_representative,
            "transfers" => &op.transfers,
            _ => &op.processors,
        };
        assert_eq!(value, "1 Street\n1000 City", "{key}");
        let lone = with_operator(&[&format!("{key} = \"1 Street\\r1000 City\"")]);
        assert!(
            matches!(
                load_text("operator-cr", &lone),
                Err(ConfigError::Invalid(_))
            ),
            "{key}"
        );
    }
    let text = with_operator(&["name = \"a\\r\\nb\""]);
    assert!(matches!(
        load_text("operator-name-crlf", &text),
        Err(ConfigError::Invalid(_))
    ));
    for key in ["name", "country", "eu_representative"] {
        let text = with_operator(&[&format!("{key} = \"a\\u0000b\"")]);
        assert!(
            matches!(
                load_text("operator-nul", &text),
                Err(ConfigError::Invalid(_))
            ),
            "{key}"
        );
    }
    let text = with_operator(&["name = \"a\\nb\""]);
    assert!(matches!(
        load_text("operator-newline", &text),
        Err(ConfigError::Invalid(_))
    ));
    let text = with_operator(&["unknown_key = \"x\""]);
    assert!(matches!(
        load_text("operator-unknown", &text),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn production_with_open_sign_up_refuses_missing_operator_details() {
    let mut cfg = Config::load(&deploy("config.example.toml")).unwrap();
    assert!(cfg.is_production(), "node id 1 is a production node");
    for mode in [sn_core::SignupMode::Open, sn_core::SignupMode::Invite] {
        cfg.auth.signup_mode = mode;
        let Err(message) = cfg.operator_check() else {
            panic!("{mode:?}: a production node with sign up and no operator was accepted");
        };
        for key in [
            "operator.name",
            "operator.privacy_contact",
            "operator.supervisory_authority_name",
            "operator.country",
            "operator.transfers",
            "operator.contact_languages",
        ] {
            assert!(message.contains(key), "{key} missing from {message:?}");
        }
        assert!(!message.contains("operator.postal_address"), "{message:?}");
    }
    // A single missing field is named alone.
    let mut one = load_text("operator-one", &with_operator(&FULL_OPERATOR)).unwrap();
    one.node_id = 1;
    assert!(one.operator_check().unwrap().is_none());
    one.operator.country.clear();
    let message = one.operator_check().unwrap_err();
    assert!(message.contains("operator.country"), "{message}");
    assert!(!message.contains("operator.name"), "{message}");
    // Spaces alone are no value.
    one.operator.country = "   ".to_owned();
    assert!(one.operator_check().is_err());
    // A production node publishes its operator whatever the sign up mode: people with accounts
    // are still subjects of the notice, and sign up can be opened again with one edit.
    cfg.auth.signup_mode = sn_core::SignupMode::Closed;
    assert!(cfg.operator_check().is_err());
}

#[test]
fn development_with_sign_up_closed_has_nothing_to_say() {
    let mut cfg = Config::load(&deploy("dev.toml")).unwrap();
    cfg.auth.signup_mode = sn_core::SignupMode::Closed;
    assert!(cfg.operator_check().unwrap().is_none());
}

#[test]
fn a_field_of_invisible_characters_is_no_value() {
    let mut cfg = load_text("operator-blank", &with_operator(&FULL_OPERATOR)).unwrap();
    assert!(cfg.operator.is_complete());
    for blank in [
        "\u{200B}",
        "\u{FEFF}",
        "\u{202E}",
        " \u{200B} \u{00A0} ",
        "\u{2060}\u{200D}",
        "---",
        "()",
    ] {
        for key in [
            "operator.name",
            "operator.privacy_contact",
            "operator.supervisory_authority_name",
            "operator.country",
            "operator.transfers",
            "operator.contact_languages",
        ] {
            let mut op = cfg.operator.clone();
            match key {
                "operator.name" => op.name = blank.to_owned(),
                "operator.privacy_contact" => op.privacy_contact = blank.to_owned(),
                "operator.supervisory_authority_name" => {
                    op.supervisory_authority_name = blank.to_owned()
                }
                "operator.country" => op.country = blank.to_owned(),
                "operator.transfers" => op.transfers = blank.to_owned(),
                _ => op.contact_languages = blank.to_owned(),
            }
            assert_eq!(op.missing_required(), [key], "{blank:?} in {key}");
        }
    }
    cfg.operator.name = "\u{0645}\u{0624}\u{0633}\u{0633}\u{0629}".to_owned();
    assert!(cfg.operator.is_complete(), "an Arabic name is a value");
    cfg.operator.name = "A".to_owned();
    assert!(cfg.operator.is_complete(), "one letter is a value");
    cfg.operator.name = "7".to_owned();
    assert!(cfg.operator.is_complete(), "one digit is a value");
}

#[test]
fn invisible_and_direction_characters_are_refused_in_every_operator_field() {
    for key in [
        "name",
        "postal_address",
        "privacy_contact",
        "supervisory_authority_name",
        "supervisory_authority_url",
        "country",
        "eu_representative",
        "dpo_contact",
        "transfers",
        "contact_languages",
        "processors",
    ] {
        for bad in [
            "\\u200B",
            "\\uFEFF",
            "\\u202E",
            "\\u202A",
            "\\u2066",
            "\\u2069",
            "\\u200E",
            "\\u200F",
            "\\u061C",
            "\\u2060",
            "\\u00AD",
            "\\U000E0041",
            "x\\u200Bx",
            "https://example.org/\\u202Ex",
            "a@example.org\\u200B",
        ] {
            let text = with_operator(&[&format!("{key} = \"{bad}\"")]);
            assert!(
                matches!(
                    load_text("operator-invisible", &text),
                    Err(ConfigError::Invalid(_))
                ),
                "{key} {bad} was accepted"
            );
        }
    }
}

/// The operator fields that hold free text, with whether line breaks are allowed in them.
const TEXT_FIELDS: [(&str, bool); 8] = [
    ("name", false),
    ("postal_address", true),
    ("supervisory_authority_name", false),
    ("country", false),
    ("eu_representative", true),
    ("transfers", true),
    ("contact_languages", false),
    ("processors", true),
];

fn operator_field(key: &str, value: &str) -> Result<sn_core::OperatorConfig, ConfigError> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let text = with_operator(&[&format!("{key} = \"{value}\"")]);
    load_text(&format!("operator-joiner-{n}"), &text).map(|cfg| cfg.operator)
}

fn field_of<'a>(op: &'a sn_core::OperatorConfig, key: &str) -> &'a str {
    match key {
        "name" => &op.name,
        "postal_address" => &op.postal_address,
        "supervisory_authority_name" => &op.supervisory_authority_name,
        "country" => &op.country,
        "eu_representative" => &op.eu_representative,
        "transfers" => &op.transfers,
        "contact_languages" => &op.contact_languages,
        _ => &op.processors,
    }
}

#[test]
fn a_joiner_between_letters_or_marks_and_a_variation_selector_after_a_character_are_accepted() {
    for (key, _) in TEXT_FIELDS {
        for good in [
            // Persian: a half space inside a word.
            "\u{0645}\u{06CC}\u{200C}\u{0634}\u{0648}\u{062F}",
            // Hindi: a conjunct made with a joiner after a virama (a mark).
            "\u{0915}\u{094D}\u{200D}\u{0937}",
            // A Japanese name with an ideographic variation selector.
            "\u{845B}\u{E0100}",
            "\u{845B}\u{E01EF}",
            // A text variation selector after a symbol.
            "\u{2764}\u{FE0F}",
            "Caf\u{00E9} \u{0645}\u{06CC}\u{200C}\u{0634}\u{0648}\u{062F}",
        ] {
            let op = operator_field(key, good)
                .unwrap_or_else(|e| panic!("{key} refused {good:?}: {e:?}"));
            assert_eq!(field_of(&op, key), good, "{key} must keep the bytes");
        }
    }
}

#[test]
fn a_direction_mark_after_a_visible_character_is_accepted() {
    // The Arabic name, then a Latin tail in brackets: the mark after the closing bracket keeps the
    // bracket and the full stop with the Latin run.
    let arabic = "\u{062C}\u{0645}\u{0639}\u{064A}\u{0629} (Example Assoc.)";
    for (key, _) in TEXT_FIELDS {
        for good in [
            format!("{arabic}\u{200E}"),
            format!("{arabic}\u{200F}"),
            "Example Assoc.\u{200E}".to_owned(),
            "a\u{200E}b".to_owned(),
            "(1)\u{200F}".to_owned(),
        ] {
            let op = operator_field(key, &good)
                .unwrap_or_else(|e| panic!("{key} refused {good:?}: {e:?}"));
            assert_eq!(field_of(&op, key), good, "{key} must keep the bytes");
        }
    }
}

#[test]
fn a_direction_mark_anywhere_else_is_refused() {
    for (key, _) in TEXT_FIELDS {
        for bad in [
            "\u{200E}",
            "\u{200F}",
            "\u{200E}abc",
            "abc \u{200E}",
            "abc\u{200E}\u{200E}",
            "abc\u{200E}\u{200F}",
            "abc\u{200F}\u{200E}",
            "abc\t\u{200E}",
            // A mark cannot make a value: it still needs a letter or a digit.
            "(.)\u{200E}",
            "\u{200E}\u{200F}",
            // Every other direction control stays refused beside a mark.
            "abc\u{200E}\u{202E}",
            "abc\u{061C}",
            "abc\u{2067}",
        ] {
            assert!(
                matches!(operator_field(key, bad), Err(ConfigError::Invalid(_))),
                "{key} accepted {bad:?}"
            );
        }
    }
    for key in [
        "postal_address",
        "eu_representative",
        "transfers",
        "processors",
    ] {
        assert!(
            matches!(
                // `\n` is the TOML escape for a line break, which the file then holds.
                operator_field(key, "abc\\n\u{200E}"),
                Err(ConfigError::Invalid(_))
            ),
            "{key} accepted a mark after a line break"
        );
    }
}

#[test]
fn a_joiner_that_is_not_between_letters_or_marks_is_refused() {
    for (key, _) in TEXT_FIELDS {
        for bad in [
            "\u{200C}",
            "\u{200D}",
            "a\u{200C}\u{200C}b",
            "a\u{200D}\u{200D}b",
            "\u{200D}abc",
            "abc\u{200C}",
            "a \u{200D}b",
            "a\u{200C} b",
            "1\u{200C}2",
            "a\u{200C}1",
            "1\u{200D}a",
            "a-\u{200D}b",
            // Marks with no base letter before the joiner, wherever they sit in the value.
            "\u{0301}\u{200D}\u{0301}Acme",
            "Acme \u{0301}\u{200D}\u{0301}",
            "1\u{0301}\u{200D}\u{0301}",
            "\u{0301}\u{200C}\u{0301}",
        ] {
            assert!(
                matches!(operator_field(key, bad), Err(ConfigError::Invalid(_))),
                "{key} accepted {bad:?}"
            );
        }
    }
}

#[test]
fn a_variation_selector_that_does_not_follow_a_visible_character_is_refused() {
    for (key, _) in TEXT_FIELDS {
        for bad in [
            "\u{FE0F}",
            "\u{E0100}",
            "\u{FE0F}a",
            "a \u{FE0F}",
            "a\u{FE0F}\u{FE0F}",
            "a\u{200B}\u{FE0F}",
            // A character that cannot take one: a letter, a digit, punctuation, a mark.
            "Acme\u{FE0F}",
            "Acme\u{FE0E}",
            "1\u{FE0F}",
            "Acme!\u{FE0F}",
            "\u{0301}\u{FE0F}Acme",
            "a\u{0301}\u{FE0F}",
            "\u{0645}\u{FE0F}",
            "a\u{E0100}",
            "\u{2764}\u{FE0F}\u{FE0F}",
            // The Mongolian variation selectors stay refused.
            "\u{1820}\u{180B}",
        ] {
            assert!(
                matches!(operator_field(key, bad), Err(ConfigError::Invalid(_))),
                "{key} accepted {bad:?}"
            );
        }
    }
}

#[test]
fn every_other_invisible_character_is_refused_alone_and_inside_a_word() {
    let ranges: [(u32, u32); 16] = [
        (0x00AD, 0x00AD),
        (0x034F, 0x034F),
        (0x061C, 0x061C),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200B),
        (0x202A, 0x202E),
        (0x2060, 0x206F),
        (0x3164, 0x3164),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF9, 0xFFFB),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0000, 0xE00FF),
    ];
    let tags = (0xE01F0, 0xE0FFF);
    for (low, high) in ranges.into_iter().chain([tags]) {
        // Every character of a short range; the two ends and every 97th of a long one (each load
        // reads a file, and the tag block holds thousands).
        let step = if high - low < 64 { 1 } else { 97 };
        let codes = (low..=high).step_by(step).chain([high]);
        for code in codes {
            let c = char::from_u32(code).expect("a scalar value");
            for bad in [
                c.to_string(),
                format!("a{c}b"),
                format!("\u{0645}{c}\u{0634}"),
            ] {
                assert!(
                    matches!(operator_field("name", &bad), Err(ConfigError::Invalid(_))),
                    "name accepted U+{code:04X} in {bad:?}"
                );
            }
        }
    }
}

#[test]
fn a_line_or_paragraph_separator_is_refused_in_a_single_line_field() {
    for (key, _) in TEXT_FIELDS {
        for bad in ["\u{2028}", "a\u{2028}b", "a\u{2029}b"] {
            assert!(
                matches!(operator_field(key, bad), Err(ConfigError::Invalid(_))),
                "{key} accepted {bad:?}"
            );
        }
    }
}

#[test]
fn a_line_feed_stays_allowed_in_the_multi_line_fields() {
    for (key, lines) in TEXT_FIELDS {
        if !lines {
            continue;
        }
        let op = operator_field(key, "Rue 1\\nBern").unwrap_or_else(|e| panic!("{key}: {e:?}"));
        assert_eq!(field_of(&op, key), "Rue 1\nBern");
    }
}

#[test]
fn a_variation_selector_is_accepted_after_an_emoji_a_symbol_or_an_ideograph() {
    for (key, _) in TEXT_FIELDS {
        for good in [
            "\u{2764}\u{FE0F}",
            "\u{2764}\u{FE0E}",
            "\u{1F600}\u{FE0F}",
            "\u{00A9}\u{FE0F}",
            "\u{2211}\u{FE0E}",
            "\u{845B}\u{E0100}",
            "\u{845B}\u{FE00}",
            "\u{20000}\u{E0101}",
            "Acme \u{2764}\u{FE0F}",
        ] {
            let op = operator_field(key, good)
                .unwrap_or_else(|e| panic!("{key} refused {good:?}: {e:?}"));
            assert_eq!(field_of(&op, key), good);
        }
    }
}

#[test]
fn operator_addresses_refuse_a_scheme_in_capitals_or_a_second_one() {
    for bad in [
        "MAILTO:privacy@example.org",
        "Mailto:privacy@example.org",
        "mailto:mailto:privacy@example.org",
        "HTTPS://example.org/privacy",
    ] {
        let text = with_operator(&[&format!("privacy_contact = \"{bad}\"")]);
        assert!(
            matches!(
                load_text("operator-scheme", &text),
                Err(ConfigError::Invalid(_))
            ),
            "{bad}"
        );
    }
}

#[test]
fn the_new_operator_keys_have_limits() {
    for (key, limit, lines) in [
        ("transfers", 500, true),
        ("contact_languages", 200, false),
        ("processors", 500, true),
    ] {
        let at = with_operator(&[&format!("{key} = \"{}\"", "a".repeat(limit))]);
        assert!(
            load_text("operator-new-at", &at).is_ok(),
            "{key} at {limit}"
        );
        let over = with_operator(&[&format!("{key} = \"{}\"", "a".repeat(limit + 1))]);
        assert!(
            matches!(
                load_text("operator-new-over", &over),
                Err(ConfigError::Invalid(_))
            ),
            "{key} over {limit}"
        );
        let broken = with_operator(&[&format!("{key} = \"a\\nb\"")]);
        assert_eq!(
            load_text("operator-new-lines", &broken).is_ok(),
            lines,
            "{key}"
        );
    }
}

/// The values the notice shows are bounded, so a file cannot make it say something absurd.
#[test]
fn the_terms_version_is_at_least_one() {
    // Zero would leave the legal pages saying they need the server for good, and a sign up could
    // never carry a version the pages show.
    for good in [1, 2, i32::MAX] {
        let text = set_line(
            &example_text(),
            "terms_version",
            &format!("terms_version = {good}"),
        );
        assert!(
            load_text("terms-good", &text).is_ok(),
            "terms_version = {good}"
        );
    }
    for bad in [0, -1, i32::MIN] {
        let text = set_line(
            &example_text(),
            "terms_version",
            &format!("terms_version = {bad}"),
        );
        assert!(
            matches!(load_text("terms-bad", &text), Err(ConfigError::Invalid(_))),
            "terms_version = {bad} was accepted"
        );
    }
}

#[test]
fn retention_and_age_values_are_bounded() {
    let cases = [
        ("min_age_years", 13, 21),
        ("deletion_grace_days", 1, 90),
        ("export_ttl_days", 1, 30),
        ("audit_retention_days", 1, 3650),
        ("report_retention_days", 1, 3650),
        ("notification_retention_days", 1, 365),
        ("evidence_hold_days", 1, 365),
        ("message_retention_days", 1, 365),
        ("session_absolute_days", 1, 365),
        // A second to ten minutes of video, and a reset session of an hour to a week.
        ("max_video_duration_ms", 1_000, 600_000),
        ("identity_reset_session_hours", 1, 168),
    ];
    for (key, low, high) in cases {
        for good in [low, high] {
            let mut text = set_line(&example_text(), key, &format!("{key} = {good}"));
            if key == "session_absolute_days" {
                // The idle limit may not pass the absolute one.
                text = set_line(&text, "session_idle_days", "session_idle_days = 1");
            }
            assert!(load_text("bound-good", &text).is_ok(), "{key} = {good}");
        }
        for bad in [low - 1, high + 1] {
            let text = set_line(&example_text(), key, &format!("{key} = {bad}"));
            assert!(
                matches!(load_text("bound-bad", &text), Err(ConfigError::Invalid(_))),
                "{key} = {bad} was accepted"
            );
        }
    }
    // A session is not idle for longer than it can live.
    let text = set_line(
        &example_text(),
        "session_idle_days",
        "session_idle_days = 91",
    );
    assert!(matches!(
        load_text("idle-over-absolute", &text),
        Err(ConfigError::Invalid(_))
    ));
    let text = set_line(
        &example_text(),
        "session_idle_days",
        "session_idle_days = 0",
    );
    assert!(matches!(
        load_text("idle-zero", &text),
        Err(ConfigError::Invalid(_))
    ));
}

#[test]
fn development_with_missing_operator_details_warns_instead() {
    let mut cfg = Config::load(&deploy("dev.toml")).unwrap();
    assert!(!cfg.is_production());
    assert_eq!(cfg.auth.signup_mode, sn_core::SignupMode::Open);
    let warning = cfg.operator_check().unwrap().expect("a warning");
    assert!(warning.contains("operator.name"), "{warning}");
    assert!(warning.contains("not published"), "{warning}");
    cfg.operator = load_text("operator-dev", &with_operator(&FULL_OPERATOR))
        .unwrap()
        .operator;
    assert!(cfg.operator_check().unwrap().is_none());
}

#[test]
fn environment_is_production_unless_the_file_says_development() {
    let cfg = Config::load(&deploy("config.example.toml")).unwrap();
    assert_eq!(cfg.environment, sn_core::Environment::Production);
    assert!(cfg.is_production());
    // A missing key is production too: the safe reading.
    let without: String = example_text()
        .lines()
        .filter(|line| !line.starts_with("environment"))
        .map(|line| format!("{line}\n"))
        .collect();
    let cfg = load_text("environment-absent", &without).unwrap();
    assert_eq!(cfg.environment, sn_core::Environment::Production);
    // Only the two words are accepted.
    for bad in ["environment = \"staging\"", "environment = \"Production\""] {
        let text = set_line(&example_text(), "environment", bad);
        assert!(
            matches!(
                load_text("environment-bad", &text),
                Err(ConfigError::Parse(_))
            ),
            "{bad}"
        );
    }
    let text = set_line(
        &example_text(),
        "environment",
        "environment = \"development\"",
    );
    let cfg = load_text("environment-dev", &text).unwrap();
    assert!(!cfg.is_production());
}

#[test]
fn a_high_node_id_does_not_make_a_node_development() {
    // The node id only keeps ids apart; ids from 1000 up once meant "test node".
    let text = set_line(
        &set_line(&example_text(), "node_id", "node_id = 1000"),
        "cli_node_id",
        "cli_node_id = 1001",
    );
    let cfg = load_text("high-node-production", &text).unwrap();
    assert!(cfg.is_production());
    let message = cfg.operator_check().unwrap_err();
    assert!(message.contains("operator.name"), "{message}");
}

#[cfg(target_os = "linux")]
#[test]
fn the_weak_sandbox_follows_the_environment_not_the_node_id() {
    let weak = set_line(
        &example_text(),
        "allow_weak_sandbox",
        "allow_weak_sandbox = true",
    );
    // Node ids 1000 and up in production: refused.
    let high = set_line(
        &set_line(&weak, "node_id", "node_id = 1000"),
        "cli_node_id",
        "cli_node_id = 1001",
    );
    assert!(matches!(
        load_text("weak-high-production", &high),
        Err(ConfigError::Invalid(_))
    ));
    // Node id 1 in development: accepted.
    let dev = set_line(&weak, "environment", "environment = \"development\"");
    assert!(load_text("weak-low-development", &dev).is_ok());
}

#[test]
fn the_dev_and_bench_files_say_development_and_the_tests_config_too() {
    for file in ["dev.toml", "bench.toml"] {
        let cfg = Config::load(&deploy(file)).unwrap();
        assert_eq!(cfg.environment, sn_core::Environment::Development, "{file}");
    }
    assert!(!Config::for_tests().is_production());
}

#[test]
fn operator_addresses_refuse_a_name_and_password_before_the_host() {
    for bad in [
        "https://user:pw@evil.example.org/",
        "https://user@evil.example.org/",
        "https://@evil.example.org/",
        "https://evil.example.org@dpa.example.org/",
    ] {
        for key in [
            "supervisory_authority_url",
            "privacy_contact",
            "dpo_contact",
        ] {
            let mut lines: Vec<String> = FULL_OPERATOR
                .iter()
                .filter(|l| !l.starts_with(&format!("{key} ")))
                .map(|l| (*l).to_owned())
                .collect();
            lines.push(format!("{key} = \"{bad}\""));
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            let result = load_text("userinfo", &with_operator(&refs));
            assert!(result.is_err(), "{key} accepted {bad}");
        }
    }
    // An at sign after the host is part of a path or a query and stays allowed.
    let mut lines: Vec<String> = FULL_OPERATOR
        .iter()
        .filter(|l| !l.starts_with("supervisory_authority_url "))
        .map(|l| (*l).to_owned())
        .collect();
    lines.push("supervisory_authority_url = \"https://dpa.example.org/@team\"".to_owned());
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    assert!(load_text("at-in-path", &with_operator(&refs)).is_ok());
}

/// The Instants archive time (`instants.archive_days`): 1 to 365 days, 365 when the table is
/// left out, and the example documents it.
#[test]
fn config_instants_archive_days_is_one_to_365() {
    let example = Config::load(&deploy("config.example.toml")).unwrap();
    assert_eq!(example.instants.archive_days, 365);
    for file in ["dev.toml", "bench.toml"] {
        let cfg = Config::load(&deploy(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(cfg.instants.archive_days, 365, "{file}");
    }
    let text = example_text();
    assert!(
        text.contains("[instants]\narchive_days = 365\n"),
        "the example has no instants table"
    );
    for (n, days) in ["0", "366", "-1"].into_iter().enumerate() {
        let changed = text.replacen(
            "[instants]\narchive_days = 365\n",
            &format!("[instants]\narchive_days = {days}\n"),
            1,
        );
        assert!(
            load_text(&format!("instants-refused-{n}"), &changed).is_err(),
            "archive_days = {days}"
        );
    }
    for (n, days) in ["1", "30", "365"].into_iter().enumerate() {
        let changed = text.replacen(
            "[instants]\narchive_days = 365\n",
            &format!("[instants]\narchive_days = {days}\n"),
            1,
        );
        let cfg = load_text(&format!("instants-taken-{n}"), &changed).unwrap();
        assert_eq!(cfg.instants.archive_days, days.parse::<u32>().unwrap());
    }
}
