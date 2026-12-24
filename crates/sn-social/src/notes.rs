//! Notes (DESIGN 4.3.12): a short text status that the author's mutual followers read for 24
//! hours. One note per account, replaced by the next, deleted by its author at any time, and
//! deleted by the `note.expire` job within its period after its expiry. The text is stored in
//! plain text, like a caption, because a changing audience reads it.
//!
//! Who reads a note is one rule, `NOTE_VISIBLE_SQL`, applied in the statement that loads it, so a
//! note the viewer may not read is never loaded and answers 404 exactly like a missing one: the
//! viewer and the author both follow each other (accepted follows only, so a pending request
//! counts for nothing), no block either way, no mute of the author by the viewer, both accounts
//! active and unrestricted, and the note unexpired. Nothing ranks or recommends a note.
//!
//! Locks: a write that names two users (a like) takes their `users` rows `FOR KEY SHARE` in
//! ascending id order before it reads the note, so a block, which takes both rows `FOR UPDATE`, or
//! a purge, either commits first and is seen or waits for the write. A put takes the author's row
//! the same way, deletes the old note (its likes cascade) and inserts the new one.

use std::time::Duration;

use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sn_accounts::{CurrentUser, UserBrief, refused_in_text};
use sn_core::{
    ApiError, ErrorCode, Id, ImageRef, Json, RateAction, RateKey, RateLimiter, Timestamp,
};
use sn_jobs::{ClaimedJob, JobError, JobHandler};
use sqlx::PgConnection;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

use crate::Social;
use crate::reads::rfc3339;

/// How long a note is read after it is posted, in hours: the migration's check holds the same.
pub const NOTE_TTL_HOURS: u32 = 24;
/// The longest note, in characters as a person counts them.
pub const NOTE_MAX_GRAPHEMES: usize = 60;
/// The most code points a note holds, whatever the clusters make of them: the database holds the
/// same bound.
const NOTE_MAX_CHARS: usize = 720;
/// How often `note.expire` runs: a note is deleted within this period of its expiry. Reads stop
/// serving it at the expiry itself.
pub(crate) const EXPIRE_EVERY: Duration = Duration::from_secs(3600);
const EXPIRE_BATCH: i64 = 500;
const EXPIRE_BATCHES: usize = 100;
/// The notes one tray holds besides the viewer's own.
const TRAY_MAX: i64 = 50;
/// The likers one reply of the author's list holds.
const LIKERS_MAX: i64 = 100;
/// The part of the rule that does not depend on who is asking besides their standing: the note is
/// unexpired, its author is active and unrestricted, and so is the viewer `$v`.
macro_rules! live {
    ($v:literal) => {
        concat!(
            "n.expires_at > now() AND u.state = 0 AND NOT u.restricted \
             AND EXISTS (SELECT 1 FROM users v WHERE v.id = ",
            $v,
            " AND v.state = 0 AND NOT v.restricted)"
        )
    };
}

/// The audience of an author's note: viewer `$v` and the author follow each other (accepted
/// follows only), neither blocks the other, and the viewer has not muted the author.
macro_rules! audience {
    ($v:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM follows f WHERE f.follower_id = ",
            $v,
            " AND f.followee_id = n.author_id) \
             AND EXISTS (SELECT 1 FROM follows f WHERE f.follower_id = n.author_id AND f.followee_id = ",
            $v,
            ") \
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = ",
            $v,
            " AND b.blocked_id = n.author_id) \
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = n.author_id AND b.blocked_id = ",
            $v,
            ") \
             AND NOT EXISTS (SELECT 1 FROM mutes m WHERE m.muter_id = ",
            $v,
            " AND m.muted_id = n.author_id)"
        )
    };
}

/// Whether viewer $1 may read note `n` of author `u`; the one rule of every read, like and
/// report of a note. The author reads their own note while active and unrestricted.
macro_rules! visible {
    () => {
        concat!(
            live!("$1"),
            " AND (n.author_id = $1 OR (",
            audience!("$1"),
            "))"
        )
    };
}

pub const NOTE_VISIBLE_SQL: &str = visible!();

