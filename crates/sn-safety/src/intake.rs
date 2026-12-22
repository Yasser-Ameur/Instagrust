//! Report and notice intake: validation, the visibility a user report needs, the notice URL
//! mapping, the status token, and the inserts.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, EngagementKind, ErrorCode, Id, SocialEvent, Timestamp};
use sn_social::TargetType;

use crate::{Envelope, MessageEvidence, Safety};

/// The longest explanation, notice URL, reporter name and email, and message plaintext, in
/// characters (DESIGN 4.3.8).
pub(crate) const EXPLANATION_MAX: usize = 5_000;
pub(crate) const URL_MAX: usize = 2_048;
pub(crate) const NAME_MAX: usize = 200;
pub(crate) const EMAIL_MAX: usize = 254;
pub(crate) const PLAINTEXT_MAX: usize = 20_000;

/// The categories of DESIGN 4.4.3, stored as their number here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i16)]
pub enum Category {
    IllegalCsam = 1,
    IllegalTerrorism = 2,
    IllegalHate = 3,
    IllegalThreat = 4,
    IllegalPrivacy = 5,
    IllegalIp = 6,
    IllegalOther = 7,
    TermsNudity = 8,
    TermsHarassment = 9,
    TermsSpam = 10,
    TermsSelfHarm = 11,
    TermsImpersonation = 12,
    TermsOther = 13,
}

const CATEGORIES: [(Category, &str); 13] = [
    (Category::IllegalCsam, "illegal_csam"),
    (Category::IllegalTerrorism, "illegal_terrorism"),
    (Category::IllegalHate, "illegal_hate"),
    (Category::IllegalThreat, "illegal_threat"),
    (Category::IllegalPrivacy, "illegal_privacy"),
    (Category::IllegalIp, "illegal_ip"),
    (Category::IllegalOther, "illegal_other"),
    (Category::TermsNudity, "terms_nudity"),
    (Category::TermsHarassment, "terms_harassment"),
    (Category::TermsSpam, "terms_spam"),
    (Category::TermsSelfHarm, "terms_self_harm"),
    (Category::TermsImpersonation, "terms_impersonation"),
    (Category::TermsOther, "terms_other"),
];

impl Category {
    pub fn from_name(name: &str) -> Option<Category> {
        CATEGORIES.iter().find(|(_, n)| *n == name).map(|(c, _)| *c)
    }

    pub fn name(self) -> &'static str {
        CATEGORIES
            .iter()
            .find(|(c, _)| *c == self)
            .map_or("terms_other", |(_, n)| n)
    }

    pub fn from_i16(v: i16) -> Option<Category> {
        CATEGORIES
            .iter()
            .find(|(c, _)| *c as i16 == v)
            .map(|(c, _)| *c)
    }

    /// Goes to the top of the queue and pages the on-call human (DESIGN 4.4.3, 4.14).
    pub fn urgent(self) -> bool {
        matches!(self, Category::IllegalCsam | Category::IllegalThreat)
    }
}

pub(crate) fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "not found")
}

fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

/// The bidirectional formatting characters, which reorder what a screen shows around them:
/// the Arabic letter mark U+061C, LRM and RLM, the embeddings and overrides U+202A to U+202E,
/// the isolates U+2066 to U+2069.
fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// What a field the server shows a moderator may not hold: C0 and C1 controls, DEL, and the
/// bidirectional formatting characters, which could make one text look like another.
fn is_control(c: char) -> bool {
    c.is_control() || is_bidi(c)
}

/// A free text the reporter writes for the moderators, an explanation: [`check_text`], and no
/// control or bidirectional formatting character but line feed and tab.
pub(crate) fn check_written(
    text: &str,
    max: usize,
    required: bool,
    what: &str,
) -> Result<(), ApiError> {
    check_text(text, max, required, what)?;
    if text
        .chars()
        .any(|c| is_control(c) && c != '\n' && c != '\t')
    {
        return Err(invalid(&format!(
            "{what} cannot hold control or bidirectional formatting characters"
        )));
    }
    Ok(())
}

