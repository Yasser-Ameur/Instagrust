//! `GET /feed/home`, `GET /feed/reels` and `GET /stories/tray` (DESIGN 4.4.3). Each checks its
//! query first (400 for a limit or cursor that cannot be read, 422 for an unknown mode), then
//! the `feed` rate rule of the user (429), then serves.

use axum::Router;
use axum::extract::{FromRef, RawQuery, State};
use axum::routing::get;
use sn_accounts::CurrentUser;
use sn_core::{ApiError, ErrorCode, FeedMode, Json, RateAction, RateKey, RateLimiter, Surface};

use crate::{Feed, FeedPage, StoryTrayEntry};

const HOME_LIMIT: u32 = 20;
const REELS_LIMIT: u32 = 10;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Feed: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/feed/home", get(home))
        .route("/feed/reels", get(reels))
        .route("/stories/tray", get(tray))
}

struct Query {
    mode: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

fn parse(query: Option<&str>) -> Result<Query, ApiError> {
    let mut q = Query {
        mode: None,
        cursor: None,
        limit: None,
    };
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match k.as_ref() {
            "mode" if q.mode.is_none() => q.mode = Some(v.into_owned()),
            "cursor" if q.cursor.is_none() => q.cursor = Some(v.into_owned()),
            "limit" if q.limit.is_none() => {
                q.limit = Some(v.parse().map_err(|_| {
                    ApiError::new(ErrorCode::BadRequest, "limit must be a whole number")
                })?);
            }
            _ => {}
        }
    }
    Ok(q)
}

fn mode_of(text: Option<&str>, surface: Surface) -> Result<Option<FeedMode>, ApiError> {
    let invalid = |m: &str| ApiError::new(ErrorCode::ValidationFailed, m);
    match (surface, text) {
        (_, None) => Ok(None),
        (_, Some("ranked")) => Ok(Some(FeedMode::Ranked)),
        (Surface::Reels, Some("popular")) => Ok(Some(FeedMode::Popular)),
        (Surface::Reels, Some(_)) => Err(invalid("mode must be ranked or popular")),
        (_, Some("chronological")) => Ok(Some(FeedMode::Chronological)),
        (_, Some(_)) => Err(invalid("mode must be ranked or chronological")),
    }
}

fn check_rate(feed: &Feed, limiter: &RateLimiter, user: &CurrentUser) -> Result<(), ApiError> {
    limiter
        .check(RateAction::Feed, &RateKey::User(user.user_id))
        .map_err(|e| {
            feed.count_limited();
            e.with_extra(serde_json::json!({"limit": "rate"}))
        })
}

async fn page(
    feed: &Feed,
    limiter: &RateLimiter,
    user: &CurrentUser,
    query: Option<&str>,
    surface: Surface,
) -> Result<FeedPage, ApiError> {
    let q = parse(query)?;
    let mode = mode_of(q.mode.as_deref(), surface)?;
    check_rate(feed, limiter, user)?;
    let mode = match mode {
        Some(m) => m,
        None => feed.default_mode(user, surface).await?,
    };
    match surface {
        Surface::Reels => {
            feed.reels(
                user,
                mode,
                q.cursor.as_deref(),
                q.limit.unwrap_or(REELS_LIMIT),
            )
            .await
        }
        _ => {
            feed.home(
                user,
                mode,
                q.cursor.as_deref(),
                q.limit.unwrap_or(HOME_LIMIT),
            )
            .await
        }
    }
}

async fn home(
    State(feed): State<Feed>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<FeedPage>, ApiError> {
    page(&feed, &limiter, &user, query.as_deref(), Surface::Home)
        .await
        .map(Json)
}

async fn reels(
    State(feed): State<Feed>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<FeedPage>, ApiError> {
    page(&feed, &limiter, &user, query.as_deref(), Surface::Reels)
        .await
        .map(Json)
}

async fn tray(
    State(feed): State<Feed>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
) -> Result<Json<Vec<StoryTrayEntry>>, ApiError> {
    check_rate(&feed, &limiter, &user)?;
    feed.story_tray(&user).await.map(Json)
}
