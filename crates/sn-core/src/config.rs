//! The configuration file (DESIGN 4.13). It is read once at start; unknown keys are an error.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// The text of `deploy/config.example.toml`, built into the crate; `Config::for_tests` starts
/// from it.
const EXAMPLE: &str = include_str!("../../../deploy/config.example.toml");

/// The node ids `Config::for_tests` uses. A node id only keeps ids apart; it says nothing about
/// whether a node is a production node (see `Environment`).
const TEST_NODE: u16 = 1000;

/// Node ids must fit in the 10 node bits of an id.
const NODE_LIMIT: u16 = 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Whether this node serves real people. Absent means production.
    #[serde(default)]
    pub environment: Environment,
    pub node_id: u16,
    pub cli_node_id: u16,
    pub http: HttpConfig,
    pub database: DatabaseConfig,
    pub storage: StorageConfig,
    pub media: MediaConfig,
    pub feed: FeedConfig,
    pub chat: ChatConfig,
    /// May be left out of the file: its keys then take their defaults.
    #[serde(default)]
    pub hub: HubConfig,
    /// May be left out of the file: stage 2 ranking is then off.
    #[serde(default)]
    pub rank: RankConfig,
    /// May be left out of the file: its key then takes its default.
    #[serde(default)]
    pub instants: InstantsConfig,
    pub auth: AuthConfig,
    pub limits: Vec<RateRule>,
    pub safety: SafetyConfig,
    pub log: LogConfig,
    /// Who runs this instance. May be left out of the file, which only matters once sign up is
    /// open (see `Config::operator_check`).
    #[serde(default)]
    pub operator: OperatorConfig,
}

/// What a node is for. Production is the default, so a file that does not say is held to the
/// strict rules (the operator's details, no weak sandbox); development is something a file asks
/// for in words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    #[default]
    Production,
    Development,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    pub listen: SocketAddr,
    pub metrics_listen: SocketAddr,
    pub public_origin: String,
    pub source_url: String,
    pub max_json_body_bytes: usize,
    /// How long a request body on any route but the upload `PUT` may take to arrive whole.
    pub body_read_timeout_ms: u64,
    /// How many connections each listener serves at once; more wait in the kernel's backlog.
    pub max_connections: usize,
    pub dev_serve_media: bool,
}

/// Database settings. `Debug` hides any password in the URLs, because they may come from the
/// environment with one.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    pub url: String,
    pub migrate_url: Option<String>,
    pub max_connections: u32,
    pub statement_timeout_ms: u64,
    /// `idle_in_transaction_session_timeout` of every pool connection: a transaction left
    /// idle this long, as by a client that lost its connection, is ended and rolled back.
    pub idle_in_transaction_timeout_ms: u64,
    pub acquire_timeout_ms: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageConfig {
    pub root: PathBuf,
    pub public_media_prefix: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaConfig {
    pub video_enabled: bool,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub max_image_bytes: u64,
    pub max_video_bytes: u64,
    pub max_attachment_bytes: u64,
    pub max_archive_bytes: u64,
    pub max_video_duration_ms: u32,
    pub max_image_pixels: u64,
    pub image_widths: Vec<u32>,
    pub jpeg_quality: u8,
    pub image_workers: usize,
    pub video_workers: usize,
    pub worker_memory_limit_bytes: u64,
    pub worker_cpu_seconds: u64,
    pub av1_enabled: bool,
    pub quota_daily_bytes: u64,
    pub quota_total_bytes: u64,
    pub max_open_media_per_user: u32,
    pub max_open_uploads_per_user: u32,
    pub upload_idle_timeout_ms: u64,
    pub upload_idle_expiry_minutes: u32,
    pub max_running_media_jobs_per_user: u32,
    pub allow_weak_sandbox: bool,
    pub min_free_disk_percent: u8,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedConfig {
    pub ranked_enabled: bool,
    pub timeline_capacity: usize,
    pub fanout_follower_threshold: u32,
    pub timeline_cache_bytes: u64,
    pub timeline_idle_days: u32,
    pub counter_flush_ms: u64,
    pub event_flush_ms: u64,
    pub ranked_window_hours: u32,
    pub reels_window_days: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatConfig {
    pub enabled: bool,
    pub max_devices_per_user: u32,
    pub max_group_members: u32,
    pub key_package_target: u32,
    pub message_retention_days: u32,
    pub max_application_bytes: usize,
    pub max_commit_bytes: usize,
    pub max_welcome_bytes: usize,
    pub max_adds_per_commit: u32,
    pub message_body_limit_bytes: usize,
    pub ws_push_max_bytes: usize,
    pub certificate_days: u32,
}

/// The WebSocket hub (DESIGN 4.2.11). `sn_hub::HubConfig::new` takes the same two values, and
/// the check at start refuses what it refuses, so a configuration that loads never fails there.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HubConfig {
    /// Sockets in the whole hub, 1 to 1,000,000 (20,000); one client address may hold a tenth.
    pub max_connections: usize,
    /// How long a socket stays open while no answered session check confirms it, 1 to 1,440
    /// minutes (10).
    pub unconfirmed_close_minutes: u64,
}

impl Default for HubConfig {
    fn default() -> HubConfig {
        HubConfig {
            max_connections: 20_000,
            unconfirmed_close_minutes: 10,
        }
    }
}

/// Instants (DESIGN 4.4.5, 4.11).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstantsConfig {
    /// How long an author keeps their sent instants in their private archive, 1 to 365 days
    /// (365). A job deletes an instant and its photo this long after it was sent.
    pub archive_days: u32,
}

impl Default for InstantsConfig {
    fn default() -> InstantsConfig {
        InstantsConfig { archive_days: 365 }
    }
}

/// Stage 2 ranking (DESIGN 4.8.5, 4.7.3). Off unless `enabled`; the plain feeds never depend on
/// it, and every failure of it falls back to them for the request.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RankConfig {
    /// Whether `ranked` pages are ordered by the learned model (false).
    pub enabled: bool,
    /// The folder holding `user_vectors.snv`, `item_vectors.snv` and one `model_<event>.txt` for
    /// each event whose weight is not 0 (empty). Read once at start.
    pub model_dir: String,
    /// What the ranking of one request may spend, 10 to 5,000 milliseconds (150).
    pub budget_ms: u64,
    /// The days, 1 to 90, the operator keeps the model files, the user vectors and the training
    /// files made from the records. Required when `enabled`, ignored otherwise.
    #[serde(deserialize_with = "whole_days")]
    pub records_days: Option<u32>,
    /// The weight of each predicted event (DESIGN 4.8.5). Set by the maintainers; no default.
    pub value_model: Option<ValueModelConfig>,
}