/// A free text of at most `max` characters holding no U+0000, which PostgreSQL refuses in text;
/// `required` also refuses one that is empty or only white space.
pub(crate) fn check_text(
    text: &str,
    max: usize,
    required: bool,
    what: &str,
) -> Result<(), ApiError> {
    if text.chars().count() > max {
        return Err(invalid(&format!("{what} is at most {max} characters")));
    }
    if text.contains('\0') {
        return Err(invalid(&format!("{what} cannot hold U+0000")));
    }
    if required && text.trim().is_empty() {
        return Err(invalid(&format!("{what} is required")));
    }
    Ok(())
}

/// A name of 1 to 200 characters, not only white space, without control or bidirectional
/// formatting characters.
pub(crate) fn check_name(name: &str) -> Result<(), ApiError> {
    check_text(name, NAME_MAX, true, "reporter_name")?;
    if name.chars().any(is_control) {
        return Err(invalid(
            "reporter_name cannot hold control or bidirectional formatting characters",
        ));
    }
    Ok(())
}

/// An address of at most 254 characters with exactly one `@` between two non empty parts, and no
/// white space, control or bidirectional formatting character. Nothing is sent to it.
pub(crate) fn check_email(email: &str) -> Result<(), ApiError> {
    let bad = || invalid("reporter_email is not an email address");
    if email.chars().count() > EMAIL_MAX {
        return Err(invalid("reporter_email is at most 254 characters"));
    }
    if email.chars().any(|c| is_control(c) || c.is_whitespace()) {
        return Err(bad());
    }
    let mut parts = email.split('@');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(local), Some(domain), None) if !local.is_empty() && !domain.is_empty() => Ok(()),
        _ => Err(bad()),
    }
}

/// A notice URL: at most 2,048 characters, no control or bidirectional formatting character, an
/// absolute http or https URL with a host and no username or password. Returns it parsed; the
/// text stored is the one sent.
pub(crate) fn check_url(text: &str) -> Result<url::Url, ApiError> {
    if text.chars().count() > URL_MAX {
        return Err(invalid("target_url is at most 2,048 characters"));
    }
    let bad = || invalid("target_url must be an http or https URL");
    if text.chars().any(is_control) {
        return Err(bad());
    }
    let parsed = url::Url::parse(text).map_err(|_| bad())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(bad());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("target_url must not carry a username or password"));
    }
    Ok(parsed)
}

pub(crate) fn parse_category(name: &str) -> Result<Category, ApiError> {
    Category::from_name(name).ok_or_else(|| invalid("category is not one of the listed values"))
}

/// What a user report names, validated.
pub(crate) enum ReportTarget {
    Content(TargetType, Id),
    Message {
        conversation_id: Id,
        seq: i64,
        plaintext: String,
    },
}

/// A user report that passed validation.
pub(crate) struct NewReport {
    pub(crate) target: ReportTarget,
    pub(crate) category: Category,
    pub(crate) explanation: String,
}

/// A notice that passed validation.
pub(crate) struct NewNotice {
    pub(crate) url_text: String,
    pub(crate) url: url::Url,
    pub(crate) category: Category,
    pub(crate) explanation: String,
    pub(crate) reporter_name: Option<String>,
    pub(crate) reporter_email: Option<String>,
}

/// The answer of `POST /notices`.
#[derive(Serialize)]
pub(crate) struct NoticeReceipt {
    pub(crate) id: Id,
    pub(crate) status_url: String,
}

/// NoticeStatus of DESIGN 4.4.2: state and decision only, never a reporter field or the target.
#[derive(Serialize)]
pub(crate) struct NoticeStatus {
    id: Id,
    state: &'static str,
    received_at: String,
    decided_at: Option<String>,
    decision: Option<String>,
}

pub(crate) fn rfc3339(t: Timestamp) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn state_name(state: i16) -> &'static str {
    match state {
        1 => "actioned",
        2 => "dismissed",
        _ => "open",
    }
}

