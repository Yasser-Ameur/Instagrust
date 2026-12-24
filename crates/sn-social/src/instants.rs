//! Instants (DESIGN 4.4.5, 4.7.4, 4.11): a photo taken in the app at the moment of sending, which
//! each mutual follower of its author can open once within 24 hours, and which the author keeps in
//! a private archive for `instants.archive_days`.
//!
//! The photo is not end to end encrypted: the server can read it. It has no address anywhere: its
//! upload purpose is `instant_image`, no view of it carries a URL, and the media host refuses its
//! blobs (they are stored under the extension `priv`). A recipient gets its bytes in the answer of
//! `POST /instants/{id}/open`, after the statement that records the open has committed, so the
//! primary key of `instant_opens` allows one answer per viewer and instant. The author reads it
//! from `GET /me/instants/{id}/photo` while it is in their archive, and a moderator from the
//! moderator route; both answers are `no-store` and carry the bytes in base 64. An unopened
//! instant shows its author and its age only: no thumbnail and no placeholder derived from the
//! photo.
//!
//! Removed (state 3) and deleted by their author (state 5) instants are absent to everyone but
//! moderators. A row in either state is kept only while an evidence hold names its photo, and the
//! hourly job drops it, with its photo, when the hold has ended. Deleting, the archive job and the
//! erasure of the author make a held instant such a row instead of deleting it.
//!
//! Who may open: the viewer follows the author and the author follows the viewer (both accepted),
//! neither has blocked the other, the viewer has not muted the author, both accounts are active
//! and unrestricted, and the viewer has not chosen to hide Instants. Every read and write checks
//! this in the statement that touches the instant, at the time of the call.
//!
//! Every refusal of a recipient's call is the same 404, so an instant that exists, one that does
//! not, one that was opened already and one the caller may not see cannot be told apart.

use std::time::Duration;

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, ErrorCode, Id, Json, MediaView, RateAction, RateLimiter, Timestamp};
use sn_jobs::{ClaimedJob, JobError, JobHandler};
use sqlx::PgConnection;

use crate::reads::{parse_avatar, rfc3339};
use crate::routes::{check_rate, db, page_query, query_pairs, validation};
use crate::{AttachedMedia, Social, TargetType};

/// How many instants an author may send in any 24 hours.
pub(crate) const PER_DAY: i64 = 30;
/// The longest caption, in user perceived characters.
pub(crate) const CAPTION_MAX_CHARS: usize = 100;
/// The most code points a caption may hold whatever they form: the bound the database checks. The
/// workspace has no text segmentation crate, so `caption_chars` approximates the count of user
/// perceived characters and this bound keeps a wrong approximation from storing a long text.
pub(crate) const CAPTION_MAX_CODE_POINTS: usize = 400;
/// The tray shows at most this many unopened instants.
const TRAY_MAX: i64 = 100;
/// The viewers an archive detail lists.
const OPENS_SHOWN: i64 = 200;
/// How often `instants.expire` and `instants.archive` run.
pub(crate) const EVERY: Duration = Duration::from_secs(3600);
/// The instants one transaction of a job handles.
const BATCH: i64 = 100;
/// The longest photo an instant may have: what one read of the store returns, so an open can never
/// hand out part of a photo.
const MAX_PHOTO_BYTES: u64 = 8 * 1024 * 1024;
/// How long one run keeps taking batches; what is left waits for the next run, and the run says so.
const RUN_BUDGET: Duration = Duration::from_secs(600);

/// Whether a run that started at `started` may take another batch of `step`.
fn within_budget(started: std::time::Instant, step: &'static str) -> bool {
    if started.elapsed() < RUN_BUDGET {
        return true;
    }
    tracing::warn!(
        step,
        "an instants run used its whole time budget and leaves the rest for the next run"
    );
    false
}
/// The class of the advisory lock that serialises one author's sends.
const SEND_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(7009, $1)";

/// The reactions a viewer may give, by their stored number, 1 to 6.
pub(crate) const REACTIONS: [&str; 6] = ["heart", "laugh", "wow", "sad", "fire", "thumbs_up"];

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such instant")
}

/// The part of a statement that decides whether viewer `v` ($1) may see an instant of author `a`:
/// both accounts active and unrestricted, a follow each way, no block either way, no mute of the
/// author by the viewer, and Instants not hidden by the viewer.
macro_rules! recipient_ok {
    () => {
        "a.state = 0 AND NOT a.restricted AND v.state = 0 AND NOT v.restricted \
         AND EXISTS (SELECT 1 FROM follows x WHERE x.follower_id = v.id AND x.followee_id = a.id) \
         AND EXISTS (SELECT 1 FROM follows y WHERE y.follower_id = a.id AND y.followee_id = v.id) \
         AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = v.id AND b.blocked_id = a.id) \
         AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = a.id AND b.blocked_id = v.id) \
         AND NOT EXISTS (SELECT 1 FROM mutes m WHERE m.muter_id = v.id AND m.muted_id = a.id) \
         AND NOT EXISTS (SELECT 1 FROM instant_settings s WHERE s.user_id = v.id AND s.hidden)"
    };
}

/// Whether an evidence hold was placed for instant `i` and has not ended: the one reason a removed
/// or deleted instant is kept. A hold names its instant, so another instant with the same bytes is
/// not held by it.
macro_rules! held {
    () => {
        "EXISTS (SELECT 1 FROM evidence_holds h WHERE h.instant_id = i.id AND h.until > now())"
    };
}

/// The people whose open of an instant its author is told of: still active and in no block with
/// the author, either way. The list and both counts use this one filter, so a count never tells
/// what the list does not show. `$o` is the alias of the open or reaction row and `u` the user.
macro_rules! visible_viewer {
    ($o:literal) => {
        concat!(
            "u.id = ", $o, ".viewer_id AND u.state = 0 \
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = u.id AND b.blocked_id = i.author_id) \
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = i.author_id AND b.blocked_id = u.id)"
        )
    };
}

/// The unopened instants of viewer $1, newest first: sent, inside the 24 hours, from the people
/// the viewer follows who follow back, not opened by the viewer yet. One statement, bounded.
const TRAY_SQL: &str = concat!(
    "SELECT i.id, a.id, a.username, a.display_name, a.avatar::text, a.is_private, i.created_at \
     FROM follows f JOIN users a ON a.id = f.followee_id JOIN users v ON v.id = f.follower_id \
       JOIN instants i ON i.author_id = a.id AND i.state = 1 \
         AND i.created_at > now() - interval '24 hours' \
     WHERE f.follower_id = $1 AND ",
    recipient_ok!(),
    " AND NOT EXISTS (SELECT 1 FROM instant_opens o WHERE o.instant_id = i.id AND o.viewer_id = $1) \
     ORDER BY i.id DESC LIMIT $2"
);

