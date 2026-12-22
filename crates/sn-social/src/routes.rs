//! The routes of DESIGN 4.4.3 owned by this crate: posts of every kind, one post, deletion, a
//! user's posts and stories, the avatar, likes, not interested, shares, comments and the counter
//! stream. The home feed is sn-feed's.

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use serde::{Deserialize, Deserializer, Serialize};
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, ErrorCode, Id, Json, PostKind, RateAction, RateKey, RateLimiter};

use crate::comments::{BODY_MAX_CHARS, CommentView, comment_not_found};
use crate::write::{CAPTION_MAX_CHARS, PHOTO_MEDIA_MAX, not_found, parse_kind};
use crate::{PostView, Social};

/// Pages hold 20 entries by default and at most 50 (DESIGN 4.4.1).
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Social: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/posts", post(create))
        .route("/posts/{post_id}", get(one).delete(remove))
        .route("/users/{user_id}/posts", get(user_posts))
        .route("/users/{user_id}/stories", get(user_stories))
        .route("/me/avatar", put(avatar))
        .route("/posts/{post_id}/like", put(like).delete(unlike))
        .route("/posts/{post_id}/not-interested", post(not_interested))
        .route("/posts/{post_id}/share", post(share))
        .route(
            "/posts/{post_id}/comments",
            get(comment_page).post(add_comment),
        )
        .route("/comments/{comment_id}", delete(delete_comment))
        .route("/stream/counters", get(counter_stream))
        .merge(crate::notes::router())
        .merge(crate::instants::routes())
}

/// The body of `POST /posts`. Every field is required and no other is accepted, so ids,
/// author, state, counters, feed id and timestamps can never come from the client.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPost {
    kind: String,
    caption: String,
    media_ids: Vec<Id>,
}

/// A JSON value that must be present, and may be null. It is read as a JSON value first,
/// because serde lets a missing field pass as None for any type read as an option.
struct Nullable<T>(Option<T>);

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Nullable<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Null => Ok(Nullable(None)),
            v => T::deserialize(v)
                .map(|t| Nullable(Some(t)))
                .map_err(serde::de::Error::custom),
        }
    }
}

/// The body of `PUT /me/avatar`: `media_id` is required, an id or null.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AvatarBody {
    media_id: Nullable<Id>,
}

/// The body of an engagement that may come from a feed page: `request_id` is required, the
/// page's 32 hex digit request id or null.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngageBody {
    request_id: Nullable<String>,
}

/// The body of `POST /posts/{post_id}/comments`; both fields are required.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewComment {
    body: String,
    request_id: Nullable<String>,
}

/// A page of comments: Page of DESIGN 4.4.1.
#[derive(Serialize)]
struct CommentPage {
    items: Vec<CommentView>,
    next_cursor: Option<String>,
}

/// The 16 bytes of a request id written as 32 hex digits, either case; 422 otherwise.
fn parse_request_id(text: Option<&str>) -> Result<Option<[u8; 16]>, ApiError> {
    let Some(text) = text else {
        return Ok(None);
    };
    let bad = || validation("request_id must be 32 hex digits or null");
    // Checked digit by digit: `from_str_radix` alone would take a sign, as in "+f".
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let value = u128::from_str_radix(text, 16).map_err(|_| bad())?;
    Ok(Some(value.to_be_bytes()))
}

/// The post id of an engagement path; one that is not an id answers 404 like a missing post.
fn post_id(text: &str) -> Result<Id, ApiError> {
    text.parse().map_err(|_| not_found())
}

/// The page of `GET /users/{user_id}/posts`: Page of DESIGN 4.4.1, and on the author's own
/// first page their waiting and failed posts, newest first, at most `UNPUBLISHED_MAX`. The
/// field is left out when empty, so an author with none gets the shape anyone else gets.
#[derive(Serialize)]
struct ProfilePage {
    items: Vec<PostView>,
    next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unpublished: Vec<PostView>,
}

pub(crate) fn bad_request(message: &str) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, message)
}

pub(crate) fn validation(message: &str) -> ApiError {
    ApiError::new(ErrorCode::ValidationFailed, message)
}

pub(crate) fn db(context: &'static str) -> impl FnOnce(sqlx::Error) -> ApiError {
    move |e| sn_db::map_err(context, e)
}

/// The query parameters of a request, decoded.
pub(crate) fn query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

pub(crate) fn query_value(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// The page size and the feed id to continue below, from `?cursor=..&limit=..`. A cursor is the
/// decimal feed id of the last post of the previous page; anything else is 400, as is a limit
/// that is not a whole number.
pub(crate) fn page_query(pairs: &[(String, String)]) -> Result<(u32, Option<Id>), ApiError> {
    let limit = query_value(pairs, "limit")
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| bad_request("limit must be a whole number"))
        })
        .transpose()?;
    let cursor = query_value(pairs, "cursor")
        .map(|v| {
            v.parse::<Id>()
                .map_err(|_| bad_request("the cursor is not one this server handed out"))
        })
        .transpose()?;
    Ok((
        sn_core::clamp_limit(limit, DEFAULT_LIMIT, MAX_LIMIT),
        cursor,
    ))
}