/// `rank.records_days` as a whole number of days. Anything else (a string, a fraction, a negative
/// number) is refused naming the key and the range, not with the type the parser expected.
fn whole_days<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Days {
        Whole(i64),
        Other(serde::de::IgnoredAny),
    }
    match Option::<Days>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Days::Whole(n)) => u32::try_from(n).map(Some).map_err(|_| wrong_days()),
        Some(Days::Other(_)) => Err(wrong_days()),
    }
}

fn wrong_days<E: serde::de::Error>() -> E {
    E::custom("rank.records_days must be a whole number of days from 1 to 90")
}

impl Default for RankConfig {
    fn default() -> RankConfig {
        RankConfig {
            enabled: false,
            model_dir: String::new(),
            budget_ms: 150,
            records_days: None,
            value_model: None,
        }
    }
}

/// `[rank.value_model]`: positive for the rewarded events, negative for the penalised ones.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueModelConfig {
    pub completion: f64,
    pub rewatch: f64,
    pub share: f64,
    pub comment: f64,
    /// Save has no feature in the first public version, so it may stay 0 (and is by default).
    #[serde(default)]
    pub save: f64,
    pub fast_skip: f64,
    pub not_interested: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    pub signup_mode: SignupMode,
    pub rp_id: String,
    pub rp_origin: String,
    pub session_absolute_days: u32,
    pub session_idle_days: u32,
    pub session_rotate_hours: u32,
    pub argon2_m_kib: u32,
    pub argon2_t: u32,
    pub argon2_p: u32,
    pub argon2_max_concurrent: usize,
    pub argon2_queue: usize,
    pub min_age_years: u8,
    pub terms_version: i32,
    pub step_up_window_minutes: u32,
    pub identity_reset_session_hours: u32,
    /// Minutes after an account is created during which an identical sign up resumes it
    /// (DESIGN 4.4.3), 1 to 60.
    pub signup_resume_minutes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignupMode {
    Open,
    Invite,
    Closed,
}

/// An action the in-memory rate limiter counts (DESIGN 4.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateAction {
    Signup,
    Login,
    PasskeyLogin,
    PasskeyFinish,
    PasskeyFinishCeiling,
    Recover,
    StepUp,
    Post,
    Comment,
    Like,
    Follow,
    FollowNewUser,
    Report,
    Notice,
    Upload,
    ChatSend,
    ConversationCreate,
    KeyPackageClaim,
    Search,
    Feed,
    Export,
    GraphRead,
    PostDelete,
    Device,
    Block,
    Note,
}

/// What a rate rule is keyed by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateKeyKind {
    User,
    Ip,
    Name,
    /// A pair of users: the caller and the user the request is about.
    Pair,
}