/// A post of the reporter $1's sight, aliases `p` (the post) and `u` (its author): THREAT-MODEL
/// section 6, as sn-social's hydration applies it. The author sees every state but deleted; anyone
/// else a published post of an active author who is public or followed, with no block either way;
/// a published story only until it expires.
macro_rules! post_visible {
    () => {
        "p.state <> 3 AND (p.kind <> 4 OR p.state <> 1 OR p.expires_at > now()) \
         AND (p.author_id = $1 OR (p.state = 1 AND u.state = 0 \
           AND (NOT u.is_private OR EXISTS (SELECT 1 FROM follows vf WHERE vf.follower_id = $1 \
             AND vf.followee_id = u.id)) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 AND vb.blocked_id = u.id) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = u.id AND vb.blocked_id = $1)))"
    };
}

/// The columns a report of a post, comment or user fills; its values are selected from the
/// target, so the visibility is decided in the snapshot of the insert itself. $1 reporter, $2
/// target, $3 id, $4 category, $5 explanation. No row is inserted, and none returned, for a
/// target the reporter may not see.
macro_rules! insert_content_head {
    () => {
        "INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, \
           category, explanation) SELECT $3, 1, $1, "
    };
}

/// A report of post $2 when reporter $1 may see it; returns the post's author.
const POST_SQL: &str = concat!(
    insert_content_head!(),
    "1, $2, p.author_id, $4, $5 FROM posts p JOIN users u ON u.id = p.author_id \
     WHERE p.id = $2 AND ",
    post_visible!(),
    " RETURNING target_owner_id"
);

/// The post `p` (author `u`) of a comment reporter $1 may read: the rule sn-social's comment read
/// applies (its `engage_rule`), published whoever asks, so the post's author reads no comment on
/// their own waiting, removed or deleted post either.
macro_rules! comment_post_readable {
    () => {
        "p.state = 1 AND u.state = 0 AND (p.kind <> 4 OR p.expires_at > now()) \
         AND (p.author_id = $1 OR ((NOT u.is_private OR EXISTS (SELECT 1 FROM follows vf \
           WHERE vf.follower_id = $1 AND vf.followee_id = u.id)) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 AND vb.blocked_id = u.id) \
           AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = u.id AND vb.blocked_id = $1)))"
    };
}

/// A report of comment $2 when reporter $1 may read it, returning the comment's author, as sn-social's comment read decides: a
/// visible comment of an active author with no block either way, on a post read by
/// `comment_post_readable`.
const COMMENT_SQL: &str = concat!(
    insert_content_head!(),
    "2, $2, c.author_id, $4, $5 FROM comments c JOIN posts p ON p.id = c.post_id \
       JOIN users u ON u.id = p.author_id JOIN users cu ON cu.id = c.author_id \
     WHERE c.id = $2 AND c.state = 1 AND cu.state = 0 \
       AND NOT EXISTS (SELECT 1 FROM blocks cb WHERE cb.blocker_id = $1 AND cb.blocked_id = cu.id) \
       AND NOT EXISTS (SELECT 1 FROM blocks cb WHERE cb.blocker_id = cu.id AND cb.blocked_id = $1) \
       AND ",
    comment_post_readable!(),
    " RETURNING target_owner_id"
);

/// A report of user $2 when reporter $1 may see the profile: active, no block either way.
const USER_SQL: &str = concat!(
    insert_content_head!(),
    "3, $2, u.id, $4, $5 FROM users u WHERE u.id = $2 AND u.state = 0 \
     AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = $1 AND b.blocked_id = u.id) \
     AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = u.id AND b.blocked_id = $1) \
     RETURNING target_owner_id"
);

/// A report of note $2 when reporter $1 may read it, keeping the text reported; returns the
/// note's author. The visibility is sn-social's own rule for reading a note.
fn note_sql() -> String {
    format!(
        "INSERT INTO reports (id, source, reporter_id, target_type, target_id, target_owner_id, \
           category, explanation, target_text) \
         SELECT $3, 1, $1, 5, $2, n.author_id, $4, $5, n.body FROM notes n \
           JOIN users u ON u.id = n.author_id \
         WHERE n.id = $2 AND n.author_id <> $1 AND {} RETURNING target_owner_id",
        sn_social::NOTE_VISIBLE_SQL
    )
}