pub(crate) fn check_rate(
    social: &Social,
    limiter: &RateLimiter,
    action: RateAction,
    user: &CurrentUser,
) -> Result<(), ApiError> {
    limiter
        .check(action, &RateKey::User(user.user_id))
        .map_err(|e| {
            social.count_limited(action);
            e.with_extra(serde_json::json!({"limit": "rate"}))
        })
}

/// `POST /posts`: 201 PostView, published when every medium is ready and processing otherwise.
async fn create(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Json(body): Json<NewPost>,
) -> Result<(StatusCode, Json<PostView>), ApiError> {
    let kind = parse_kind(&body.kind)
        .ok_or_else(|| validation("kind must be photo, video, reel or story"))?;
    if body.caption.chars().count() > CAPTION_MAX_CHARS {
        return Err(validation("a caption is at most 2,200 characters"));
    }
    if body.caption.contains('\0') {
        return Err(validation("a caption cannot hold U+0000"));
    }
    let most = if kind == PostKind::Photo {
        PHOTO_MEDIA_MAX
    } else {
        1
    };
    if body.media_ids.is_empty() || body.media_ids.len() > most {
        return Err(validation(
            "a photo takes 1 to 10 media, a video, reel or story exactly 1",
        ));
    }
    let mut distinct = body.media_ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() != body.media_ids.len() {
        return Err(validation("a medium appears twice"));
    }
    check_rate(&social, &limiter, RateAction::Post, &user)?;
    let view = social
        .create_post(&user, kind, body.caption, body.media_ids)
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /posts/{post_id}`: the post when the viewer may see it, 404 otherwise.
async fn one(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
) -> Result<Json<PostView>, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let post: Id = post.parse().map_err(|_| not_found())?;
    social.one_post(&user, post).await.map(Json)
}

/// `DELETE /posts/{post_id}`: 204 for the author; 403 for another viewer who can see the post,
/// 404 for one who cannot.
async fn remove(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::PostDelete, &user)?;
    let post: Id = post.parse().map_err(|_| not_found())?;
    social.delete_post(&user, post).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether viewer $1 may see the post grid and the story list of user $2 (THREAT-MODEL
/// section 6, row 2).
const GRID_VISIBLE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 \
     AND u.state = 0 AND (u.id = $1 OR ((NOT u.is_private OR EXISTS (SELECT 1 FROM follows vf \
       WHERE vf.follower_id = $1 AND vf.followee_id = u.id)) \
       AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 AND vb.blocked_id = u.id) \
       AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = u.id AND vb.blocked_id = $1))))";

/// `GET /users/{user_id}/posts?kind=grid|reels&cursor&limit`: the user's published posts,
/// newest first (grid: photos and videos; reels: reels), or 404 when the viewer may not see
/// them. The author's own first page also carries `unpublished`.
async fn user_posts(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(owner): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<ProfilePage>, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let pairs = query_pairs(query.as_deref());
    let kinds: &[PostKind] = match query_value(&pairs, "kind").as_deref() {
        None | Some("grid") => &[PostKind::Photo, PostKind::Video],
        Some("reels") => &[PostKind::Reel],
        Some(_) => return Err(validation("kind must be grid or reels")),
    };
    let (limit, cursor) = page_query(&pairs)?;
    let owner = check_grid(&social, &user, &owner).await?;
    let metas = social
        .author_posts(owner, kinds, cursor, i64::from(limit) + 1)
        .await
        .map_err(db("listing a user's posts"))?;
    let (ids, next_cursor) = split(metas, limit);
    let items = social.hydrate(Some(&user), &ids).await?;
    let unpublished = if owner == user.user_id && cursor.is_none() {
        social.own_unpublished(&user).await?
    } else {
        Vec::new()
    };
    Ok(Json(ProfilePage {
        items,
        next_cursor,
        unpublished,
    }))
}

/// 404 for a user whose posts and stories `viewer` may not see, as for a missing one.
async fn check_grid(social: &Social, viewer: &CurrentUser, owner: &str) -> Result<Id, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "no such user");
    let owner: Id = owner.parse().map_err(|_| missing())?;
    let visible: bool = sqlx::query_scalar(GRID_VISIBLE_SQL)
        .bind(viewer.user_id.as_i64())
        .bind(owner.as_i64())
        .fetch_one(social.pool())
        .await
        .map_err(db("checking a profile's visibility"))?;
    if visible { Ok(owner) } else { Err(missing()) }
}

/// `GET /users/{user_id}/stories`: the user's published, unexpired stories, oldest first, or 404
/// when the viewer may not see them.
async fn user_stories(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(owner): Path<String>,
) -> Result<Json<Vec<PostView>>, ApiError> {
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let owner = check_grid(&social, &user, &owner).await?;
    let ids = social
        .story_ids(owner)
        .await
        .map_err(db("listing a user's stories"))?;
    social.hydrate(Some(&user), &ids).await.map(Json)
}

/// The ids of the first `limit` posts and, when there were more, the cursor after the last.
fn split(mut metas: Vec<crate::PostMeta>, limit: u32) -> (Vec<Id>, Option<String>) {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = metas.len() > limit;
    metas.truncate(limit);
    let next = more
        .then(|| metas.last().map(|m| m.feed_id.to_string()))
        .flatten();
    (metas.iter().map(|m| m.post_id).collect(), next)
}

/// `PUT /posts/{post_id}/like`: 204, also when the viewer liked the post already.
async fn like(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
    Json(body): Json<EngageBody>,
) -> Result<StatusCode, ApiError> {
    let request_id = parse_request_id(body.request_id.0.as_deref())?;
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    social.like(&user, post_id(&post)?, request_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /posts/{post_id}/like`: 204, also when the viewer had not liked the post.
async fn unlike(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    social.unlike(&user, post_id(&post)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /posts/{post_id}/not-interested`: 204, also when the post was marked already.
async fn not_interested(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
    Json(body): Json<EngageBody>,
) -> Result<StatusCode, ApiError> {
    let request_id = parse_request_id(body.request_id.0.as_deref())?;
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    social
        .mark_not_interested(&user, post_id(&post)?, request_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /posts/{post_id}/share`: 204; the client calls it once per use of its share button.
async fn share(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
    Json(body): Json<EngageBody>,
) -> Result<StatusCode, ApiError> {
    let request_id = parse_request_id(body.request_id.0.as_deref())?;
    check_rate(&social, &limiter, RateAction::Like, &user)?;
    social.share(&user, post_id(&post)?, request_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /posts/{post_id}/comments?cursor&limit`: the visible comments, oldest first. The cursor
/// is the decimal id of the last comment of the previous page.
async fn comment_page(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<CommentPage>, ApiError> {
    let (limit, cursor) = page_query(&query_pairs(query.as_deref()))?;
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    let (items, more) = social
        .comment_page(&user, post_id(&post)?, cursor, limit)
        .await?;
    let next_cursor = more
        .then(|| items.last().map(|c| c.id.to_string()))
        .flatten();
    Ok(Json(CommentPage { items, next_cursor }))
}

/// `POST /posts/{post_id}/comments`: 201 CommentView. The body holds 1 to 2,200 characters,
/// not only white space, and no U+0000.
async fn add_comment(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(post): Path<String>,
    Json(body): Json<NewComment>,
) -> Result<(StatusCode, Json<CommentView>), ApiError> {
    if body.body.trim().is_empty() {
        return Err(validation("a comment cannot be empty"));
    }
    if body.body.chars().count() > BODY_MAX_CHARS {
        return Err(validation("a comment is at most 2,200 characters"));
    }
    if body.body.contains(char::MIN) {
        return Err(validation("a comment cannot hold U+0000"));
    }
    let request_id = parse_request_id(body.request_id.0.as_deref())?;
    check_rate(&social, &limiter, RateAction::Comment, &user)?;
    let view = social
        .add_comment(&user, post_id(&post)?, body.body, request_id)
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `DELETE /comments/{comment_id}`: 204 for the comment's author or the post's author.
async fn delete_comment(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(comment): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&social, &limiter, RateAction::PostDelete, &user)?;
    let comment: Id = comment.parse().map_err(|_| comment_not_found())?;
    social.delete_comment(&user, comment).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /stream/counters?post_ids={id,id,...}`: 200 `text/event-stream` (DESIGN 4.5.2).
async fn counter_stream(
    State(social): State<Social>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<axum::response::Response, ApiError> {
    let ids = crate::stream::parse_ids(
        query_value(&query_pairs(query.as_deref()), "post_ids").as_deref(),
    )?;
    check_rate(&social, &limiter, RateAction::GraphRead, &user)?;
    social.counter_stream(&user, &ids).await
}

/// `PUT /me/avatar`: 200 UserBrief.
async fn avatar(
    State(social): State<Social>,
    user: CurrentUser,
    Json(body): Json<AvatarBody>,
) -> Result<Json<UserBrief>, ApiError> {
    social.set_avatar(&user, body.media_id.0).await.map(Json)
}

impl Social {
    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        &self.inner.pool
    }

    pub(crate) fn count_limited(&self, action: RateAction) {
        match action {
            RateAction::Feed => self.inner.limited_feed.inc(),
            RateAction::GraphRead => self.inner.limited_read.inc(),
            RateAction::PostDelete => self.inner.limited_delete.inc(),
            RateAction::Like => self.inner.limited_like.inc(),
            RateAction::Comment => self.inner.limited_comment.inc(),
            RateAction::Note => self.inner.limited_note.inc(),
            _ => self.inner.limited_post.inc(),
        }
    }
}