/// One row of the rate table: `per_hour` sustained, `burst` at once.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateRule {
    pub action: RateAction,
    pub key: RateKeyKind,
    pub per_hour: u32,
    pub burst: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafetyConfig {
    pub deletion_grace_days: u32,
    pub export_ttl_days: u32,
    pub audit_retention_days: u32,
    pub report_retention_days: u32,
    pub notification_retention_days: u32,
    pub evidence_hold_days: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogConfig {
    pub level: String,
    pub json: bool,
}

/// Who runs this instance and how to reach them (the controller of the personal data, in the
/// words of the GDPR). The software cannot know this, so it lives in the configuration and is
/// published through `GET /meta`; the privacy notice and the terms show it. Every field may be
/// left empty, which means "not given". All of it is public by nature.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OperatorConfig {
    /// The legal name of the person or organisation running the instance (200 characters).
    pub name: String,
    /// A postal address, free text, line breaks allowed (500 characters). A natural person may
    /// leave it out where the law of their country allows it.
    pub postal_address: String,
    /// Where people send privacy requests: an email address, a `mailto:` address or an `https://`
    /// page (254 characters).
    pub privacy_contact: String,
    /// The supervisory authority people may complain to (200 characters).
    pub supervisory_authority_name: String,
    /// Its web address, `https://` only (2048 characters).
    pub supervisory_authority_url: String,
    /// The country the operator is established in (100 characters).
    pub country: String,
    /// The representative in the European Union, when the operator is established outside it
    /// (500 characters, line breaks allowed).
    pub eu_representative: String,
    /// The data protection officer's contact, in the same forms as `privacy_contact`.
    pub dpo_contact: String,
    /// Where personal data goes outside the European Economic Area, and the safeguard used (500
    /// characters, line breaks allowed). The word `none` is the operator's statement that nothing
    /// leaves it: it is right only when the servers and every provider are inside the area.
    pub transfers: String,
    /// The languages the operator answers in, for the authorities and for people who write to
    /// them (200 characters).
    pub contact_languages: String,
    /// The providers that handle data for the operator, such as a hosting company (500
    /// characters, line breaks allowed). Optional.
    pub processors: String,
}

impl OperatorConfig {
    /// The keys a production node must give, as they are written in the file. A value counts
    /// as given when it holds at least one letter or digit, so spaces, zero width characters,
    /// direction controls and punctuation alone are no value.
    pub fn missing_required(&self) -> Vec<&'static str> {
        [
            ("operator.name", &self.name),
            ("operator.privacy_contact", &self.privacy_contact),
            (
                "operator.supervisory_authority_name",
                &self.supervisory_authority_name,
            ),
            ("operator.country", &self.country),
            ("operator.transfers", &self.transfers),
            ("operator.contact_languages", &self.contact_languages),
        ]
        .into_iter()
        .filter(|(_, value)| !is_given(value))
        .map(|(key, _)| key)
        .collect()
    }

    /// Whether every required key is given.
    pub fn is_complete(&self) -> bool {
        self.missing_required().is_empty()
    }

    /// A file written on Windows breaks its lines with a carriage return and a line feed. In the
    /// four fields that may hold several lines that pair is one line break and becomes a line
    /// feed; a carriage return anywhere else stays and is refused with the other control
    /// characters.
    fn normalise_line_breaks(&mut self) {
        for value in [
            &mut self.postal_address,
            &mut self.eu_representative,
            &mut self.transfers,
            &mut self.processors,
        ] {
            if value.contains("\r\n") {
                *value = value.replace("\r\n", "\n");
            }
        }
    }

    fn validate(&self) -> Result<(), ConfigError> {
        for (key, value) in [
            ("name", &self.name),
            ("postal_address", &self.postal_address),
            ("privacy_contact", &self.privacy_contact),
            (
                "supervisory_authority_name",
                &self.supervisory_authority_name,
            ),
            ("supervisory_authority_url", &self.supervisory_authority_url),
            ("country", &self.country),
            ("eu_representative", &self.eu_representative),
            ("dpo_contact", &self.dpo_contact),
            ("transfers", &self.transfers),
            ("contact_languages", &self.contact_languages),
            ("processors", &self.processors),
        ] {
            if has_hidden_character(value) {
                return invalid(format!(
                    "operator.{key} holds an invisible or direction control character (such as a \
                     zero width space, a byte order mark or a right to left override), or a joiner, \
                     variation selector or direction mark in a place where it changes nothing"
                ));
            }
        }
        let text = [
            ("name", &self.name, 200, false),
            ("postal_address", &self.postal_address, 500, true),
            (
                "supervisory_authority_name",
                &self.supervisory_authority_name,
                200,
                false,
            ),
            ("country", &self.country, 100, false),
            ("eu_representative", &self.eu_representative, 500, true),
            ("transfers", &self.transfers, 500, true),
            ("contact_languages", &self.contact_languages, 200, false),
            ("processors", &self.processors, 500, true),
        ];
        for (key, value, limit, lines) in text {
            if value.chars().count() > limit {
                return invalid(format!("operator.{key} is longer than {limit} characters"));
            }
            if value
                .chars()
                .any(|c| c.is_control() && !(lines && c == '\n'))
            {
                return invalid(format!(
                    "operator.{key} holds a control character{}",
                    if lines {
                        " other than a line break"
                    } else {
                        ""
                    }
                ));
            }
            if value.contains(['\u{2028}', '\u{2029}']) {
                return invalid(format!(
                    "operator.{key} holds a line or paragraph separator, which is not a line break"
                ));
            }
        }
        for (key, value) in [
            ("privacy_contact", &self.privacy_contact),
            ("dpo_contact", &self.dpo_contact),
        ] {
            if value.chars().count() > 254 {
                return invalid(format!("operator.{key} is longer than 254 characters"));
            }
            if !value.is_empty() && !is_https_url(value) && !is_email(value) {
                return invalid(format!(
                    "operator.{key} must be an email address, a mailto: address or an https:// address"
                ));
            }
        }
        let url = &self.supervisory_authority_url;
        if url.chars().count() > 2_048 {
            return invalid("operator.supervisory_authority_url is longer than 2048 characters");
        }
        if !url.is_empty() && !is_https_url(url) {
            return invalid("operator.supervisory_authority_url must be an https:// address");
        }
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> Result<(), ConfigError> {
    Err(ConfigError::Invalid(message.into()))
}

/// Whether a required value says something: at least one letter or digit.
fn is_given(value: &str) -> bool {
    value.chars().any(char::is_alphanumeric)
}

/// A character that draws nothing or changes the direction of the text around it, and that is
/// refused wherever it stands: the soft hyphen, the zero width space, the Arabic letter mark,
/// embeddings, overrides and isolates, the byte order mark, the invisible fillers, the shorthand
/// and musical format controls and the tag characters. An operator's text is shown to the public,
/// so none of them may hide in it. The joiners, the variation selectors and the left to right and
/// right to left marks are not here: they have a use in some texts and are judged by what stands
/// around them (`has_hidden_character`).
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}'
        | '\u{034F}'
        | '\u{061C}'
        | '\u{115F}'..='\u{1160}'
        | '\u{17B4}'..='\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E00FF}'
        | '\u{E01F0}'..='\u{E0FFF}'
    )
}