/// What a reader of a note sees of it and its author, then, for the author alone, how many of
/// the likers are still in the audience.
macro_rules! note_columns {
    () => {
        "n.id, n.author_id, n.body, n.created_at, n.expires_at, u.username, \
           u.display_name, u.avatar::text, u.is_private, \
           EXISTS (SELECT 1 FROM note_likes l WHERE l.note_id = n.id AND l.liker_id = $1), \
           CASE WHEN n.author_id = $1 THEN (SELECT count(*) FROM note_likes l \
             JOIN users lu ON lu.id = l.liker_id WHERE l.note_id = n.id AND "
    };
}

/// Whether liker `lu` is in the audience of note `n` now: the rule of reading it, asked of the
/// liker.
macro_rules! liker_in_audience {
    () => {
        concat!(live!("lu.id"), " AND ", audience!("lu.id"))
    };
}

/// The viewer $1's own note, if they may still read it.
const OWN_SQL: &str = concat!(
    "SELECT ",
    note_columns!(),
    liker_in_audience!(),
    ") END FROM notes n JOIN users u ON u.id = n.author_id WHERE n.author_id = $1 AND ",
    live!("$1")
);

/// The notes viewer $1 reads, their own first, then newest first, at most $2. It starts from the
/// viewer's follows, so what it reads grows with who they follow and not with every note there
/// is; the second half is the rule of `visible!` for a note that is not the viewer's.
const TRAY_SQL: &str = concat!(
    "SELECT * FROM ( \
       SELECT ",
    note_columns!(),
    liker_in_audience!(),
    ") END FROM notes n JOIN users u ON u.id = n.author_id WHERE n.author_id = $1 AND ",
    live!("$1"),
    " UNION ALL SELECT ",
    note_columns!(),
    liker_in_audience!(),
    ") END FROM follows mine JOIN notes n ON n.author_id = mine.followee_id \
       JOIN users u ON u.id = n.author_id WHERE mine.follower_id = $1 AND n.author_id <> $1 AND ",
    live!("$1"),
    " AND ",
    audience!("$1"),
    ") t ORDER BY (t.author_id = $1) DESC, t.created_at DESC, t.id DESC LIMIT $2"
);

const LOCK_USERS_SQL: &str =
    "SELECT id FROM users WHERE id = ANY($1) AND state = 0 ORDER BY id FOR KEY SHARE";
/// The author of a note, locked so that one account's puts run one after the other and a block
/// or a purge is seen or waited for. A restricted account leaves no note.
const LOCK_AUTHOR_SQL: &str =
    "SELECT restricted FROM users WHERE id = $1 AND state = 0 FOR NO KEY UPDATE";
const MAY_NOTE_SQL: &str = "SELECT restricted FROM users WHERE id = $1 AND state = 0";
const NOTE_AUTHOR_SQL: &str = "SELECT author_id FROM notes WHERE id = $1";
const DELETE_OWN_SQL: &str = "DELETE FROM notes WHERE author_id = $1";
const INSERT_SQL: &str = "INSERT INTO notes (author_id, id, body) VALUES ($1, $2, $3)";
/// Likes note $2 for $1 when $1 may read it and it is not their own; the number of notes the
/// statement found, which is 0 for a note $1 may not read.
const LIKE_SQL: &str = concat!(
    "WITH v AS (SELECT n.id FROM notes n JOIN users u ON u.id = n.author_id \
       WHERE n.id = $2 AND n.author_id <> $1 AND ",
    visible!(),
    "), \
     ins AS (INSERT INTO note_likes (note_id, liker_id) SELECT id, $1 FROM v \
       ON CONFLICT DO NOTHING) \
     SELECT count(*) FROM v"
);
const UNLIKE_SQL: &str = "DELETE FROM note_likes WHERE note_id = $2 AND liker_id = $1";
/// The likers of the unexpired note of author $1 who are in its audience now, newest first, with
/// how many there are in all.
const LIKERS_SQL: &str = concat!(
    "SELECT lu.id, lu.username, lu.display_name, lu.avatar::text, \
       lu.is_private, count(*) OVER () \
     FROM notes n JOIN users u ON u.id = n.author_id \
       JOIN note_likes l ON l.note_id = n.id JOIN users lu ON lu.id = l.liker_id \
     WHERE n.author_id = $1 AND ",
    liker_in_audience!(),
    " ORDER BY l.created_at DESC, lu.id LIMIT $2"
);
/// The next expired notes, oldest first; one locked elsewhere is skipped and does not count
/// against the batch, so a locked window never ends a run. The job never waits for a note.
const LOCK_EXPIRED_SQL: &str = "SELECT id FROM notes WHERE expires_at <= now() \
       ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED";