/// Opens instant $2 for viewer $1, in one statement: the instant is read `FOR SHARE`, so an unsend
/// waits for an open under way and an open after an unsend sees it, and the open is recorded when
/// the viewer may open it and has not. A second open, or one racing it, inserts nothing and gets
/// no row back, so only one call ever reaches the photo. Answers the media and the caption.
const OPEN_SQL: &str = concat!(
    "WITH target AS ( \
       SELECT i.id, i.media_id, i.caption FROM instants i \
         JOIN users a ON a.id = i.author_id JOIN users v ON v.id = $1 \
       WHERE i.id = $2 AND i.state = 1 AND i.created_at > now() - interval '24 hours' AND ",
    recipient_ok!(),
    " FOR SHARE OF i), \
     recorded AS ( \
       INSERT INTO instant_opens (instant_id, viewer_id) SELECT id, $1 FROM target \
       ON CONFLICT DO NOTHING RETURNING instant_id) \
     SELECT t.media_id, t.caption FROM target t JOIN recorded r ON r.instant_id = t.id"
);

/// Records viewer $1's reaction $3 to instant $2 when they opened it and may still see it. A new
/// reaction replaces the old one.
const REACT_SQL: &str = concat!(
    "INSERT INTO instant_reactions (instant_id, viewer_id, emoji) \
     SELECT i.id, $1, $3 FROM instants i \
       JOIN users a ON a.id = i.author_id JOIN users v ON v.id = $1 \
       JOIN instant_opens o ON o.instant_id = i.id AND o.viewer_id = $1 \
     WHERE i.id = $2 AND i.state IN (1, 4) AND ",
    recipient_ok!(),
    " ON CONFLICT (instant_id, viewer_id) DO UPDATE SET emoji = EXCLUDED.emoji, created_at = now() \
     RETURNING 1"
);

/// The columns of an instant in its author's archive: the opens and reactions are counted over the
/// viewers `visible_viewer!` keeps, as the list of openers is.
macro_rules! own_columns {
    () => {
        concat!(
            "SELECT i.id, i.media_id, i.caption, i.state, i.created_at, \
               i.state = 1 AND i.created_at <= now() - interval '24 hours', \
               (SELECT count(*) FROM instant_opens o JOIN users u ON ",
            visible_viewer!("o"),
            " WHERE o.instant_id = i.id), \
               (SELECT count(*) FROM instant_reactions r JOIN users u ON ",
            visible_viewer!("r"),
            " WHERE r.instant_id = i.id) \
             FROM instants i WHERE i.state NOT IN (3, 5) AND "
        )
    };
}
/// The author's instants, newest first, from the one after cursor $2 (null for the first page). A
/// removed instant and one the author deleted are not listed.
const ARCHIVE_SQL: &str = concat!(
    own_columns!(),
    "i.author_id = $1 AND ($2::bigint IS NULL OR i.id < $2) ORDER BY i.id DESC LIMIT $3"
);
/// One of the author's instants, in the shape of `ARCHIVE_SQL`.
const ONE_SQL: &str = concat!(own_columns!(), "i.id = $2 AND i.author_id = $1");
/// Who opened instant $2 of author $1 and when, with their reaction.
const OPENS_SQL: &str = concat!(
    "SELECT u.id, u.username, u.display_name, u.avatar::text, u.is_private, \
       o.opened_at, r.emoji \
     FROM instant_opens o JOIN instants i ON i.id = o.instant_id AND i.author_id = $1 \
       JOIN users u ON ",
    visible_viewer!("o"),
    " LEFT JOIN instant_reactions r ON r.instant_id = o.instant_id AND r.viewer_id = o.viewer_id \
     WHERE o.instant_id = $2 AND i.state NOT IN (3, 5) \
     ORDER BY o.opened_at, o.viewer_id LIMIT $3"
);
/// The photo of one of the author's instants still in their archive, for `GET .../photo`: not
/// removed, not deleted, sent less than $3 days ago.
const PHOTO_SQL: &str = "SELECT i.media_id, i.caption FROM instants i \
     WHERE i.id = $2 AND i.author_id = $1 AND i.state NOT IN (3, 5) \
       AND i.created_at > now() - make_interval(days => $3)";
/// The author of instant $2 for viewer $1, when the viewer opened it and may still see it: the
/// answer of `GET /instants/{id}`, which a reload of the viewer page needs to offer a reaction and
/// a reply. It reads no photo.
const KNOWN_SQL: &str = concat!(
    "SELECT a.id, a.username, a.display_name, a.avatar::text, a.is_private \
     FROM instants i JOIN users a ON a.id = i.author_id JOIN users v ON v.id = $1 \
       JOIN instant_opens o ON o.instant_id = i.id AND o.viewer_id = $1 \
     WHERE i.id = $2 AND i.state IN (1, 4) AND ",
    recipient_ok!()
);

const LOCK_AUTHOR_SQL: &str = "SELECT 1 FROM users WHERE id = $1 AND state = 0 FOR KEY SHARE";
/// The sends of the author in the last 24 hours: the seconds until the oldest of the last 30
/// leaves the window, when the author has sent 30; no row otherwise.
const PER_DAY_SQL: &str = "SELECT ceil(extract(epoch FROM sent_at + interval '24 hours' - now()))::bigint \
     FROM instant_sends WHERE author_id = $1 AND sent_at > now() - interval '24 hours' \
     ORDER BY sent_at DESC OFFSET $2 LIMIT 1";
const INSERT_SQL: &str = "INSERT INTO instants \
       (id, author_id, media_id, photo_key, photo_ext, photo_width, photo_height, caption) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING created_at";
const INSERT_SEND_SQL: &str = "INSERT INTO instant_sends (author_id) VALUES ($1)";
const UNSEND_SQL: &str =
    "UPDATE instants SET state = 2 WHERE id = $1 AND author_id = $2 AND state IN (1, 4)";
/// Whether the author still has instant $1 to unsend again: one removed or deleted is as missing
/// as one that never was.
const EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM instants \
     WHERE id = $1 AND author_id = $2 AND state NOT IN (3, 5))";
/// An instant of author $2 that is neither removed nor deleted, locked for its deletion.
const LOCK_OWN_SQL: &str = "SELECT id, media_id, state FROM instants \
     WHERE id = $1 AND author_id = $2 AND state NOT IN (3, 5) FOR UPDATE";
/// Which of the instants $1 an evidence hold names, read after their rows are locked, so that a
/// hold a report added while the lock was awaited is seen.
const HELD_SQL: &str = concat!(
    "SELECT i.id FROM instants i WHERE i.id = ANY($1) AND ",
    held!()
);
/// Marks held instants $1 as deleted by their author unless a moderator removed them.
const TOMBSTONE_SQL: &str =
    "UPDATE instants SET state = 5 WHERE id = ANY($1) AND state NOT IN (3, 5)";
/// How many instants the author sent in the last 24 hours.
const SENT_TODAY_SQL: &str = "SELECT count(*) FROM instant_sends WHERE author_id = $1 AND sent_at > now() - interval '24 hours'";
const SETTING_SQL: &str =
    "SELECT coalesce((SELECT hidden FROM instant_settings WHERE user_id = $1), false)";