/// The zero width non joiner and joiner, which scripts such as Persian, Urdu, Kurdish, Hindi and
/// Bengali use inside words.
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// The left to right mark and the right to left mark. A name in one script that ends in a Latin
/// phrase with punctuation, such as an Arabic name followed by "(Example Assoc.)", shows its
/// closing punctuation on the wrong side unless a mark follows it.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}')
}

/// The variation selectors that pick a form of the character before them: the ones of emoji and
/// symbols, and the ones of ideographs (some Japanese names).
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// A letter, by its Unicode general category (the letter group).
fn is_letter(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Letter
}

/// A combining mark, by its Unicode general category (the mark group).
fn is_mark(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Mark
}

/// A character that shows something: not a space, a control, an invisible character, a joiner, a
/// direction mark or a variation selector.
fn is_visible(c: char) -> bool {
    !(c.is_whitespace()
        || c.is_control()
        || is_invisible(c)
        || is_joiner(c)
        || is_direction_mark(c)
        || is_variation_selector(c))
}

/// Whether a variation selector may follow `c`: an emoji or other symbol (general category So,
/// Sk or Sm, which holds the emoji and the emoji modifiers) or an ideograph (a letter of the
/// unified ideograph, compatibility ideograph and extension blocks). After a Latin or other
/// letter, a digit, punctuation or a mark the selector changes nothing and is refused.
fn takes_variation_selector(c: char) -> bool {
    use unicode_properties::GeneralCategory::{
        MathSymbol, ModifierSymbol, OtherLetter, OtherSymbol,
    };
    match c.general_category() {
        OtherSymbol | ModifierSymbol | MathSymbol => true,
        OtherLetter => matches!(c,
            '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{3FFFF}'),
        _ => false,
    }
}