/// A report of instant $2 when reporter $1 opened it and may still see its author: an instant
/// the reporter did not open is as missing as one that does not exist. The instant may have been
/// unsent or may have lapsed since, but not removed already. Returns the instant's author.
///
/// The instant is read `FOR SHARE OF i` in this statement, so the lock is held from the moment the
/// instant is read: an author's delete under way is waited for and its result seen, and one that
/// comes after waits for the report and finds the hold it places.
/// The literal 6 is `TargetType::Instant` (a note is 5); a test pins both numbers.
const INSTANT_SQL: &str = concat!(
    insert_content_head!(),
    "6, $2, i.author_id, $4, $5 FROM instants i JOIN users a ON a.id = i.author_id \
     WHERE i.id = $2 AND i.state IN (1, 2, 4) AND a.state = 0 \
       AND EXISTS (SELECT 1 FROM instant_opens o WHERE o.instant_id = i.id AND o.viewer_id = $1) \
       AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = $1 AND b.blocked_id = a.id) \
       AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = a.id AND b.blocked_id = $1) \
     FOR SHARE OF i \
     RETURNING target_owner_id"
);

/// The reporter's row, the first lock of a report; none once the reporter is purged, suspended
/// or pending deletion, read after any wait for the lock.
const LOCK_REPORTER_SQL: &str = "SELECT 1 FROM users WHERE id = $1 AND state = 0 FOR KEY SHARE";

const INSERT_MESSAGE_SQL: &str = "INSERT INTO reports (id, source, reporter_id, target_type, \
       target_owner_id, category, explanation, conversation_id, message_seq, \
       message_sender_device, message_epoch, message_ciphertext, message_plaintext) \
     VALUES ($1, 1, $2, 4, $3, $4, $5, $6, $7, $8, $9, $10, $11)";

const INSERT_NOTICE_SQL: &str = "INSERT INTO reports (id, source, reporter_name, reporter_email, \
       status_token_hash, target_type, target_id, target_url, target_owner_id, category, \
       explanation) \
     VALUES ($1, 2, $2, $3, $4, $5, $6, $7, $8, $9, $10)";

/// A comment of post $2 that is not deleted, with its author.
const MAPPED_COMMENT_SQL: &str =
    "SELECT author_id FROM comments WHERE id = $1 AND post_id = $2 AND state <> 3";

/// A notice found by its id and the hash of its token; a user report has no token and is never
/// found.
const NOTICE_STATUS_SQL: &str = "SELECT state, created_at, decided_at, decision_summary \
     FROM reports WHERE id = $1 AND source = 2 AND status_token_hash = $2";

/// The bytes of a status token.
const TOKEN_BYTES: usize = 32;