const DELETE_BY_ID_SQL: &str = "DELETE FROM notes WHERE id = ANY($1)";
const EXPORT_NOTE_SQL: &str =
    "SELECT id, body, created_at, expires_at FROM notes WHERE author_id = $1";
const EXPORT_LIKES_SQL: &str =
    "SELECT note_id, created_at FROM note_likes WHERE liker_id = $1 ORDER BY created_at, note_id";
const LOCK_OWN_SQL: &str = "SELECT id FROM notes WHERE author_id = $1 FOR UPDATE";
/// The likes $1 gave, locked and deleted in ascending note order, the order `note.expire` takes
/// the likes of its batch in (`DELETE_BATCH_LIKES_SQL`).
const PURGE_LIKES_SQL: &str = "DELETE FROM note_likes WHERE (note_id, liker_id) IN ( \
       SELECT note_id, liker_id FROM note_likes WHERE liker_id = $1 \
       ORDER BY note_id, liker_id FOR UPDATE)";
/// The likes on the notes of an expire batch, in ascending (note, liker) order, before the notes:
/// a cascade from the notes would take them in heap order, against the purge's ascending locks.
const DELETE_BATCH_LIKES_SQL: &str = "DELETE FROM note_likes WHERE (note_id, liker_id) IN ( \
       SELECT note_id, liker_id FROM note_likes WHERE note_id = ANY($1) \
       ORDER BY note_id, liker_id FOR UPDATE)";
pub(crate) const REMOVE_NOTE_SQL: &str = "DELETE FROM notes WHERE id = $1 RETURNING author_id";

/// A note as its reader sees it. `like_count` is the author's alone: it is left out of every
/// other reader's copy, and there is no count anyone else can read.
#[derive(Clone, Debug, Serialize)]
pub struct NoteView {
    pub id: Id,
    pub author: UserBrief,
    pub text: String,
    pub created_at: String,
    pub expires_at: String,
    pub liked: bool,
    pub mine: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like_count: Option<i64>,
}

/// The answer of `GET /notes`: the reader's own note and the notes of their mutual followers,
/// newest first.
#[derive(Debug, Serialize)]
pub struct NoteList {
    pub own: Option<NoteView>,
    pub items: Vec<NoteView>,
}

/// The answer of `GET /me/note/likes`.
#[derive(Debug, Serialize)]
pub struct NoteLikers {
    pub count: i64,
    pub items: Vec<UserBrief>,
}

type Row = (
    i64,
    i64,
    String,
    Timestamp,
    Timestamp,
    String,
    String,
    Option<String>,
    bool,
    bool,
    Option<i64>,
);

fn view(viewer: Id, row: Row) -> NoteView {
    let (id, author, text, created, expires, username, display_name, avatar, private, liked, count) =
        row;
    NoteView {
        id: Id::from_i64(id),
        author: UserBrief {
            id: Id::from_i64(author),
            username,
            display_name,
            avatar: avatar.and_then(|a| serde_json::from_str::<ImageRef>(&a).ok()),
            is_private: private,
        },
        text,
        created_at: rfc3339(created),
        expires_at: rfc3339(expires),
        liked,
        mine: author == viewer.as_i64(),
        like_count: count,
    }
}

fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

fn validation(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

/// 404 for a note that is missing, expired, or one the viewer may not read.
fn note_not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such note")
}

/// What the invisible characters a note may not consist of are: white space, the zero width and
/// formatting characters, the filler characters and the variation selectors.
fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// How many characters a person counts in `text`: its extended grapheme clusters (UAX 29), the
/// unit a screen's segmenter counts. The count follows the Unicode version of the crate, which
/// can differ from a browser's by a script's newest rules; the browser then counts the same or
/// more for the scripts checked, and a note it accepts is never refused here for its length.
pub(crate) fn grapheme_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// The most combining marks one character may carry; stacked beyond it they draw over what is
/// around the note.
const MARKS_MAX: usize = 4;