/// Whether a text hides something: an invisible character anywhere, a joiner that does not have
/// a letter or a mark after it and, before it, a letter once the combining marks directly before
/// it are skipped (so never at an end, never doubled, never next to a space, and never between
/// marks that have no base letter), a variation selector that does not follow a character that
/// can take one (`takes_variation_selector`), a direction mark that does not follow a visible
/// character (so a mark is never first, never doubled and never after a space), or a mark in a
/// value that holds no letter or digit, which it would make look like a value.
fn has_hidden_character(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let hidden = chars.iter().enumerate().any(|(i, &c)| {
        let before = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
        let after = chars.get(i + 1).copied();
        if is_joiner(c) {
            let base = chars.iter().take(i).rev().find(|&&p| !is_mark(p)).copied();
            !(base.is_some_and(is_letter) && after.is_some_and(|a| is_letter(a) || is_mark(a)))
        } else if is_variation_selector(c) {
            !before.is_some_and(takes_variation_selector)
        } else if is_direction_mark(c) {
            !before.is_some_and(is_visible)
        } else {
            is_invisible(c)
        }
    });
    hidden || (chars.iter().any(|&c| is_direction_mark(c)) && !is_given(value))
}

/// `https://` and a host, with no space or control character anywhere, and no `@` before the end of
/// the host: `https://name:password@host/` would show one host and lead to another.
fn is_https_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.contains('@')
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// `name@host`, optionally behind `mailto:`: one `@`, both sides given, no space or control
/// character.
fn is_email(value: &str) -> bool {
    let address = value.strip_prefix("mailto:").unwrap_or(value);
    let mut parts = address.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && !local.contains(':')
        && !domain.is_empty()
        && !address.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(String),
    Invalid(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(err) => write!(f, "cannot read the configuration: {err}"),
            ConfigError::Parse(msg) => write!(f, "cannot parse the configuration: {msg}"),
            ConfigError::Invalid(msg) => write!(f, "invalid configuration: {msg}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Reads the TOML file, applies the environment overrides, then validates.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(ConfigError::Io)?;
        let mut cfg: Config =
            toml::from_str(&text).map_err(|err| ConfigError::Parse(parse_message(&text, &err)))?;
        // Secrets need not be in the file: the database URLs may come from the environment.
        if let Some(url) = env_value("SND_DATABASE_URL")? {
            cfg.database.url = url;
        }
        if let Some(url) = env_value("SND_MIGRATE_DATABASE_URL")? {
            cfg.database.migrate_url = Some(url);
        }
        cfg.operator.normalise_line_breaks();
        cfg.validate()?;
        Ok(cfg)
    }

    /// The example configuration with node ids from the range reserved for tests.
    #[allow(
        clippy::expect_used,
        reason = "the example is compiled in and config_example_loads proves it parses"
    )]
    pub fn for_tests() -> Config {
        let mut cfg: Config = toml::from_str(EXAMPLE).expect("the example configuration parses");
        cfg.environment = Environment::Development;
        cfg.node_id = TEST_NODE;
        cfg.cli_node_id = TEST_NODE + 1;
        cfg
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.node_id >= NODE_LIMIT || self.cli_node_id >= NODE_LIMIT {
            return Err(ConfigError::Invalid(format!(
                "node_id and cli_node_id must be below {NODE_LIMIT}"
            )));
        }
        if self.node_id == self.cli_node_id {
            return Err(ConfigError::Invalid(
                // Ids are unique per node id within one process; distinct node ids keep the
                // server's ids apart from those of a command line process running beside it.
                "cli_node_id must differ from node_id".to_owned(),
            ));
        }
        if !media_prefix_ok(&self.storage.public_media_prefix) {
            return Err(ConfigError::Invalid(
                "storage.public_media_prefix must be an https:// address, a local http:// address \
                 or a path from the root, and end with a slash"
                    .to_owned(),
            ));
        }
        if self.http.max_connections == 0 {
            return Err(ConfigError::Invalid(
                "http.max_connections must be at least 1".to_owned(),
            ));
        }
        if self.limits.is_empty() {
            return Err(ConfigError::Invalid("limits must not be empty".to_owned()));
        }
        self.validate_limits()?;
        // On other targets there is no sandbox to weaken, so the setting is accepted there.
        if cfg!(target_os = "linux") && self.media.allow_weak_sandbox && self.is_production() {
            return Err(ConfigError::Invalid(
                "media.allow_weak_sandbox is refused on Linux unless environment is \"development\""
                    .to_owned(),
            ));
        }
        if !(1..=60).contains(&self.auth.signup_resume_minutes) {
            return Err(ConfigError::Invalid(
                "auth.signup_resume_minutes must be from 1 to 60".to_owned(),
            ));
        }
        if !(1..=1_000_000).contains(&self.hub.max_connections) {
            return Err(ConfigError::Invalid(
                "hub.max_connections must be from 1 to 1000000".to_owned(),
            ));
        }
        if !(1..=1_440).contains(&self.hub.unconfirmed_close_minutes) {
            return Err(ConfigError::Invalid(
                "hub.unconfirmed_close_minutes must be from 1 to 1440".to_owned(),
            ));
        }
        if !(1..=365).contains(&self.instants.archive_days) {
            return Err(ConfigError::Invalid(
                "instants.archive_days must be from 1 to 365".to_owned(),
            ));
        }
        if !(10..=5_000).contains(&self.rank.budget_ms) {
            return Err(ConfigError::Invalid(
                "rank.budget_ms must be from 10 to 5000".to_owned(),
            ));
        }
        if self.http.source_url.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "http.source_url must link the source of the running version (AGPL-3.0 section 13)"
                    .to_owned(),
            ));
        }
        self.validate_figures()?;
        self.operator.validate()
    }

    /// The days and years the privacy notice and the app state are published by `GET /meta`, so
    /// each is held to a range a person could believe: nothing is zero, and nothing is longer
    /// than the ceiling written here. The audit log is kept at least three years whatever the
    /// file says (the database enforces it), so its lower bound is not raised.
    fn validate_figures(&self) -> Result<(), ConfigError> {
        let safety = &self.safety;
        let figures: [(&str, u32, u32, u32); 11] = [
            ("auth.min_age_years", self.auth.min_age_years.into(), 13, 21),
            (
                "auth.session_absolute_days",
                self.auth.session_absolute_days,
                1,
                365,
            ),
            (
                "chat.message_retention_days",
                self.chat.message_retention_days,
                1,
                365,
            ),
            (
                "safety.deletion_grace_days",
                safety.deletion_grace_days,
                1,
                90,
            ),
            ("safety.export_ttl_days", safety.export_ttl_days, 1, 30),
            (
                "safety.audit_retention_days",
                safety.audit_retention_days,
                1,
                3_650,
            ),
            (
                "safety.report_retention_days",
                safety.report_retention_days,
                1,
                3_650,
            ),
            (
                "safety.notification_retention_days",
                safety.notification_retention_days,
                1,
                365,
            ),
            (
                "safety.evidence_hold_days",
                safety.evidence_hold_days,
                1,
                365,
            ),
            // A second to ten minutes of video, and a session that may reset an identity
            // without a recovery code once it is an hour to a week old.
            (
                "media.max_video_duration_ms",
                self.media.max_video_duration_ms,
                1_000,
                600_000,
            ),
            (
                "auth.identity_reset_session_hours",
                self.auth.identity_reset_session_hours,
                1,
                168,
            ),
        ];
        for (key, value, low, high) in figures {
            if !(low..=high).contains(&value) {
                return invalid(format!("{key} must be from {low} to {high}"));
            }
        }
        // The files of stage 2 are made from the records, so the operator says how long they
        // keep them, and the server does not start stage 2 without it.
        if self.rank.enabled
            && !self
                .rank
                .records_days
                .is_some_and(|d| (1..=90).contains(&d))
        {
            return invalid(
                "rank.records_days must be given, from 1 to 90, when rank.enabled is true: it is the \
                 number of days the operator keeps the model files, the user vectors and the \
                 training files made from the records",
            );
        }
        if self.auth.terms_version < 1 {
            return invalid("auth.terms_version must be at least 1");
        }
        if !(1..=self.auth.session_absolute_days).contains(&self.auth.session_idle_days) {
            return invalid(
                "auth.session_idle_days must be at least 1 and no more than auth.session_absolute_days",
            );
        }
        Ok(())
    }

    /// Whether this is a production node: the `environment` key, which is production when the
    /// file does not say.
    pub fn is_production(&self) -> bool {
        self.environment == Environment::Production
    }

    /// The rule for the operator's details. The required keys of `[operator]` must be given: a
    /// production node refuses to start without them (`Err`, naming the keys), whatever the
    /// sign up mode, because people with accounts are subjects of the privacy notice as much as
    /// people signing up. A development node starts and, unless sign up is closed, gets a
    /// warning to log (`Ok(Some)`); the privacy notice then says this instance has not
    /// published its operator details. With every key given there is nothing to say.
    pub fn operator_check(&self) -> Result<Option<String>, String> {
        let missing = self.operator.missing_required();
        if missing.is_empty() {
            return Ok(None);
        }
        let keys = missing.join(", ");
        if self.is_production() {
            Err(format!(
                "the operator's details are not published: {keys} {verb} missing from the \
                 configuration. Fill in the [operator] section",
                verb = if missing.len() == 1 { "is" } else { "are" }
            ))
        } else if self.auth.signup_mode == SignupMode::Closed {
            Ok(None)
        } else {
            Ok(Some(format!(
                "the operator's details are not published ({keys}): the privacy notice shows \
                 a banner saying so. A production node would refuse to start"
            )))
        }
    }
}