impl Safety {
    /// Stores a user report of a target the reporter may see, or of a message the reporter, a
    /// member of its conversation, could read (404 otherwise, as for a missing target). Emits the report as an
    /// engagement after the commit; it carries no request id, so the event log stores nothing.
    pub(crate) async fn report(&self, user: &CurrentUser, r: NewReport) -> Result<Id, ApiError> {
        let reporter = user.user_id;
        // The chat port answers from its own connections, so it is asked before this report
        // takes one for its transaction.
        let envelope: Option<Envelope> = match &r.target {
            ReportTarget::Message {
                conversation_id,
                seq,
                ..
            } => {
                let member = self
                    .inner
                    .chat
                    .is_member(reporter, *conversation_id)
                    .await
                    .map_err(db("checking a reporter's membership"))?;
                if !member {
                    return Err(not_found());
                }
                match self
                    .inner
                    .chat
                    .envelope(reporter, *conversation_id, *seq)
                    .await
                    .map_err(db("reading a reported message"))?
                {
                    MessageEvidence::Unreadable => return Err(not_found()),
                    MessageEvidence::Gone => None,
                    MessageEvidence::Retained(envelope) => Some(envelope),
                }
            }
            ReportTarget::Content(..) => None,
        };
        let id = self.inner.ids.next_id()?;
        let mut tx = self.pool().begin().await.map_err(db("starting a report"))?;
        let live: Option<i32> = sqlx::query_scalar(LOCK_REPORTER_SQL)
            .bind(reporter.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("locking the reporter"))?;
        if live.is_none() {
            return Err(ApiError::new(ErrorCode::Unauthenticated, "sign in first"));
        }
        let (target_type, target_id, owner) = match &r.target {
            ReportTarget::Content(kind, target) => {
                let owner = self
                    .insert_content(&mut tx, id, reporter, *kind, *target, &r)
                    .await?;
                (*kind, Some(*target), Some(owner))
            }
            ReportTarget::Message {
                conversation_id,
                seq,
                plaintext,
            } => {
                // The sender's user, while the envelope and the sending device's row remain, so
                // the moderation can address its statement of reasons.
                let owner = envelope.as_ref().and_then(|e| e.sender_user_id);
                let (device, epoch, ciphertext) = match envelope {
                    Some(e) => (
                        Some(e.sender_device_id.as_i64()),
                        Some(e.epoch),
                        Some(e.body),
                    ),
                    None => (None, None, None),
                };
                sqlx::query(INSERT_MESSAGE_SQL)
                    .bind(id.as_i64())
                    .bind(reporter.as_i64())
                    .bind(owner.map(Id::as_i64))
                    .bind(r.category as i16)
                    .bind(&r.explanation)
                    .bind(conversation_id.as_i64())
                    .bind(*seq)
                    .bind(device)
                    .bind(epoch)
                    .bind(ciphertext)
                    .bind(plaintext.as_str())
                    .execute(&mut *tx)
                    .await
                    .map_err(db("storing a report"))?;
                (TargetType::Message, None, owner)
            }
        };
        tx.commit().await.map_err(db("committing a report"))?;
        if r.category.urgent() {
            self.inner.urgent.inc();
        }
        // A message report emits nothing: a private message is no engagement with public
        // content. The post id is set for a post report only.
        if let (Some(owner), false) = (owner, target_type == TargetType::Message) {
            self.inner.social.emit(SocialEvent::Engaged {
                viewer_id: reporter,
                post_id: (target_type == TargetType::Post)
                    .then_some(target_id)
                    .flatten(),
                author_id: owner,
                kind: EngagementKind::Report,
                request_id: None,
            });
        }
        Ok(id)
    }