/// Whether `c` joins the cluster before it instead of starting one: a combining mark, a joiner,
/// a variation selector, a skin tone, a tag or a vowel sign.
fn continues(c: char) -> bool {
    let mut probe = String::from("a");
    probe.push(c);
    probe.graphemes(true).count() == 1
}

/// The marks a cluster counts toward its limit: nonspacing and enclosing marks, but not the
/// variation selectors and the keycap that every emoji sequence uses.
fn is_stacked_mark(c: char) -> bool {
    !matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}' | '\u{20E3}')
        && matches!(
            c.general_category(),
            GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark
        )
}

/// Whether every tag character of `text` sits inside an emoji tag sequence: a black flag, tags
/// from space to tilde, and the cancel tag.
fn tags_in_sequences(text: &str) -> bool {
    let is_tag = |c: char| ('\u{E0020}'..='\u{E007F}').contains(&c);
    let mut chars = text.chars().peekable();
    let mut flag = false;
    while let Some(c) = chars.next() {
        if c == '\u{1F3F4}' {
            flag = true;
            continue;
        }
        if is_tag(c) {
            if !flag {
                return false;
            }
            // The run of tags after the flag: at least one, then the cancel tag.
            let mut body = 0;
            let mut cur = c;
            while cur != '\u{E007F}' {
                if !('\u{E0020}'..='\u{E007E}').contains(&cur) {
                    return false;
                }
                body += 1;
                match chars.next() {
                    Some(n) if is_tag(n) => cur = n,
                    _ => return false,
                }
            }
            if body == 0 {
                return false;
            }
        }
        flag = false;
    }
    true
}

/// A refusal of a note's text, with the rule it broke as `extra.reason` for the screen.
fn refusal(reason: &'static str, message: &str) -> ApiError {
    validation(message).with_extra(json!({ "reason": reason }))
}

/// The note text to store: trimmed, 1 to 60 characters as a person counts them and at most 720
/// code points, not only invisible characters, without control characters, line breaks or
/// characters that reorder the text around them, not starting with a character that joins the
/// one before it, with at most four stacked marks to a character and no tag characters outside
/// an emoji tag sequence. 422 otherwise.
pub(crate) fn check_note_text(text: &str) -> Result<String, ApiError> {
    if text.chars().any(refused_in_text) {
        return Err(refusal(
            "characters",
            "a note cannot hold line breaks, control characters or text direction overrides",
        ));
    }
    let text = text.trim();
    if text.chars().all(is_invisible) {
        return Err(refusal("empty", "a note needs some text"));
    }
    if text.chars().next().is_some_and(continues) {
        return Err(refusal(
            "start",
            "a note cannot start with a mark that belongs to a character before it",
        ));
    }
    if !tags_in_sequences(text) {
        return Err(refusal("tags", "a note cannot hold stray tag characters"));
    }
    if text.chars().count() > NOTE_MAX_CHARS {
        return Err(refusal(
            "too_many",
            "a note is made of too many code points",
        ));
    }
    if grapheme_count(text) > NOTE_MAX_GRAPHEMES {
        return Err(refusal("too_long", "a note is at most 60 characters"));
    }
    if text
        .graphemes(true)
        .any(|g| g.chars().filter(|c| is_stacked_mark(*c)).count() > MARKS_MAX)
    {
        return Err(refusal("marks", "a character carries at most four marks"));
    }
    Ok(text.to_owned())
}

/// The body of `PUT /me/note`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNote {
    text: String,
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Social: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/notes", get(list))
        .route("/me/note", put(put_note).delete(delete_note))
        .route("/me/note/likes", get(likers))
        .route("/notes/{note_id}/like", put(like).delete(unlike))
        .layer(axum::middleware::map_response(no_store))
}