/// The rows of the rate limit table, one rule each: an action and the kind of key it counts.
const LIMIT_ROWS: [(RateAction, RateKeyKind); 30] = [
    (RateAction::Signup, RateKeyKind::Ip),
    (RateAction::Login, RateKeyKind::Ip),
    (RateAction::Login, RateKeyKind::Name),
    (RateAction::PasskeyLogin, RateKeyKind::Ip),
    (RateAction::PasskeyLogin, RateKeyKind::User),
    (RateAction::PasskeyFinish, RateKeyKind::Ip),
    (RateAction::PasskeyFinishCeiling, RateKeyKind::Ip),
    (RateAction::Recover, RateKeyKind::Ip),
    (RateAction::Recover, RateKeyKind::Name),
    (RateAction::StepUp, RateKeyKind::User),
    (RateAction::Post, RateKeyKind::User),
    (RateAction::Comment, RateKeyKind::User),
    (RateAction::Like, RateKeyKind::User),
    (RateAction::Follow, RateKeyKind::User),
    (RateAction::FollowNewUser, RateKeyKind::User),
    (RateAction::Report, RateKeyKind::User),
    (RateAction::Notice, RateKeyKind::Ip),
    (RateAction::Upload, RateKeyKind::User),
    (RateAction::ChatSend, RateKeyKind::User),
    (RateAction::ConversationCreate, RateKeyKind::User),
    (RateAction::KeyPackageClaim, RateKeyKind::User),
    (RateAction::KeyPackageClaim, RateKeyKind::Pair),
    (RateAction::Search, RateKeyKind::User),
    (RateAction::Feed, RateKeyKind::User),
    (RateAction::Export, RateKeyKind::User),
    (RateAction::GraphRead, RateKeyKind::User),
    (RateAction::PostDelete, RateKeyKind::User),
    (RateAction::Device, RateKeyKind::User),
    (RateAction::Block, RateKeyKind::User),
    (RateAction::Note, RateKeyKind::User),
];