const SET_SETTING_SQL: &str = "INSERT INTO instant_settings (user_id, hidden) VALUES ($1, $2) \
     ON CONFLICT (user_id) DO UPDATE SET hidden = EXCLUDED.hidden";

/// The sent instants past their 24 hours, locked for the state change; one locked elsewhere (an
/// open or an unsend under way) is skipped, not counted against the batch, and left for a run.
const LOCK_LAPSED_SQL: &str = "SELECT id FROM instants \
     WHERE state = 1 AND created_at <= now() - interval '24 hours' \
     ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED";
const LAPSE_SQL: &str = "UPDATE instants SET state = 4 WHERE id = ANY($1)";
/// A row the purge of its author holds is skipped, so the job never waits for one.
const PRUNE_SENDS_SQL: &str = "DELETE FROM instant_sends WHERE ctid = ANY(ARRAY( \
       SELECT ctid FROM instant_sends WHERE sent_at <= now() - interval '24 hours' \
       FOR UPDATE SKIP LOCKED))";
/// The instants sent more than $1 days ago, whatever their state except a removed or deleted one
/// that is held, locked for their end. Those the hold has not let go of stay for the job that ends
/// tombstones.
const LOCK_AGED_SQL: &str = concat!(
    "SELECT id, media_id, state FROM instants i \
     WHERE i.created_at <= now() - make_interval(days => $1) \
     AND (i.state NOT IN (3, 5) OR NOT ",
    held!(),
    ") ORDER BY i.created_at LIMIT $2 FOR UPDATE SKIP LOCKED"
);
/// The removed and deleted instants no hold names any more, locked for their end.
const LOCK_ENDED_SQL: &str = concat!(
    "SELECT id, media_id, state FROM instants i WHERE i.state IN (3, 5) AND NOT ",
    held!(),
    " ORDER BY i.id LIMIT $1 FOR UPDATE SKIP LOCKED"
);
/// The instants of author $1 that are not tombstones an evidence hold keeps, locked for their end.
const LOCK_AUTHORS_SQL: &str = concat!(
    "SELECT id, media_id, state FROM instants i WHERE i.author_id = $1 \
       AND (i.state NOT IN (3, 5) OR NOT ",
    held!(),
    ") ORDER BY i.id LIMIT $2 FOR UPDATE"
);
const DELETE_AGED_SQL: &str = "DELETE FROM instants WHERE id = ANY($1)";
/// The opens of the instants of a batch, with the reactions that belong to them, taken in ascending
/// (instant, viewer) order before the instants: the cascade would take them in heap order.
const DELETE_BATCH_OPENS_SQL: &str = "DELETE FROM instant_opens WHERE (instant_id, viewer_id) IN ( \
       SELECT instant_id, viewer_id FROM instant_opens WHERE instant_id = ANY($1) \
       ORDER BY instant_id, viewer_id FOR UPDATE)";
/// The opens viewer $1 made, in ascending instant order, the order of `DELETE_BATCH_OPENS_SQL`.
const DELETE_VIEWER_OPENS_SQL: &str = "DELETE FROM instant_opens WHERE (instant_id, viewer_id) IN ( \
       SELECT instant_id, viewer_id FROM instant_opens WHERE viewer_id = $1 \
       ORDER BY instant_id FOR UPDATE)";

/// The body of `POST /me/instants`: both fields are required and no other is accepted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewInstant {
    media_id: Id,
    caption: String,
}

/// The body of `PUT /instants/{id}/reaction`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReactionBody {
    emoji: String,
}

/// The body of `PUT /me/instants/settings`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    hidden: bool,
}

/// An unopened instant as its recipient sees it: its author and when it was sent, nothing of the
/// photo.
#[derive(Serialize)]
pub struct TileView {
    pub id: Id,
    pub author: UserBrief,
    pub created_at: String,
    /// When the 24 hours end.
    pub expires_at: String,
}

#[derive(Serialize)]
struct Tray {
    items: Vec<TileView>,
}

/// The answer of an open: the caption and the photo, once.
#[derive(Serialize)]
struct Opened {
    id: Id,
    caption: String,
    content_type: &'static str,
    width: u32,
    height: u32,
    /// The JPEG bytes, base 64.
    data: String,
}

/// An instant in its author's archive.
#[derive(Serialize)]
pub struct OwnView {
    pub id: Id,
    pub caption: String,
    /// `sent`, `expired` (the recipients' 24 hours ended), `unsent` or `removed`.
    pub state: &'static str,
    pub created_at: String,
    /// When the recipients' 24 hours end.
    pub expires_at: String,
    pub opened_count: i64,
    pub reaction_count: i64,
    pub media: Option<MediaView>,
}

#[derive(Serialize)]
struct ArchivePage {
    items: Vec<OwnView>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct OpenView {
    user: UserBrief,
    opened_at: String,
    reaction: Option<&'static str>,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    instant: OwnView,
    opens: Vec<OpenView>,
    /// True when more viewers opened it than `opens` lists.
    opens_truncated: bool,
}

/// The viewer's setting and what the author may still send: the send page asks before it uploads
/// a photo, so a photo is never uploaded for a send the day's limit refuses.
#[derive(Serialize)]
struct Settings {
    hidden: bool,
    /// How many more Instants the author may send now, 0 to 30.
    sends_left: i64,
    /// The seconds until the next send is allowed, when `sends_left` is 0.
    next_send_s: Option<i64>,
}

/// The answer of `PUT /me/instants/settings`.
#[derive(Serialize)]
struct SavedSetting {
    hidden: bool,
}

/// The answer of `GET /instants/{id}`: the author of an Instant the caller opened.
#[derive(Serialize)]
struct Known {
    id: Id,
    author: UserBrief,
}

type ArchiveRow = (i64, i64, String, i16, Timestamp, bool, i64, i64);
/// A tray row: instant, author id, username, display name, avatar, privacy and the send time.
type TrayRow = (i64, i64, String, String, Option<String>, bool, Timestamp);
/// An opener of an instant: id, username, display name, avatar, privacy, the time and the reaction.
type OpenRow = (
    i64,
    String,
    String,
    Option<String>,
    bool,
    Timestamp,
    Option<i16>,
);

pub(crate) fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Social: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/instants", get(tray))
        .route("/instants/{instant_id}", get(known))
        .route("/instants/{instant_id}/open", post(open))
        .route("/instants/{instant_id}/reaction", put(react))
        .route("/me/instants", get(archive).post(create))
        .route("/me/instants/settings", get(settings).put(set_settings))
        .route("/me/instants/{instant_id}", get(detail).delete(erase))
        .route("/me/instants/{instant_id}/photo", get(photo))
        .route("/me/instants/{instant_id}/unsend", post(unsend))
}