/// A note is text for its audience alone, so no answer of a note route is kept by a cache.
async fn no_store(mut response: axum::response::Response) -> axum::response::Response {
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn check_rate(
    social: &Social,
    limiter: &RateLimiter,
    action: RateAction,
    user: &CurrentUser,
) -> Result<(), ApiError> {
    limiter
        .check(action, &RateKey::User(user.user_id))
        .map_err(|e| {
            social.count_limited(action);
            let e = if action == RateAction::Note {
                // The sentence gives the wait and no rate: the rule admits a burst, then one
                // more as time passes.
                let wait = e.retry_after_s.unwrap_or(1);
                let minutes = wait.div_ceil(60).max(1);
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                let mut said = ApiError::new(
                    ErrorCode::RateLimited,
                    format!("You have changed your note often. Try again in {minutes} {unit}."),
                );
                said.retry_after_s = e.retry_after_s;
                said
            } else {
                e
            };
            e.with_extra(json!({"limit": "rate"}))
        })
}

fn note_id(text: &str) -> Result<Id, ApiError> {
    text.parse().map_err(|_| note_not_found())
}

/// `PUT /me/note`: 200 NoteView; the note it replaces, with its likes, is gone.
async fn put_note(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<NewNote>,
) -> Result<Json<NoteView>, ApiError> {
    let text = check_note_text(&body.text)?;
    // An account that may not leave a note is refused before the allowance is touched.
    social.may_note(&user).await?;
    check_rate(&social, &limiter, RateAction::Note, &user)?;
    social.put_note(&user, text).await.map(Json)
}

/// `DELETE /me/note`: 204, also when there is no note.
async fn delete_note(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::PostDelete, &user)?;
    social.delete_note(&user).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /notes`: the reader's own note and those of their mutual followers.
async fn list(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<Json<NoteList>, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    social.list_notes(&user).await.map(Json)
}

/// `GET /me/note/likes`: who liked the caller's note; no other account can ask.
async fn likers(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<Json<NoteLikers>, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    social.note_likers(&user).await.map(Json)
}

/// `PUT /notes/{note_id}/like`: 204, also when the caller liked it already.
async fn like(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(note): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    social.like_note(&user, note_id(&note)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /notes/{note_id}/like`: 204 whatever the note and whether or not the caller liked
/// it: it removes the caller's own like and tells nothing about the note.
async fn unlike(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(note): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    let Ok(note) = note.parse::<Id>() else {
        return Ok(StatusCode::NO_CONTENT);
    };
    social.unlike_note(&user, note).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The answer for the `restricted` flag of the author of a put, or none when the account is not
/// active: a restricted account is told so, an account that is not there gets a 404.
fn may_leave_note(restricted: Option<bool>) -> Result<(), ApiError> {
    match restricted {
        Some(false) => Ok(()),
        Some(true) => Err(ApiError::new(
            ErrorCode::AccountRestricted,
            "the account is restricted",
        )),
        None => Err(ApiError::new(ErrorCode::NotFound, "no such account")),
    }
}

impl Social {
    async fn own_note(&self, viewer: Id) -> Result<Option<NoteView>, sqlx::Error> {
        let row: Option<Row> = sqlx::query_as(OWN_SQL)
            .bind(viewer.as_i64())
            .fetch_optional(self.pool())
            .await?;
        Ok(row.map(|r| view(viewer, r)))
    }

    /// Whether the caller may leave a note: active and not restricted. A restricted account is
    /// told so, with a code of its own, so the screen can say what is true; an account that is not
    /// active gets the 404 of an account that is not there.
    async fn may_note(&self, user: &CurrentUser) -> Result<(), ApiError> {
        let restricted: Option<bool> = sqlx::query_scalar(MAY_NOTE_SQL)
            .bind(user.user_id.as_i64())
            .fetch_optional(self.pool())
            .await
            .map_err(db("checking the author of a note"))?;
        may_leave_note(restricted)
    }

    /// Replaces the caller's note with `text`, already checked.
    pub(crate) async fn put_note(
        &self,
        user: &CurrentUser,
        text: String,
    ) -> Result<NoteView, ApiError> {
        let id = self.inner.ids.next_id()?;
        let mut tx = self.pool().begin().await.map_err(db("starting a note"))?;
        let restricted: Option<bool> = sqlx::query_scalar(LOCK_AUTHOR_SQL)
            .bind(user.user_id.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("locking the author of a note"))?;
        may_leave_note(restricted)?;
        sqlx::query(DELETE_OWN_SQL)
            .bind(user.user_id.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("replacing a note"))?;
        sqlx::query(INSERT_SQL)
            .bind(user.user_id.as_i64())
            .bind(id.as_i64())
            .bind(&text)
            .execute(&mut *tx)
            .await
            .map_err(db("saving a note"))?;
        tx.commit().await.map_err(db("committing a note"))?;
        self.own_note(user.user_id)
            .await
            .map_err(db("reading a note"))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such account"))
    }

    pub(crate) async fn delete_note(&self, user: &CurrentUser) -> Result<(), ApiError> {
        sqlx::query(DELETE_OWN_SQL)
            .bind(user.user_id.as_i64())
            .execute(self.pool())
            .await
            .map_err(db("deleting a note"))?;
        Ok(())
    }

    pub(crate) async fn list_notes(&self, user: &CurrentUser) -> Result<NoteList, ApiError> {
        let rows: Vec<Row> = sqlx::query_as(TRAY_SQL)
            .bind(user.user_id.as_i64())
            .bind(TRAY_MAX + 1)
            .fetch_all(self.pool())
            .await
            .map_err(db("listing notes"))?;
        let mut own = None;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let note = view(user.user_id, row);
            if note.mine {
                own = Some(note);
            } else {
                items.push(note);
            }
        }
        items.truncate(usize::try_from(TRAY_MAX).unwrap_or(usize::MAX));
        Ok(NoteList { own, items })
    }

    /// Likes `note` for the caller. A note that is missing, expired, their own or not theirs to
    /// read, and one replaced while the like ran, all run the same statements and answer 404.
    pub(crate) async fn like_note(&self, user: &CurrentUser, note: Id) -> Result<(), ApiError> {
        let viewer = user.user_id.as_i64();
        let mut tx = self.pool().begin().await.map_err(db("starting a like"))?;
        let author: Option<i64> = sqlx::query_scalar(NOTE_AUTHOR_SQL)
            .bind(note.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("reading a note"))?;
        let mut both = vec![viewer];
        both.extend(author);
        both.sort_unstable();
        both.dedup();
        sqlx::query(LOCK_USERS_SQL)
            .bind(&both)
            .fetch_all(&mut *tx)
            .await
            .map_err(db("locking the users of a like"))?;
        let found = match sqlx::query_scalar::<_, i64>(LIKE_SQL)
            .bind(viewer)
            .bind(note.as_i64())
            .fetch_one(&mut *tx)
            .await
        {
            Ok(found) => found,
            // The note was replaced or deleted between reading it and liking it.
            Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("23503") => 0,
            Err(e) => return Err(db("liking a note")(e)),
        };
        if found == 0 {
            tx.rollback().await.map_err(db("ending a like"))?;
            return Err(note_not_found());
        }
        tx.commit().await.map_err(db("committing a like"))?;
        Ok(())
    }

    pub(crate) async fn unlike_note(&self, user: &CurrentUser, note: Id) -> Result<(), ApiError> {
        sqlx::query(UNLIKE_SQL)
            .bind(user.user_id.as_i64())
            .bind(note.as_i64())
            .execute(self.pool())
            .await
            .map_err(db("removing a like"))?;
        Ok(())
    }

    pub(crate) async fn note_likers(&self, user: &CurrentUser) -> Result<NoteLikers, ApiError> {
        let rows: Vec<(i64, String, String, Option<String>, bool, i64)> =
            sqlx::query_as(LIKERS_SQL)
                .bind(user.user_id.as_i64())
                .bind(LIKERS_MAX)
                .fetch_all(self.pool())
                .await
                .map_err(db("listing the likes of a note"))?;
        let count = rows.first().map_or(0, |r| r.5);
        let items = rows
            .into_iter()
            .map(
                |(id, username, display_name, avatar, is_private, _)| UserBrief {
                    id: Id::from_i64(id),
                    username,
                    display_name,
                    avatar: avatar.and_then(|a| serde_json::from_str::<ImageRef>(&a).ok()),
                    is_private,
                },
            )
            .collect();
        Ok(NoteLikers { count, items })
    }

    /// One run of `note.expire`: deletes the expired notes a batch per transaction.
    pub(crate) async fn expire_notes(&self) -> Result<(), sqlx::Error> {
        for _ in 0..EXPIRE_BATCHES {
            let mut tx = self.pool().begin().await?;
            let ids: Vec<i64> = sqlx::query_scalar(LOCK_EXPIRED_SQL)
                .bind(EXPIRE_BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if ids.is_empty() {
                tx.rollback().await?;
                return Ok(());
            }
            sqlx::query(DELETE_BATCH_LIKES_SQL)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
            sqlx::query(DELETE_BY_ID_SQL)
                .bind(&ids)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// The user's note and the likes they made, in the caller's purge transaction: the user's
    /// `users` row is locked already.
    pub(crate) async fn purge_notes(conn: &mut PgConnection, user: Id) -> Result<(), sqlx::Error> {
        // The note first, as `note.expire` takes notes before the likes of them: a like of
        // theirs on a note that expires with the user's own would otherwise close a cycle.
        sqlx::query(LOCK_OWN_SQL)
            .bind(user.as_i64())
            .execute(&mut *conn)
            .await?;
        sqlx::query(PURGE_LIKES_SQL)
            .bind(user.as_i64())
            .execute(&mut *conn)
            .await?;
        sqlx::query(DELETE_OWN_SQL)
            .bind(user.as_i64())
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// The user's note and the likes they gave, whether or not the note has expired: it is theirs
    /// until the job deletes it.
    pub(crate) async fn export_notes(&self, user: Id) -> Result<Value, sqlx::Error> {
        let note: Option<(i64, String, Timestamp, Timestamp)> = sqlx::query_as(EXPORT_NOTE_SQL)
            .bind(user.as_i64())
            .fetch_optional(self.pool())
            .await?;
        let likes: Vec<(i64, Timestamp)> = sqlx::query_as(EXPORT_LIKES_SQL)
            .bind(user.as_i64())
            .fetch_all(self.pool())
            .await?;
        Ok(json!({
            "note": note.map(|(id, text, created, expires)| json!({
                "id": id.to_string(),
                "text": text,
                "created_at": rfc3339(created),
                "expires_at": rfc3339(expires),
            })),
            "note_likes": likes
                .into_iter()
                .map(|(note, at)| json!({"note_id": note.to_string(), "created_at": rfc3339(at)}))
                .collect::<Vec<_>>(),
        }))
    }

    /// Removes a note for a moderator, in the caller's transaction: its row and likes. The
    /// author's `users` row is locked first, as every moderation hook does. None when the note
    /// is gone.
    pub(crate) async fn remove_note(
        &self,
        conn: &mut PgConnection,
        note: Id,
    ) -> Result<Option<Id>, sqlx::Error> {
        let author: Option<i64> = sqlx::query_scalar(NOTE_AUTHOR_SQL)
            .bind(note.as_i64())
            .fetch_optional(&mut *conn)
            .await?;
        let Some(author) = author else {
            return Ok(None);
        };
        let locked: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
                .bind(author)
                .fetch_optional(&mut *conn)
                .await?;
        if locked.is_none() {
            return Ok(None);
        }
        let gone: Option<i64> = sqlx::query_scalar(REMOVE_NOTE_SQL)
            .bind(note.as_i64())
            .fetch_optional(&mut *conn)
            .await?;
        Ok(gone.map(Id::from_i64))
    }

    /// The author of an unexpired note, for the moderators' hooks.
    pub(crate) async fn note_owner(&self, note: Id) -> Result<Option<Id>, sqlx::Error> {
        let owner: Option<i64> =
            sqlx::query_scalar("SELECT author_id FROM notes WHERE id = $1 AND expires_at > now()")
                .bind(note.as_i64())
                .fetch_optional(self.pool())
                .await?;
        Ok(owner.map(Id::from_i64))
    }
}

pub(crate) struct Expire {
    pub(crate) social: Social,
}

impl JobHandler for Expire {
    fn kind(&self) -> &'static str {
        "note.expire"
    }

    fn lease(&self) -> Duration {
        Duration::from_secs(300)
    }

    fn concurrency(&self) -> usize {
        1
    }

    fn per_owner(&self) -> i64 {
        i64::MAX
    }

    /// Repeating a run is safe: it deletes only notes past their expiry. The payload is ignored.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            self.social
                .expire_notes()
                .await
                .map_err(|e| JobError::Retryable(format!("expiring notes: {e}")))
        })
    }

    /// A dead run changes nothing; the next period runs a new one, and no read serves an
    /// expired note meanwhile.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "note.expire job dead");
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_counts_once() {
        assert_eq!(grapheme_count("hello"), 5);
        assert_eq!(grapheme_count("e\u{301}"), 1);
        assert_eq!(
            grapheme_count("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"),
            1
        );
        assert_eq!(grapheme_count("\u{1F44D}\u{1F3FD}"), 1);
        assert_eq!(grapheme_count("\u{1F1EB}\u{1F1F7}\u{1F1E9}\u{1F1EA}"), 2);
        assert_eq!(grapheme_count("\u{2764}\u{FE0F}"), 1);
    }

    /// The table the browser's test reads too: each row's code points and the count of
    /// `Intl.Segmenter` when the table was made.
    const CASES: &str = include_str!("../../../web/src/lib/notes/note_text_cases.json");

    fn cases() -> Value {
        serde_json::from_str(CASES).unwrap()
    }

    fn text(cps: &Value) -> String {
        cps.as_array()
            .unwrap()
            .iter()
            .map(|c| char::from_u32(u32::from_str_radix(c.as_str().unwrap(), 16).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn the_table_has_rows_for_every_script_that_must_agree() {
        assert!(cases()["rows"].as_array().unwrap().len() >= 40);
    }

    // The server never refuses a text the browser counts at 60 characters or fewer and 720 code
    // points or fewer, so for every row it counts no more than the browser and accepts what the
    // browser accepts. Where the browser counts more, the screen is the stricter and that is
    // fine.
    #[test]
    fn it_never_counts_more_than_the_browser_does() {
        let table = cases();
        for row in table["rows"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap();
            let one = text(&row["cps"]);
            let shown = usize::try_from(row["graphemes"].as_u64().unwrap()).unwrap();
            let got = grapheme_count(&one);
            assert!(
                got <= shown,
                "{name}: counted {got}, the browser counts {shown}"
            );
            let times = usize::try_from(row["repeat"].as_u64().unwrap()).unwrap();
            let many = one.repeat(times);
            let shown_many = usize::try_from(row["repeat_graphemes"].as_u64().unwrap()).unwrap();
            let got_many = grapheme_count(&many);
            assert!(
                got_many <= shown_many,
                "{name} repeated: counted {got_many}, the browser counts {shown_many}"
            );
            let cps = usize::try_from(row["repeat_cps"].as_u64().unwrap()).unwrap();
            if shown_many <= NOTE_MAX_GRAPHEMES && cps <= NOTE_MAX_CHARS {
                assert!(
                    check_note_text(&many).is_ok(),
                    "{name} repeated was refused"
                );
            }
        }
    }

    #[test]
    fn it_refuses_what_the_browser_refuses_and_takes_what_it_takes() {
        let table = cases();
        for row in table["refused"].as_array().unwrap() {
            let err = check_note_text(&text(&row["cps"])).unwrap_err();
            let reason = err.extra.as_ref().and_then(|e| e["reason"].as_str());
            let want = match row["reason"].as_str().unwrap() {
                "start" => "start",
                "marks" => "marks",
                _ => "tags",
            };
            assert_eq!(reason, Some(want), "{}", row["name"]);
        }
        for row in table["accepted"].as_array().unwrap() {
            let t = text(&row["cps"]);
            assert!(check_note_text(&t).is_ok(), "{}", row["name"]);
            let shown = usize::try_from(row["graphemes"].as_u64().unwrap()).unwrap();
            assert!(grapheme_count(&t) <= shown, "{}", row["name"]);
        }
    }

    #[test]
    fn text_rules() {
        assert_eq!(check_note_text("  hi  ").unwrap(), "hi");
        for bad in [
            "",
            "   ",
            "\u{200B}\u{200B}",
            "a\nb",
            "a\u{202E}b",
            "a\u{0}b",
            "\u{3164}",
        ] {
            assert!(check_note_text(bad).is_err(), "{bad:?}");
        }
        assert!(check_note_text(&"a".repeat(60)).is_ok());
        assert!(check_note_text(&"a".repeat(61)).is_err());
        assert!(check_note_text(&"\u{1F468}\u{200D}\u{1F469}".repeat(60)).is_ok());
    }
}