    /// Inserts the report of a post, comment or user the reporter may see, deciding the
    /// visibility in the insert's own snapshot, and returns the target's owner; 404, with nothing
    /// inserted, for a target the reporter may not see, as for a missing one.
    async fn insert_content(
        &self,
        conn: &mut sqlx::PgConnection,
        id: Id,
        reporter: Id,
        kind: TargetType,
        target: Id,
        r: &NewReport,
    ) -> Result<Id, ApiError> {
        let note;
        let sql: &str = match kind {
            TargetType::Post => POST_SQL,
            TargetType::Comment => COMMENT_SQL,
            TargetType::User => USER_SQL,
            TargetType::Note => {
                note = note_sql();
                &note
            }
            TargetType::Instant => INSTANT_SQL,
            TargetType::Message | TargetType::Unknown => return Err(not_found()),
        };
        let owner: Option<Option<i64>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(reporter.as_i64())
            .bind(target.as_i64())
            .bind(id.as_i64())
            .bind(r.category as i16)
            .bind(&r.explanation)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db("storing a report"))?;
        let owner = owner.flatten().map(Id::from_i64).ok_or_else(not_found)?;
        if kind == TargetType::Instant {
            self.hold_instant(conn, id, target).await?;
        }
        Ok(owner)
    }

    /// Keeps the photo of a reported instant for `safety.evidence_hold_days`, in the report's own
    /// transaction, so moderation can see it although the reporter no longer can and its author
    /// may delete it. A photo whose files were collected already has nothing left to keep. The
    /// hold names the instant. The report's statement has locked the row; when it is gone here
    /// all the same the report is refused as missing, and nothing of it is stored.
    async fn hold_instant(
        &self,
        conn: &mut sqlx::PgConnection,
        report: Id,
        instant: Id,
    ) -> Result<(), ApiError> {
        let media: Vec<i64> =
            sqlx::query_scalar("SELECT media_id FROM instants WHERE id = $1 FOR SHARE")
                .bind(instant.as_i64())
                .fetch_all(&mut *conn)
                .await
                .map_err(db("reading a reported instant's photo"))?;
        if media.is_empty() {
            return Err(not_found());
        }
        let media: Vec<Id> = media.into_iter().map(Id::from_i64).collect();
        let until: Timestamp = time::OffsetDateTime::now_utc()
            + time::Duration::days(i64::from(self.inner.evidence_hold_days));
        match self
            .inner
            .media
            .hold_for(conn, &media, report, Some(instant), until)
            .await
        {
            Ok(()) | Err(sqlx::Error::RowNotFound) => Ok(()),
            Err(e) => Err(db("holding a reported instant's photo")(e)),
        }
    }

    /// Stores a notice and answers its receipt. The URL is mapped to a target only when it names
    /// an existing post, comment or user on this origin; otherwise the notice waits as `unknown`
    /// for a moderator. The answer is the same either way, so a notice tells its sender nothing
    /// about what exists.
    pub(crate) async fn notice(&self, n: NewNotice) -> Result<NoticeReceipt, ApiError> {
        let (target_type, target_id, owner) = self.map_url(&n.url).await?;
        let mut token = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut token)
            .map_err(|e| ApiError::internal("drawing a status token", &e))?;
        let hash = Sha256::digest(token).to_vec();
        let id = self.inner.ids.next_id()?;
        sqlx::query(INSERT_NOTICE_SQL)
            .bind(id.as_i64())
            .bind(n.reporter_name.as_deref())
            .bind(n.reporter_email.as_deref())
            .bind(hash)
            .bind(target_type as i16)
            .bind(target_id.map(Id::as_i64))
            .bind(&n.url_text)
            .bind(owner.map(Id::as_i64))
            .bind(n.category as i16)
            .bind(&n.explanation)
            .execute(self.pool())
            .await
            .map_err(db("storing a notice"))?;
        if n.category.urgent() {
            self.inner.urgent.inc();
        }
        Ok(NoticeReceipt {
            id,
            status_url: format!(
                "{}/notices/{id}#{}",
                self.inner.public_origin,
                URL_SAFE_NO_PAD.encode(token)
            ),
        })
    }

    /// The target of a notice URL on this origin: `/p/{post_id}`, `/p/{post_id}/c/{comment_id}`
    /// or `/u/{username}`, one trailing slash allowed, query and fragment ignored, when the target
    /// exists and is not deleted; unknown for anything else.
    async fn map_url(
        &self,
        url: &url::Url,
    ) -> Result<(TargetType, Option<Id>, Option<Id>), ApiError> {
        let unknown = (TargetType::Unknown, None, None);
        if self.inner.origin.as_ref() != Some(&url.origin()) {
            return Ok(unknown);
        }
        let mut segments: Vec<&str> = url
            .path_segments()
            .map(Iterator::collect)
            .unwrap_or_default();
        if segments.len() > 1 && segments.last() == Some(&"") {
            segments.pop();
        }
        let mapped = match segments.as_slice() {
            ["p", post] => match post.parse::<Id>() {
                Ok(post) => self
                    .inner
                    .social
                    .owner_of(TargetType::Post, post)
                    .await
                    .map_err(db("mapping a notice URL"))?
                    .map(|owner| (TargetType::Post, Some(post), Some(owner))),
                Err(_) => None,
            },
            ["p", post, "c", comment] => match (post.parse::<Id>(), comment.parse::<Id>()) {
                (Ok(post), Ok(comment)) => sqlx::query_scalar::<_, i64>(MAPPED_COMMENT_SQL)
                    .bind(comment.as_i64())
                    .bind(post.as_i64())
                    .fetch_optional(self.pool())
                    .await
                    .map_err(db("mapping a notice URL"))?
                    .map(|owner| {
                        (
                            TargetType::Comment,
                            Some(comment),
                            Some(Id::from_i64(owner)),
                        )
                    }),
                _ => None,
            },
            ["u", name] => self
                .inner
                .accounts
                .id_by_username(name)
                .await?
                .map(|user| (TargetType::User, Some(user), Some(user))),
            _ => None,
        };
        Ok(mapped.unwrap_or(unknown))
    }

    /// The status of notice `id` for the holder of its token; None for an unknown id, a token
    /// that is not this notice's, and any report that is not a notice.
    pub(crate) async fn notice_status(
        &self,
        id: Id,
        token: &str,
    ) -> Result<Option<NoticeStatus>, ApiError> {
        let Some(token) = URL_SAFE_NO_PAD
            .decode(token)
            .ok()
            .filter(|t| t.len() == TOKEN_BYTES)
        else {
            return Ok(None);
        };
        let row: Option<(i16, Timestamp, Option<Timestamp>, Option<String>)> =
            sqlx::query_as(NOTICE_STATUS_SQL)
                .bind(id.as_i64())
                .bind(Sha256::digest(&token).to_vec())
                .fetch_optional(self.pool())
                .await
                .map_err(db("reading a notice's status"))?;
        Ok(
            row.map(|(state, received, decided, decision)| NoticeStatus {
                id,
                state: state_name(state),
                received_at: rfc3339(received),
                decided_at: decided.map(rfc3339),
                decision,
            }),
        )
    }

    /// Spends one notice of `notice_ceiling`; 429 with the wait, counted as a refused notice,
    /// past it.
    pub(crate) fn notice_ceiling(&self) -> Result<(), ApiError> {
        self.inner
            .ceiling
            .check(std::time::Instant::now())
            .map_err(|seconds| {
                self.count_limited(true);
                let mut err = ApiError::new(ErrorCode::RateLimited, "too many requests");
                err.retry_after_s = Some(seconds);
                err.with_extra(serde_json::json!({"limit": "rate"}))
            })
    }

    pub(crate) fn count_limited(&self, notice: bool) {
        if notice {
            self.inner.limited_notice.inc();
        } else {
            self.inner.limited_report.inc();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_round_trip_and_two_are_urgent() {
        for (c, name) in CATEGORIES {
            assert_eq!(Category::from_name(name), Some(c));
            assert_eq!(c.name(), name);
            assert_eq!(Category::from_i16(c as i16), Some(c));
        }
        let urgent: Vec<&str> = CATEGORIES
            .iter()
            .filter(|(c, _)| c.urgent())
            .map(|(_, n)| *n)
            .collect();
        assert_eq!(urgent, ["illegal_csam", "illegal_threat"]);
        assert_eq!(Category::from_name("illegal"), None);
    }

    #[test]
    fn emails_need_one_at_between_two_parts() {
        assert!(check_email("a@b.example").is_ok());
        for bad in ["", "a", "@b", "a@", "a@b@c", "a b@c", "a@b\u{7}"] {
            assert!(check_email(bad).is_err(), "{bad:?}");
        }
        assert!(check_email(&format!("{}@b", "a".repeat(253))).is_err());
    }

    #[test]
    fn urls_are_absolute_http_with_a_host() {
        assert!(check_url("https://x.example/p/1").is_ok());
        for bad in [
            "/p/1",
            "ftp://x/p",
            "javascript:alert(1)",
            "https://x/\u{0}",
            "mailto:a@b",
        ] {
            assert!(check_url(bad).is_err(), "{bad:?}");
        }
        assert!(check_url(&format!("https://x.example/{}", "a".repeat(2_048))).is_err());
    }

    #[test]
    fn texts_are_bounded_and_refuse_nul() {
        assert!(check_text("", 10, false, "t").is_ok());
        assert!(check_text(" \n", 10, true, "t").is_err());
        assert!(check_text("a\0", 10, false, "t").is_err());
        assert!(check_text(&"é".repeat(10), 10, true, "t").is_ok());
        assert!(check_text(&"é".repeat(11), 10, true, "t").is_err());
        assert!(check_name("Ana\u{85}").is_err());
    }
}