/// A JSON answer no cache may keep: an instant's answers are about one viewer at one time.
fn no_store<T: Serialize>(status: StatusCode, body: T) -> Response {
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn instant_id(raw: &str) -> Result<Id, ApiError> {
    raw.parse().map_err(|_| not_found())
}

/// `GET /instants`: the viewer's unopened instants, newest first, at most 100.
async fn tray(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let rows: Vec<TrayRow> = sqlx::query_as(TRAY_SQL)
        .bind(user.user_id.as_i64())
        .bind(TRAY_MAX)
        .fetch_all(social.pool())
        .await
        .map_err(db("listing the unopened instants"))?;
    let items = rows
        .into_iter()
        .map(
            |(id, author, username, display_name, avatar, is_private, at)| TileView {
                id: Id::from_i64(id),
                author: UserBrief {
                    id: Id::from_i64(author),
                    username,
                    display_name,
                    avatar: parse_avatar(avatar.as_deref()),
                    is_private,
                },
                created_at: rfc3339(at),
                expires_at: rfc3339(at + time::Duration::hours(24)),
            },
        )
        .collect();
    Ok(no_store(StatusCode::OK, Tray { items }))
}

/// `GET /instants/{instant_id}`: who sent an Instant the caller opened and may still see; 404 for
/// every other Instant, whatever the reason. It carries no photo.
async fn known(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let id = instant_id(&raw)?;
    let row: Option<(i64, String, String, Option<String>, bool)> = sqlx::query_as(KNOWN_SQL)
        .bind(user.user_id.as_i64())
        .bind(id.as_i64())
        .fetch_optional(social.pool())
        .await
        .map_err(db("reading an opened instant"))?;
    let (author, username, display_name, avatar, is_private) = row.ok_or_else(not_found)?;
    Ok(no_store(
        StatusCode::OK,
        Known {
            id,
            author: UserBrief {
                id: Id::from_i64(author),
                username,
                display_name,
                avatar: parse_avatar(avatar.as_deref()),
                is_private,
            },
        },
    ))
}

/// `GET /me/instants/{instant_id}/photo`: the photo of the author's own Instant, in the shape of
/// an open's answer, while it is in the archive; 404 for anyone else's, a removed or deleted one,
/// and one past `instants.archive_days`.
async fn photo(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let id = instant_id(&raw)?;
    let row: Option<(i64, String)> = sqlx::query_as(PHOTO_SQL)
        .bind(user.user_id.as_i64())
        .bind(id.as_i64())
        .bind(i32::try_from(social.archive_days()).unwrap_or(365))
        .fetch_optional(social.pool())
        .await
        .map_err(db("reading an instant's photo"))?;
    let (media, caption) = row.ok_or_else(not_found)?;
    let image = social
        .inner
        .media
        .read_image(Id::from_i64(media))
        .await?
        .ok_or_else(not_found)?;
    Ok(no_store(
        StatusCode::OK,
        Opened {
            id,
            caption,
            content_type: "image/jpeg",
            width: image.width,
            height: image.height,
            data: STANDARD.encode(&image.bytes),
        },
    ))
}

/// `POST /instants/{instant_id}/open`: records the open, then answers the photo; 404 for every
/// instant the caller may not open, whatever the reason.
async fn open(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    let id = instant_id(&raw)?;
    social
        .open_instant(&user, id)
        .await
        .map(|o| no_store(StatusCode::OK, o))
}

/// `PUT /instants/{instant_id}/reaction`: 204; 404 unless the caller opened the instant.
async fn react(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
    Json(body): Json<ReactionBody>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    let id = instant_id(&raw)?;
    let Some(number) = REACTIONS.iter().position(|r| *r == body.emoji) else {
        return Err(validation(
            "emoji must be heart, laugh, wow, sad, fire or thumbs_up",
        ));
    };
    let stored = i16::try_from(number + 1).unwrap_or(1);
    let done: Option<i32> = sqlx::query_scalar(REACT_SQL)
        .bind(user.user_id.as_i64())
        .bind(id.as_i64())
        .bind(stored)
        .fetch_optional(social.pool())
        .await
        .map_err(db("saving a reaction"))?;
    done.ok_or_else(not_found)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /me/instants`: 201, the new instant in the author's archive shape.
async fn create(
    State(social): State<Social>,
    user: CurrentUser,
    Json(body): Json<NewInstant>,
) -> Result<Response, ApiError> {
    // No rate rule of its own: the 30 in 24 hours that `create_instant` counts exactly is the limit.
    caption_problem(&body.caption)?;
    let view = social
        .create_instant(&user, body.media_id, &body.caption)
        .await?;
    Ok(no_store(StatusCode::CREATED, view))
}

/// `GET /me/instants?cursor&limit`: the author's archive, newest first.
async fn archive(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let (limit, cursor) = page_query(&query_pairs(query.as_deref()))?;
    let mut rows: Vec<ArchiveRow> = sqlx::query_as(ARCHIVE_SQL)
        .bind(user.user_id.as_i64())
        .bind(cursor.map(Id::as_i64))
        .bind(i64::from(limit) + 1)
        .fetch_all(social.pool())
        .await
        .map_err(db("listing the archive"))?;
    let more = rows.len() > usize::try_from(limit).unwrap_or(usize::MAX);
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next_cursor = more.then(|| rows.last().map(|r| r.0.to_string())).flatten();
    let items = social.own_views(rows).await?;
    Ok(no_store(StatusCode::OK, ArchivePage { items, next_cursor }))
}

/// `GET /me/instants/{instant_id}`: one of the author's instants with who opened it and what they
/// reacted; 404 for anyone else's.
async fn detail(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let id = instant_id(&raw)?;
    let row: Option<ArchiveRow> = sqlx::query_as(ONE_SQL)
        .bind(user.user_id.as_i64())
        .bind(id.as_i64())
        .fetch_optional(social.pool())
        .await
        .map_err(db("reading an instant"))?;
    let row = row.ok_or_else(not_found)?;
    let mut opens: Vec<OpenRow> = sqlx::query_as(OPENS_SQL)
        .bind(user.user_id.as_i64())
        .bind(id.as_i64())
        .bind(OPENS_SHOWN + 1)
        .fetch_all(social.pool())
        .await
        .map_err(db("listing who opened an instant"))?;
    let opens_truncated = opens.len() > usize::try_from(OPENS_SHOWN).unwrap_or(usize::MAX);
    opens.truncate(usize::try_from(OPENS_SHOWN).unwrap_or(usize::MAX));
    let instant = social
        .own_views(vec![row])
        .await?
        .pop()
        .ok_or_else(not_found)?;
    let opens = opens
        .into_iter()
        .map(
            |(viewer, username, display_name, avatar, is_private, at, emoji)| OpenView {
                user: UserBrief {
                    id: Id::from_i64(viewer),
                    username,
                    display_name,
                    avatar: parse_avatar(avatar.as_deref()),
                    is_private,
                },
                opened_at: rfc3339(at),
                reaction: emoji
                    .and_then(|e| usize::try_from(e).ok())
                    .and_then(|e| REACTIONS.get(e.wrapping_sub(1)))
                    .copied(),
            },
        )
        .collect();
    Ok(no_store(
        StatusCode::OK,
        Detail {
            instant,
            opens,
            opens_truncated,
        },
    ))
}

/// `POST /me/instants/{instant_id}/unsend`: 204. The recipients who have not opened it never can;
/// the author keeps it in the archive, marked unsent.
async fn unsend(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::PostDelete, &user)?;
    let id = instant_id(&raw)?;
    let changed = sqlx::query(UNSEND_SQL)
        .bind(id.as_i64())
        .bind(user.user_id.as_i64())
        .execute(social.pool())
        .await
        .map_err(db("unsending an instant"))?
        .rows_affected();
    if changed == 0 {
        let mine: bool = sqlx::query_scalar(EXISTS_SQL)
            .bind(id.as_i64())
            .bind(user.user_id.as_i64())
            .fetch_one(social.pool())
            .await
            .map_err(db("reading an instant"))?;
        if !mine {
            return Err(not_found());
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/instants/{instant_id}`: 204; deletes the instant and its photo from the archive
/// at once, and with it who opened it and what they reacted.
async fn erase(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(raw): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::PostDelete, &user)?;
    let id = instant_id(&raw)?;
    social.delete_instant(&user, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /me/instants/settings`.
async fn settings(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<Response, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let hidden: bool = sqlx::query_scalar(SETTING_SQL)
        .bind(user.user_id.as_i64())
        .fetch_one(social.pool())
        .await
        .map_err(db("reading the Instants setting"))?;
    let sent: i64 = sqlx::query_scalar(SENT_TODAY_SQL)
        .bind(user.user_id.as_i64())
        .fetch_one(social.pool())
        .await
        .map_err(db("counting the author's instants"))?;
    let next_send_s: Option<i64> = if sent >= PER_DAY {
        sqlx::query_scalar(PER_DAY_SQL)
            .bind(user.user_id.as_i64())
            .bind(PER_DAY - 1)
            .fetch_optional(social.pool())
            .await
            .map_err(db("counting the author's instants"))?
            .map(|s: i64| s.clamp(1, 86_400))
    } else {
        None
    };
    Ok(no_store(
        StatusCode::OK,
        Settings {
            hidden,
            sends_left: (PER_DAY - sent).max(0),
            next_send_s,
        },
    ))
}

/// `PUT /me/instants/settings`: 200, the setting as saved.
async fn set_settings(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<SettingsBody>,
) -> Result<Response, ApiError> {
    // The rule of the other settings of what a person sees of others (blocks and mutes).
    check_rate(&social, &limiter, RateAction::Block, &user)?;
    sqlx::query(SET_SETTING_SQL)
        .bind(user.user_id.as_i64())
        .bind(body.hidden)
        .execute(social.pool())
        .await
        .map_err(db("saving the Instants setting"))?;
    Ok(no_store(
        StatusCode::OK,
        SavedSetting {
            hidden: body.hidden,
        },
    ))
}

/// Characters a caption refuses, as display names and bios do: controls (line breaks and tabs
/// too), the bidirectional embedding, override and isolate controls, the line and paragraph
/// separators and U+FEFF.
fn refused_in_caption(c: char) -> bool {
    c.is_control()
        || ('\u{202A}'..='\u{202E}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}')
}

/// Whether `c` joins the character before it into one user perceived character: a combining
/// mark, a variation selector, the zero width joiner, an emoji skin tone modifier or a tag.
fn joins_previous(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}' | '\u{FE20}'..='\u{FE2F}'
        | '\u{200D}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')
}

/// How many user perceived characters `text` holds: its code points, less those that join the one
/// before, less the one after a zero width joiner, and a pair of regional indicators (a flag)
/// counted once.
pub(crate) fn caption_chars(text: &str) -> usize {
    let mut count = 0;
    let mut after_joiner = false;
    let mut lone_flag = false;
    for c in text.chars() {
        let flag = ('\u{1F1E6}'..='\u{1F1FF}').contains(&c);
        if joins_previous(c) {
            after_joiner = c == '\u{200D}';
            continue;
        }
        if after_joiner {
            after_joiner = false;
            continue;
        }
        if flag && lone_flag {
            lone_flag = false;
            continue;
        }
        lone_flag = flag;
        count += 1;
    }
    count
}

/// 422 unless the caption is at most 100 user perceived characters and holds nothing that
/// `refused_in_caption` names. An empty caption is allowed.
pub(crate) fn caption_problem(caption: &str) -> Result<(), ApiError> {
    if caption.chars().any(refused_in_caption) {
        return Err(validation(
            "a caption must not hold control, bidirectional control or separator characters",
        ));
    }
    if caption.chars().count() > CAPTION_MAX_CODE_POINTS
        || caption_chars(caption) > CAPTION_MAX_CHARS
    {
        return Err(validation("a caption is at most 100 characters"));
    }
    Ok(())
}

/// An instant's state as a moderator reads it.
fn mod_state(state: i16) -> &'static str {
    match state {
        5 => "deleted_by_author",
        s => state_name(s, false),
    }
}

/// An instant for a moderator: its view as JSON, and where its photo is kept (blob key and
/// extension), which stays whatever happened to the asset.
pub struct ModInstant {
    pub view: serde_json::Value,
    pub photo: (Vec<u8>, i16),
}

/// An instant in any state, with its author when the author still exists and whether an evidence
/// hold names it, for a moderator: only while a report of it is open or a hold of it has not ended,
/// otherwise the row is as missing as one that does not exist. $2 is `TargetType::Instant`.
const MODERATION_SQL: &str = concat!(
    "SELECT i.id, i.author_id, i.photo_key, i.photo_ext, i.photo_width, i.photo_height, i.caption, \
       i.state, i.created_at, u.username, u.display_name, u.avatar::text, u.is_private, ",
    held!(),
    " FROM instants i LEFT JOIN users u ON u.id = i.author_id WHERE i.id = $1 AND (",
    held!(),
    " OR EXISTS (SELECT 1 FROM reports r WHERE r.target_type = $2 AND r.target_id = i.id \
                 AND r.state = 0))"
);
/// When those who reported instant $1 opened it: the times only, never who reported. $2 is
/// `TargetType::Instant`.
const REPORTERS_OPENED_SQL: &str = "SELECT o.opened_at FROM instant_opens o \
     WHERE o.instant_id = $1 AND EXISTS (SELECT 1 FROM reports r WHERE r.target_type = $2 \
       AND r.target_id = $1 AND r.reporter_id = o.viewer_id) ORDER BY o.opened_at LIMIT 50";

fn state_name(state: i16, lapsed: bool) -> &'static str {
    match state {
        2 => "unsent",
        3 => "removed",
        4 => "expired",
        _ if lapsed => "expired",
        _ => "sent",
    }
}

impl Social {
    /// Records the open of instant `id` by `user` and answers its photo. The statement that
    /// records it has committed before the photo is read, so a photo that cannot be read leaves
    /// the instant opened.
    async fn open_instant(&self, user: &CurrentUser, id: Id) -> Result<Opened, ApiError> {
        let row: Option<(i64, String)> = sqlx::query_as(OPEN_SQL)
            .bind(user.user_id.as_i64())
            .bind(id.as_i64())
            .fetch_optional(self.pool())
            .await
            .map_err(db("opening an instant"))?;
        let (media, caption) = row.ok_or_else(not_found)?;
        let image = self
            .inner
            .media
            .read_image(Id::from_i64(media))
            .await
            .map_err(|e| {
                tracing::warn!(instant = %id, error = %e, "reading an opened instant's photo");
                photo_lost()
            })?
            .ok_or_else(photo_lost)?;
        Ok(Opened {
            id,
            caption,
            content_type: "image/jpeg",
            width: image.width,
            height: image.height,
            data: STANDARD.encode(&image.bytes),
        })
    }

    /// Sends an instant of `user`: the 30 per day rule and the attachment of the photo, which must
    /// be a finished photo of the author's.
    async fn create_instant(
        &self,
        user: &CurrentUser,
        media: Id,
        caption: &str,
    ) -> Result<OwnView, ApiError> {
        let author = user.user_id;
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("starting an instant"))?;
        let key = i32::try_from(author.as_i64() & 0x7fff_ffff).unwrap_or(0);
        sqlx::query(SEND_LOCK_SQL)
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(db("locking the author's instants"))?;
        let live: Option<i32> = sqlx::query_scalar(LOCK_AUTHOR_SQL)
            .bind(author.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("locking the author"))?;
        if live.is_none() {
            return Err(ApiError::new(
                ErrorCode::Unauthenticated,
                "the account is not available",
            ));
        }
        let attached: Vec<AttachedMedia> =
            self.inner.media.attach(&mut tx, author, &[media]).await?;
        let photo = attached
            .first()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "media not found"))?;
        if photo.purpose != "instant_image" {
            return Err(ApiError::new(ErrorCode::NotFound, "media not found"));
        }
        if photo.failed {
            return Err(validation("the photo failed processing"));
        }
        if !photo.ready {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The photo is still being processed. Try again in a moment.",
            )
            .with_extra(serde_json::json!({"reason": "media_processing"})));
        }
        let wait: Option<i64> = sqlx::query_scalar(PER_DAY_SQL)
            .bind(author.as_i64())
            .bind(PER_DAY - 1)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("counting the author's instants"))?;
        let place = self
            .inner
            .media
            .image_source(&mut tx, media)
            .await
            .map_err(db("locating an instant's photo"))?;
        // A send the limit or the photo's size refuses releases the photo at once, instead of
        // leaving it for the upload collector: it was an Instant's and nothing else's.
        let refusal = match (&wait, &place) {
            (Some(wait), _) => {
                let mut e = ApiError::new(
                    ErrorCode::RateLimited,
                    "You can send at most 30 Instants in 24 hours.",
                )
                .with_extra(serde_json::json!({"limit": "instants_per_day"}));
                e.retry_after_s = Some(u32::try_from((*wait).clamp(1, 86_400)).unwrap_or(86_400));
                Some(e)
            }
            (None, None) => Some(validation("the photo failed processing")),
            // An open reads at most this much of the photo, so a larger one is refused here and
            // never cut short after its open was recorded.
            (None, Some(p)) if p.bytes > MAX_PHOTO_BYTES => {
                Some(validation("the photo is too large to send"))
            }
            (None, Some(_)) => None,
        };
        if let Some(refusal) = refusal {
            self.inner
                .media
                .release(&mut tx, media)
                .await
                .map_err(db("releasing a refused photo"))?;
            tx.commit().await.map_err(db("refusing an instant"))?;
            return Err(refusal);
        }
        let place = place.ok_or_else(|| validation("the photo failed processing"))?;
        let id = self.inner.ids.next_id().map_err(ApiError::from)?;
        let created: Timestamp = sqlx::query_scalar(INSERT_SQL)
            .bind(id.as_i64())
            .bind(author.as_i64())
            .bind(media.as_i64())
            .bind(&place.key)
            .bind(place.ext)
            .bind(i32::try_from(place.width).unwrap_or(i32::MAX))
            .bind(i32::try_from(place.height).unwrap_or(i32::MAX))
            .bind(caption)
            .fetch_one(&mut *tx)
            .await
            .map_err(db("saving an instant"))?;
        sqlx::query(INSERT_SEND_SQL)
            .bind(author.as_i64())
            .execute(&mut *tx)
            .await
            .map_err(db("counting an instant"))?;
        tx.commit().await.map_err(db("saving an instant"))?;
        let media = self.inner.media.views(&[media]).await?.pop().map(unlisted);
        Ok(OwnView {
            id,
            caption: caption.to_owned(),
            state: "sent",
            created_at: rfc3339(created),
            expires_at: rfc3339(created + time::Duration::hours(24)),
            opened_count: 0,
            reaction_count: 0,
            media,
        })
    }

    /// The archive shape of `rows`, with their photos' views in one call.
    async fn own_views(&self, rows: Vec<ArchiveRow>) -> Result<Vec<OwnView>, ApiError> {
        let ids: Vec<Id> = rows.iter().map(|r| Id::from_i64(r.1)).collect();
        let views = self.inner.media.views(&ids).await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, media, caption, state, at, lapsed, opened, reacted)| OwnView {
                    id: Id::from_i64(id),
                    caption,
                    state: state_name(state, lapsed),
                    created_at: rfc3339(at),
                    expires_at: rfc3339(at + time::Duration::hours(24)),
                    opened_count: opened,
                    reaction_count: reacted,
                    media: views
                        .iter()
                        .find(|v| v.id.as_i64() == media)
                        .cloned()
                        .map(unlisted),
                },
            )
            .collect())
    }

    /// An instant in any state for a moderator, whoever its author is or became, with where its
    /// photo is kept; None for one that does not exist. The view carries no address of the photo:
    /// the moderator route reads the bytes from the place and puts them in its own answer.
    pub async fn instant_for_moderation(&self, id: Id) -> Result<Option<ModInstant>, ApiError> {
        type Row = (
            i64,
            i64,
            Vec<u8>,
            i16,
            i32,
            i32,
            String,
            i16,
            Timestamp,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<bool>,
            bool,
        );
        let row: Option<Row> = sqlx::query_as(MODERATION_SQL)
            .bind(id.as_i64())
            .bind(TargetType::Instant as i16)
            .fetch_optional(self.pool())
            .await
            .map_err(db("reading an instant for moderation"))?;
        let Some((
            id,
            author,
            key,
            ext,
            width,
            height,
            caption,
            state,
            at,
            username,
            display_name,
            avatar,
            is_private,
            held,
        )) = row
        else {
            return Ok(None);
        };
        let opens: Vec<(Timestamp,)> = sqlx::query_as(REPORTERS_OPENED_SQL)
            .bind(id)
            .bind(TargetType::Instant as i16)
            .fetch_all(self.pool())
            .await
            .map_err(db("reading who opened a reported instant"))?;
        let author_view = username.map(|username| UserBrief {
            id: Id::from_i64(author),
            username,
            display_name: display_name.unwrap_or_default(),
            avatar: parse_avatar(avatar.as_deref()),
            is_private: is_private.unwrap_or(false),
        });
        let view = serde_json::json!({
            "id": Id::from_i64(id),
            "author_id": Id::from_i64(author),
            "author": author_view,
            "caption": caption,
            "state": mod_state(state),
            "created_at": rfc3339(at),
            "width": width,
            "height": height,
            "held": held,
            "reporters_opened": opens
                .into_iter()
                .map(|(at,)| serde_json::json!({"opened_at": rfc3339(at)}))
                .collect::<Vec<_>>(),
        });
        Ok(Some(ModInstant {
            view,
            photo: (key, ext),
        }))
    }

    /// Deletes instant `id` of `user` from their archive: the row and the photo go at once, unless
    /// an evidence hold names the photo, which makes the row a tombstone only moderators can reach
    /// until the hold ends. 404 for anyone else's, and for one a moderator removed.
    async fn delete_instant(&self, user: &CurrentUser, id: Id) -> Result<(), ApiError> {
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("deleting an instant"))?;
        let row: Option<(i64, i64, i16)> = sqlx::query_as(LOCK_OWN_SQL)
            .bind(id.as_i64())
            .bind(user.user_id.as_i64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db("deleting an instant"))?;
        let row = row.ok_or_else(not_found)?;
        self.retire_instants(&mut tx, &[row])
            .await
            .map_err(db("deleting an instant"))?;
        tx.commit().await.map_err(db("deleting an instant"))
    }

    /// Everything an author's account holds of Instants, for the data export: their instants with
    /// who opened each and what they reacted, and the instants they opened (author and time, never
    /// the photo).
    pub(crate) async fn export_instants(&self, user: Id) -> Result<serde_json::Value, sqlx::Error> {
        let sent: Vec<(i64, i64, String, i16, Timestamp, bool)> = sqlx::query_as(
            "SELECT id, media_id, caption, state, created_at, \
               state = 1 AND created_at <= now() - interval '24 hours' FROM instants \
             WHERE author_id = $1 AND state NOT IN (3, 5) ORDER BY id",
        )
        .bind(user.as_i64())
        .fetch_all(self.pool())
        .await?;
        let opens: Vec<(i64, i64, Timestamp, Option<i16>)> = sqlx::query_as(concat!(
            "SELECT o.instant_id, o.viewer_id, o.opened_at, r.emoji FROM instant_opens o \
             JOIN instants i ON i.id = o.instant_id \
             JOIN users u ON ",
            visible_viewer!("o"),
            " LEFT JOIN instant_reactions r ON r.instant_id = o.instant_id AND r.viewer_id = o.viewer_id \
             WHERE i.author_id = $1 AND i.state NOT IN (3, 5) ORDER BY o.instant_id, o.opened_at, o.viewer_id"
        ))
        .bind(user.as_i64())
        .fetch_all(self.pool())
        .await?;
        let seen: Vec<(i64, i64, Timestamp)> = sqlx::query_as(
            "SELECT o.instant_id, i.author_id, o.opened_at FROM instant_opens o \
             JOIN instants i ON i.id = o.instant_id \
             WHERE o.viewer_id = $1 AND i.state NOT IN (3, 5) \
             ORDER BY o.opened_at, o.instant_id",
        )
        .bind(user.as_i64())
        .fetch_all(self.pool())
        .await?;
        let hidden: bool = sqlx::query_scalar(SETTING_SQL)
            .bind(user.as_i64())
            .fetch_one(self.pool())
            .await?;
        let sent: Vec<serde_json::Value> = sent
            .into_iter()
            .map(|(id, media, caption, state, at, lapsed)| {
                serde_json::json!({
                    "id": id.to_string(),
                    "media_id": media.to_string(),
                    "caption": caption,
                    "state": state_name(state, lapsed),
                    "created_at": rfc3339(at),
                    "opened_by": opens.iter().filter(|o| o.0 == id).map(|(_, viewer, at, emoji)| {
                        serde_json::json!({
                            "user_id": viewer.to_string(),
                            "opened_at": rfc3339(*at),
                            "reaction": emoji
                                .and_then(|e| usize::try_from(e).ok())
                                .and_then(|e| REACTIONS.get(e.wrapping_sub(1))),
                        })
                    }).collect::<Vec<_>>(),
                })
            })
            .collect();
        let seen: Vec<serde_json::Value> = seen
            .into_iter()
            .map(|(id, author, at)| {
                serde_json::json!({
                    "instant_id": id.to_string(),
                    "author_id": author.to_string(),
                    "opened_at": rfc3339(at),
                })
            })
            .collect();
        Ok(serde_json::json!({
            "sent": sent,
            "opened": seen,
            "hidden": hidden,
        }))
    }

    /// Ends every instant of a purged user, with their photos, and every open and reaction the
    /// user left on others' instants: an instant an evidence hold names stays as a tombstone for
    /// moderators until the hold ends. Idempotent.
    pub(crate) async fn purge_instants(&self, user: Id) -> Result<(), sqlx::Error> {
        loop {
            let mut tx = self.pool().begin().await?;
            sn_db::purge::lock_purges(&mut tx).await?;
            let rows: Vec<(i64, i64, i16)> = sqlx::query_as(LOCK_AUTHORS_SQL)
                .bind(user.as_i64())
                .bind(BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if rows.is_empty() {
                tx.rollback().await?;
                break;
            }
            self.retire_instants(&mut tx, &rows).await?;
            tx.commit().await?;
        }
        let mut tx = self.pool().begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        for sql in [
            DELETE_VIEWER_OPENS_SQL,
            "DELETE FROM instant_sends WHERE author_id = $1",
            "DELETE FROM instant_settings WHERE user_id = $1",
        ] {
            sqlx::query(sql)
                .bind(user.as_i64())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Ends the locked instants `rows` (instant, media, state) in the caller's transaction. Every
    /// one that is not a tombstone yet has its photo released, in ascending media order, held or
    /// not: the author's asset, its storage count and its address are gone at once. Those an
    /// evidence hold names become tombstones (state 5, or the state 3 of a removal) and keep the
    /// row, which the hold alone keeps the bytes for; the others are deleted with their opens and
    /// reactions. A tombstone whose hold ended is deleted without a second release.
    async fn retire_instants(
        &self,
        conn: &mut PgConnection,
        rows: &[(i64, i64, i16)],
    ) -> Result<(), sqlx::Error> {
        let all: Vec<i64> = rows.iter().map(|r| r.0).collect();
        let held: Vec<i64> = sqlx::query_scalar(HELD_SQL)
            .bind(&all)
            .fetch_all(&mut *conn)
            .await?;
        let mut media: Vec<i64> = rows
            .iter()
            .filter(|r| !matches!(r.2, 3 | 5))
            .map(|r| r.1)
            .collect();
        media.sort_unstable();
        media.dedup();
        for m in media {
            self.inner.media.release(conn, Id::from_i64(m)).await?;
        }
        if !held.is_empty() {
            sqlx::query(TOMBSTONE_SQL)
                .bind(&held)
                .execute(&mut *conn)
                .await?;
        }
        let ids: Vec<i64> = rows
            .iter()
            .filter(|r| !held.contains(&r.0))
            .map(|r| r.0)
            .collect();
        sqlx::query(DELETE_BATCH_OPENS_SQL)
            .bind(&ids)
            .execute(&mut *conn)
            .await?;
        sqlx::query(DELETE_AGED_SQL)
            .bind(&ids)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// One run of `instants.expire`: ends the recipients' window of every sent instant past its 24
    /// hours (state expired; no row is deleted, the author's archive holds it), ends the removed
    /// and deleted instants no evidence hold names any more, and removes the send counts past 24
    /// hours.
    pub(crate) async fn expire_instants(&self) -> Result<(), sqlx::Error> {
        let started = std::time::Instant::now();
        while within_budget(started, "lapse") {
            let mut tx = self.pool().begin().await?;
            let ids: Vec<i64> = sqlx::query_scalar(LOCK_LAPSED_SQL)
                .bind(BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if ids.is_empty() {
                tx.rollback().await?;
                break;
            }
            sqlx::query(LAPSE_SQL).bind(&ids).execute(&mut *tx).await?;
            tx.commit().await?;
        }
        let started = std::time::Instant::now();
        while within_budget(started, "end tombstones") {
            let mut tx = self.pool().begin().await?;
            let rows: Vec<(i64, i64, i16)> = sqlx::query_as(LOCK_ENDED_SQL)
                .bind(BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if rows.is_empty() {
                tx.rollback().await?;
                break;
            }
            self.retire_instants(&mut tx, &rows).await?;
            tx.commit().await?;
        }
        sqlx::query(PRUNE_SENDS_SQL).execute(self.pool()).await?;
        Ok(())
    }

    /// One run of `instants.archive`: ends the instants sent more than `archive_days` ago, in any
    /// state, with their photos, opens and reactions, a batch per transaction; one an evidence
    /// hold names stays a tombstone until the hold ends.
    pub(crate) async fn archive_instants(&self) -> Result<(), sqlx::Error> {
        let days = i32::try_from(self.archive_days()).unwrap_or(365);
        let started = std::time::Instant::now();
        while within_budget(started, "archive") {
            let mut tx = self.pool().begin().await?;
            let rows: Vec<(i64, i64, i16)> = sqlx::query_as(LOCK_AGED_SQL)
                .bind(days)
                .bind(BATCH)
                .fetch_all(&mut *tx)
                .await?;
            if rows.is_empty() {
                tx.rollback().await?;
                break;
            }
            self.retire_instants(&mut tx, &rows).await?;
            tx.commit().await?;
        }
        Ok(())
    }
}

/// The view of an instant's photo as the author sees it: its state and size, and nothing that
/// leads to the photo, whatever the media module listed. The photo has no address; the author's
/// route and the moderators' read the bytes.
fn unlisted(mut view: MediaView) -> MediaView {
    view.renditions.clear();
    view.poster = None;
    view.thumbhash = None;
    view.hls = None;
    view
}

fn photo_lost() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "The photo could not be loaded. This Instant counts as opened.",
    )
}

pub(crate) struct Expire {
    pub(crate) social: Social,
}

pub(crate) struct Archive {
    pub(crate) social: Social,
}

impl JobHandler for Expire {
    fn kind(&self) -> &'static str {
        "instants.expire"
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

    /// Repeating a run is safe: it changes only sent instants past their 24 hours.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            self.social
                .expire_instants()
                .await
                .map_err(|e| JobError::Retryable(format!("expiring instants: {e}")))
        })
    }

    /// A dead run changes nothing; the next period runs a new one, and every read of an instant
    /// checks its 24 hours itself.
    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "instants.expire job dead");
            Ok(())
        })
    }
}

impl JobHandler for Archive {
    fn kind(&self) -> &'static str {
        "instants.archive"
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

    /// Repeating a run is safe: it deletes only instants past the archive time.
    fn run<'a>(&'a self, _job: &'a ClaimedJob) -> sn_core::BoxFut<'a, Result<(), JobError>> {
        Box::pin(async move {
            self.social
                .archive_instants()
                .await
                .map_err(|e| JobError::Retryable(format!("deleting archived instants: {e}")))
        })
    }

    fn on_dead<'a>(
        &'a self,
        _conn: &'a mut sqlx::PgConnection,
        job: &'a ClaimedJob,
        last_error: &'a str,
    ) -> sn_core::BoxFut<'a, Result<(), sqlx::Error>> {
        Box::pin(async move {
            tracing::error!(job = %job.id, last_error, "instants.archive job dead");
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{caption_chars, caption_problem};

    #[test]
    fn counts_user_perceived_characters() {
        assert_eq!(caption_chars(""), 0);
        assert_eq!(caption_chars("hello"), 5);
        // A letter with a combining accent is one character.
        assert_eq!(caption_chars("e\u{0301}"), 1);
        // A family emoji joined by zero width joiners is one character.
        assert_eq!(
            caption_chars("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"),
            1
        );
        // A flag is a pair of regional indicators; two flags are two characters.
        assert_eq!(caption_chars("\u{1F1EB}\u{1F1F7}"), 1);
        assert_eq!(caption_chars("\u{1F1EB}\u{1F1F7}\u{1F1E8}\u{1F1ED}"), 2);
        // A thumb with a skin tone and a heart with a variation selector.
        assert_eq!(caption_chars("\u{1F44D}\u{1F3FD}"), 1);
        assert_eq!(caption_chars("\u{2764}\u{FE0F}"), 1);
    }

    #[test]
    fn a_caption_is_at_most_100_characters_and_plain() {
        assert!(caption_problem("").is_ok());
        assert!(caption_problem(&"a".repeat(100)).is_ok());
        assert!(caption_problem(&"a".repeat(101)).is_err());
        // 100 family emoji are 100 characters and 500 code points: they fit the characters, and
        // the most a caption may be in code points keeps a long run of marks out.
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert!(caption_problem(&family.repeat(80)).is_ok());
        assert!(caption_problem(&family.repeat(101)).is_err());
        assert!(caption_problem(&format!("a{}", "\u{0301}".repeat(400))).is_err());
        assert!(caption_problem(&format!("a{}", "\u{0301}".repeat(399))).is_ok());
        for bad in [
            "a\nb",
            "a\tb",
            "a\u{0}b",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{2028}b",
            "\u{FEFF}",
        ] {
            assert!(caption_problem(bad).is_err(), "{bad:?}");
        }
    }
}