impl Config {
    /// `limits` holds exactly one rule for each row of `LIMIT_ROWS`, each with a rate and a burst
    /// of at least one. A missing row would leave an action unlimited, so it is refused here
    /// rather than discovered by the limiter at run time.
    fn validate_limits(&self) -> Result<(), ConfigError> {
        for rule in &self.limits {
            let known = LIMIT_ROWS.contains(&(rule.action, rule.key));
            let count = self
                .limits
                .iter()
                .filter(|r| r.action == rule.action && r.key == rule.key)
                .count();
            if !known || count != 1 {
                return Err(ConfigError::Invalid(format!(
                    "limits must hold one rule for each of the {} documented rows; {:?} by {:?} is {}",
                    LIMIT_ROWS.len(),
                    rule.action,
                    rule.key,
                    if known { "listed twice" } else { "not a row" }
                )));
            }
            if rule.per_hour == 0 || rule.burst == 0 {
                return Err(ConfigError::Invalid(format!(
                    "limits: per_hour and burst of {:?} by {:?} must be at least 1",
                    rule.action, rule.key
                )));
            }
        }
        for (action, key) in LIMIT_ROWS {
            if !self
                .limits
                .iter()
                .any(|r| r.action == action && r.key == key)
            {
                return Err(ConfigError::Invalid(format!(
                    "limits has no rule for {action:?} by {key:?}"
                )));
            }
        }
        Ok(())
    }
}

/// The variable's value, `None` when unset; a value that is not Unicode is an error.
fn env_value(name: &str) -> Result<Option<String>, ConfigError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(ConfigError::Invalid(format!("{name} is not valid Unicode")))
        }
    }
}

/// A parse error as "<message> at line L, column C". toml's own Display quotes the offending
/// source line, which may hold a database password, so only the message and the position are
/// kept, and any double quoted value inside the message (serde quotes a mistyped string value)
/// is replaced by `***`.
fn parse_message(text: &str, err: &toml::de::Error) -> String {
    let message = mask_quoted(err.message());
    match err.span() {
        Some(span) => {
            let before = text.get(..span.start).unwrap_or(text);
            let line = before.matches('\n').count() + 1;
            let column = before
                .rsplit('\n')
                .next()
                .map_or(0, |start| start.chars().count())
                + 1;
            format!("{message} at line {line}, column {column}")
        }
        None => format!("{message} (no line known)"),
    }
}

/// `message` with every double quoted part replaced by `"***"`.
fn mask_quoted(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut parts = message.split('"');
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    let mut inside = true;
    for part in parts {
        out.push('"');
        out.push_str(if inside { "***" } else { part });
        inside = !inside;
    }
    out
}

/// The URL with any password replaced by `***`: the password of the user information (which ends
/// at the last `@` of the URL, query included, so a raw `/`, `?` or `@` in it is covered) and any
/// query parameter whose name contains "password". Text that is not a URL, such as a key and
/// value connection string, is shown as `***` whole.
fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "***".to_owned();
    };
    let mut out = format!("{scheme}://");
    let after_userinfo = match rest.rsplit_once('@') {
        Some((userinfo, after)) => {
            match userinfo.split_once(':') {
                Some((user, _)) => out.push_str(&format!("{user}:***")),
                None => out.push_str(userinfo),
            }
            out.push('@');
            after
        }
        None => rest,
    };
    let (host_and_path, query) = match after_userinfo.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (after_userinfo, None),
    };
    out.push_str(host_and_path);
    if let Some(query) = query {
        let masked: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, _)) if name.to_ascii_lowercase().contains("password") => {
                    format!("{name}=***")
                }
                _ => pair.to_owned(),
            })
            .collect();
        out.push('?');
        out.push_str(&masked.join("&"));
    }
    out
}

impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("url", &redact_url(&self.url))
            .field("migrate_url", &self.migrate_url.as_deref().map(redact_url))
            .field("max_connections", &self.max_connections)
            .field("statement_timeout_ms", &self.statement_timeout_ms)
            .field(
                "idle_in_transaction_timeout_ms",
                &self.idle_in_transaction_timeout_ms,
            )
            .field("acquire_timeout_ms", &self.acquire_timeout_ms)
            .finish()
    }
}

/// A base the server puts before a blob path: `https://host/...`, `http://` for a host on this
/// machine, or `/path` (not `//host`), ending with a slash.
fn media_prefix_ok(prefix: &str) -> bool {
    if !prefix.ends_with('/') {
        return false;
    }
    if let Some(rest) = prefix.strip_prefix("https://") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    if let Some(rest) = prefix.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        return matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    }
    prefix.starts_with('/') && !prefix.starts_with("//")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_debug_hides_password() {
        let mut cfg = Config::for_tests();
        cfg.database.url = "postgres://snd_app:s3cret-word@127.0.0.1:5433/snd".to_owned();
        cfg.database.migrate_url =
            Some("postgres://snd_owner:other-s3cret@127.0.0.1/snd".to_owned());
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(
            shown.contains("postgres://snd_app:***@127.0.0.1:5433/snd"),
            "{shown}"
        );

        let cases = [
            // A raw slash inside the password.
            (
                "postgres://snd_app:pa/s3cret@127.0.0.1/snd",
                "postgres://snd_app:***@127.0.0.1/snd",
            ),
            // The password as a query parameter, which sqlx accepts.
            (
                "postgres://snd_app@127.0.0.1/snd?sslmode=disable&password=s3cret-q",
                "postgres://snd_app@127.0.0.1/snd?sslmode=disable&password=***",
            ),
            (
                "postgres://snd_app@127.0.0.1/snd?PASSWORD=s3cret-q",
                "postgres://snd_app@127.0.0.1/snd?PASSWORD=***",
            ),
            // A key and value connection string is not a URL, so nothing of it is shown.
            (
                "host=127.0.0.1 user=snd_app password=s3cret-kv dbname=snd",
                "***",
            ),
            // No password: shown as is.
            (
                "postgres://snd_app@127.0.0.1:5433/snd",
                "postgres://snd_app@127.0.0.1:5433/snd",
            ),
        ];
        for (url, expected) in cases {
            cfg.database.url = url.to_owned();
            cfg.database.migrate_url = Some(url.to_owned());
            let shown = format!("{:?}", cfg.database);
            assert!(!shown.contains("s3cret"), "{shown}");
            assert_eq!(
                shown.matches(&format!("{expected:?}")).count(),
                2,
                "{shown}"
            );
        }
    }

    /// A password holding a raw `?` or `@` is hidden whole, and the host and the query survive.
    #[test]
    fn redact_url_hides_a_password_with_a_question_mark_or_an_at_sign() {
        let cases = [
            (
                "postgres://u:pa?ss@host/db",
                "pa?ss",
                "postgres://u:***@host/db",
            ),
            (
                "postgres://u:p@ss@host/db",
                "p@ss",
                "postgres://u:***@host/db",
            ),
            (
                "postgres://u:p@ss?x@host/db?sslmode=require",
                "p@ss?x",
                "postgres://u:***@host/db?sslmode=require",
            ),
        ];
        for (url, password, expected) in cases {
            let shown = redact_url(url);
            assert_eq!(shown, expected, "{url}");
            assert!(!shown.contains(password), "{shown}");
        }
        // No user information, and a user with no password: shown as is.
        for url in [
            "postgres://host/db?sslmode=require",
            "postgres://u@host:5433/db?sslmode=require",
        ] {
            assert_eq!(redact_url(url), url);
        }
    }
}
