//! The routes of DESIGN 4.4.3 owned by this crate: profiles by username, follower and followee
//! lists, follow and unfollow, user search, popular user suggestions and the notification inbox.
//! Blocks, mutes, follow requests, follower removal and the unread count are in `privacy`.

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{
    ApiError, EngagementKind, ErrorCode, Id, Json, Page, RateAction, RateKey, RateLimiter,
    SocialEvent, Timestamp,
};

use crate::{
    Graph, NewNotification, NotificationKind, POPULAR_SHOWN, shown_to_viewer, visible_to_viewer,
};

/// Pages hold 20 entries by default and at most 50 (DESIGN 4.4.1).
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;
/// Search answers at most 20 users; a query is 1 to 30 characters (DESIGN 4.4.3).
const SEARCH_RESULTS: u32 = 20;
const QUERY_MAX_CHARS: usize = 30;
const USERNAME_MIN: usize = 3;
const USERNAME_MAX: usize = 30;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Graph: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/users/by-username/{username}", get(profile))
        .route("/users/{user_id}/followers", get(followers))
        .route("/users/{user_id}/following", get(following))
        .route("/users/{user_id}/follow", put(follow).delete(unfollow))
        .route("/search/users", get(search))
        .route("/suggestions/popular-users", get(popular_users))
        .route("/notifications", get(notifications))
        .route("/notifications/read", post(mark_read))
        .merge(crate::privacy::routes())
}

/// The one answer for a user the caller may not see, whatever the reason: unknown, suspended,
/// pending deletion, hidden by a block, or private where the rule hides it.
pub(crate) fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no such user")
}

pub(crate) fn bad_cursor() -> ApiError {
    ApiError::new(
        ErrorCode::BadRequest,
        "the cursor is not one this server handed out",
    )
}

pub(crate) fn db(context: &str) -> impl FnOnce(sqlx::Error) -> ApiError + '_ {
    move |e| sn_db::map_err(context, e)
}

pub(crate) fn rfc3339(t: Timestamp) -> Option<String> {
    t.format(&time::format_description::well_known::Rfc3339)
        .ok()
}

fn parse_avatar(text: Option<&str>) -> Option<sn_core::ImageRef> {
    text.and_then(|t| serde_json::from_str(t).ok())
}

/// 3 to 30 characters of A-Z, a-z, 0-9, `_` and `.`, the check of `users.username`.
fn valid_username(name: &str) -> bool {
    (USERNAME_MIN..=USERNAME_MAX).contains(&name.len()) && name.bytes().all(username_byte)
}

fn username_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

pub(crate) fn check_rate(
    graph: &Graph,
    limiter: &RateLimiter,
    action: RateAction,
    user: &CurrentUser,
) -> Result<(), ApiError> {
    limiter
        .check(action, &RateKey::User(user.user_id))
        .inspect_err(|_| graph.count_limited(action))
}

/// The query parameters of a list route, decoded.
pub(crate) fn query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The page size and the id to continue after, from `?cursor=..&limit=..`. A cursor is the
/// decimal id of the last entry of the previous page; anything else is 400, as is a limit that
/// is not a whole number.
pub(crate) fn page_query(query: Option<&str>) -> Result<(u32, Option<i64>), ApiError> {
    let mut limit = None;
    let mut cursor = None;
    for (key, value) in query_pairs(query) {
        match key.as_str() {
            "limit" => {
                limit = Some(value.parse::<u32>().map_err(|_| {
                    ApiError::new(ErrorCode::BadRequest, "limit must be a whole number")
                })?);
            }
            "cursor" => {
                let id: Id = value.parse().map_err(|_| bad_cursor())?;
                cursor = Some(id.as_i64());
            }
            _ => {}
        }
    }
    Ok((
        sn_core::clamp_limit(limit, DEFAULT_LIMIT, MAX_LIMIT),
        cursor,
    ))
}

/// Keeps the first `limit` rows and the cursor of the next page when there were more.
pub(crate) fn split_page<T>(
    mut rows: Vec<T>,
    limit: u32,
    key: impl Fn(&T) -> i64,
) -> (Vec<T>, Option<String>) {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more
        .then(|| rows.last().map(|r| key(r).to_string()))
        .flatten();
    (rows, next)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadBody {
    up_to_id: Id,
}

// Response shapes of DESIGN 4.4.2.

#[derive(Serialize)]
struct RelationshipView {
    following: &'static str,
    followed_by: bool,
    muting: bool,
}

#[derive(Serialize)]
struct Profile {
    user: UserBrief,
    bio: String,
    post_count: i64,
    follower_count: i64,
    following_count: i64,
    relationship: Option<RelationshipView>,
    can_view_posts: bool,
}

#[derive(Serialize)]
struct FollowState {
    following: &'static str,
}

#[derive(Serialize)]
struct NotificationView {
    id: Id,
    kind: &'static str,
    actor: Option<UserBrief>,
    post_id: Option<Id>,
    comment_id: Option<Id>,
    statement_id: Option<Id>,
    report_id: Option<Id>,
    created_at: Option<String>,
    read: bool,
}

// Statements. $1 is the viewer in every statement that uses the visibility macros.

/// The profile of user $2 by name, for viewer $1; no row when it is missing or hidden. The
/// counts are the stored counters, which include followers and followees who are suspended or
/// pending deletion although the lists leave them out.
const PROFILE_SQL: &str = concat!(
    "SELECT u.id, u.username, u.display_name, u.avatar::text, u.is_private, u.bio, \
       coalesce(c.post_count, 0), coalesce(c.follower_count, 0), coalesce(c.following_count, 0), \
       EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = u.id), \
       EXISTS (SELECT 1 FROM follows WHERE follower_id = u.id AND followee_id = $1), \
       EXISTS (SELECT 1 FROM follow_requests WHERE requester_id = $1 AND target_id = u.id), \
       EXISTS (SELECT 1 FROM mutes WHERE muter_id = $1 AND muted_id = u.id) \
     FROM users u LEFT JOIN user_counters c ON c.user_id = u.id \
     WHERE u.username_lower = lower($2) AND ",
    shown_to_viewer!("u")
);

/// Whether viewer $1 may read the lists of user $2.
const LISTS_VISIBLE_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 AND ",
    visible_to_viewer!("u"),
    ")"
);

/// Followers of $2 after id $3 in id order, through `follows_followee`, without users hidden
/// from viewer $1. The LIMIT is appended as an integer literal. The bound is repeated on `u.id`
/// because the planner does not carry it across the join, and without it a merge join can read
/// the users primary key from its start for a deep page.
const FOLLOWERS_PAGE_SQL: &str = concat!(
    "SELECT f.follower_id FROM follows f JOIN users u ON u.id = f.follower_id \
     WHERE f.followee_id = $2 AND f.follower_id > $3 AND u.id > $3 AND ",
    shown_to_viewer!("u"),
    " ORDER BY f.follower_id LIMIT "
);

/// Followees of $2 after id $3 in id order, through the primary key of `follows`.
const FOLLOWING_PAGE_SQL: &str = concat!(
    "SELECT f.followee_id FROM follows f JOIN users u ON u.id = f.followee_id \
     WHERE f.follower_id = $2 AND f.followee_id > $3 AND u.id > $3 AND ",
    shown_to_viewer!("u"),
    " ORDER BY f.followee_id LIMIT "
);

/// Users whose lowercase name lies in [$2, $3), the range of one prefix, read in the order of
/// the `text_pattern_ops` index `users_username_lower`, so the scan stops after 20 shown users
/// whatever the prefix length. A range rather than LIKE keeps an index plan for a generic plan,
/// where the pattern is not known when the plan is made. A mute does not remove anyone here.
const SEARCH_SQL: &str = concat!(
    "SELECT u.id FROM users u WHERE u.username_lower ~>=~ $2 AND u.username_lower ~<~ $3 AND ",
    shown_to_viewer!("u"),
    " ORDER BY u.username_lower USING ~<~ LIMIT 20"
);

/// The candidates $2, in their order, that are still public and shown to viewer $1, without the
/// viewer and the users the viewer follows or has asked to follow.
const POPULAR_SHOWN_SQL: &str = concat!(
    "SELECT u.id FROM unnest($2::bigint[]) WITH ORDINALITY AS c(id, ord) \
     JOIN users u ON u.id = c.id WHERE NOT u.is_private AND u.id <> $1 \
     AND NOT EXISTS (SELECT 1 FROM follows pf WHERE pf.follower_id = $1 AND pf.followee_id = u.id) \
     AND NOT EXISTS (SELECT 1 FROM follow_requests pr WHERE pr.requester_id = $1 \
       AND pr.target_id = u.id) AND ",
    shown_to_viewer!("u"),
    " ORDER BY c.ord LIMIT 5"
);

/// Notifications of user $1 before id $2, newest first, through `notifications_user`, without
/// those whose actor is missing, suspended, pending deletion or behind a block either way.
const NOTIFICATIONS_PAGE_SQL: &str = concat!(
    "SELECT n.id, n.kind, n.actor_id, n.post_id, n.comment_id, n.statement_id, n.report_id, \
       n.created_at, n.read FROM notifications n \
     WHERE n.user_id = $1 AND n.id < $2 AND (n.actor_id IS NULL OR EXISTS ( \
       SELECT 1 FROM users u WHERE u.id = n.actor_id AND ",
    shown_to_viewer!("u"),
    ")) ORDER BY n.id DESC LIMIT "
);

/// Marks user $1's notifications up to id $2 read, locking them in ascending id order first,
/// the order of every writer of several notifications (a block, the purge, the prune, sn-social's
/// deletes), so two of them wait for each other instead of each holding a row the other needs.
const MARK_READ_SQL: &str = "UPDATE notifications SET read = true WHERE id = ANY(ARRAY( \
     SELECT id FROM notifications WHERE user_id = $1 AND id <= $2 AND NOT read \
     ORDER BY id FOR UPDATE))";

/// Share locks on the rows of users $1 (an array), taken in ascending id order, the order every
/// writer of `follows` locks users rows in. A block locks both rows `FOR UPDATE` in the same
/// order before it deletes follows, so a follow and a block of one pair run one after the
/// other: a follow that locked first commits before the block deletes it, and a follow that
/// waited sees the block in its next statement. Each row comes with whether its user is active:
/// the actor's state is read under the lock, after any wait for it, so a request that passed the
/// session layer before a deletion request or a suspension committed writes nothing.
pub(crate) const LOCK_USERS_SQL: &str =
    "SELECT id, state = 0 FROM users WHERE id = ANY($1) ORDER BY id FOR SHARE";

/// An active target that no block separates from follower $1: its dense id, whether it is
/// private, whether the follow exists already and whether a request of it waits.
const FOLLOW_TARGET_SQL: &str = concat!(
    "SELECT u.dense_id, u.is_private, \
       EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = u.id), \
       EXISTS (SELECT 1 FROM follow_requests WHERE requester_id = $1 AND target_id = u.id) \
     FROM users u WHERE u.id = $2 AND ",
    shown_to_viewer!("u")
);

/// The most followees a user may have, counted with their pending outgoing requests, and the
/// most pending outgoing requests (DESIGN 4.12). Counting requests with the followees keeps an
/// approval, which turns a request into a follow, from ever passing the first cap.
pub(crate) const MAX_FOLLOWEES: i64 = 7_500;
const MAX_PENDING_REQUESTS: i64 = 1_000;

/// Serialises the new follows, requests and approvals of one follower ($1, the id folded to 31
/// bits), so that two at once cannot both pass the caps. Class 7008 (7001 to 7006 are taken
/// elsewhere). It is taken after the users rows, before any row of `follow_requests` or
/// `follows`.
///
/// Why the cap holds: the sum of a user's followees and pending requests rises only in a follow
/// that counts it under this lock, after the lock, in a statement that sees every commit of an
/// earlier holder. An approval adds a follow only in the transaction whose delete removed the
/// request, so the sum does not move; withdrawals, denials, unfollows, blocks and the purge only
/// lower it.
pub(crate) const FOLLOW_CAP_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(7008, $1)";

/// The follower's followees and pending outgoing requests, each counted to the first cap.
const FOLLOW_CAP_SQL: &str = "SELECT \
     (SELECT count(*) FROM (SELECT 1 FROM follows WHERE follower_id = $1 LIMIT 7500) f), \
     (SELECT count(*) FROM (SELECT 1 FROM follow_requests WHERE requester_id = $1 LIMIT 7500) r)";

const INSERT_REQUEST_SQL: &str = "INSERT INTO follow_requests (requester_id, target_id) \
     VALUES ($1, $2) ON CONFLICT DO NOTHING";

pub(crate) const DELETE_REQUEST_SQL: &str =
    "DELETE FROM follow_requests WHERE requester_id = $1 AND target_id = $2";

/// Whether $1 follows $2, read under the follower's lock 7008.
const FOLLOWS_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM follows WHERE follower_id = $1 AND followee_id = $2)";

pub(crate) const INSERT_FOLLOW_SQL: &str =
    "INSERT INTO follows (follower_id, followee_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";

/// Deletes the follow of $1 to $2 and answers the dense ids of the follower and the followee.
pub(crate) const DELETE_FOLLOW_SQL: &str = "DELETE FROM follows WHERE follower_id = $1 AND followee_id = $2 \
     RETURNING (SELECT dense_id FROM users WHERE id = $1), (SELECT dense_id FROM users WHERE id = $2)";

/// Adds $2 to one user's follower count and $3 to their following count, creating the row on
/// first use; a count never goes below zero.
pub(crate) const COUNTERS_SQL: &str = "INSERT INTO user_counters (user_id, follower_count, following_count) \
     VALUES ($1, GREATEST($2, 0), GREATEST($3, 0)) ON CONFLICT (user_id) DO UPDATE SET \
     follower_count = GREATEST(user_counters.follower_count + $2, 0), \
     following_count = GREATEST(user_counters.following_count + $3, 0)";

/// The statements of the hot paths, for the plan tests.
#[cfg(test)]
pub(crate) fn hot_statements() -> Vec<(&'static str, String)> {
    vec![
        ("profile", PROFILE_SQL.to_owned()),
        ("lists_visible", LISTS_VISIBLE_SQL.to_owned()),
        ("followers_page", format!("{FOLLOWERS_PAGE_SQL}21")),
        ("following_page", format!("{FOLLOWING_PAGE_SQL}21")),
        ("search", SEARCH_SQL.to_owned()),
        ("notifications_page", format!("{NOTIFICATIONS_PAGE_SQL}21")),
        ("mark_read", MARK_READ_SQL.to_owned()),
        ("lock_users", LOCK_USERS_SQL.to_owned()),
        ("follow_target", FOLLOW_TARGET_SQL.to_owned()),
        ("delete_follow", DELETE_FOLLOW_SQL.to_owned()),
        ("popular_shown", POPULAR_SHOWN_SQL.to_owned()),
    ]
}

/// What a follow did.
enum Followed {
    /// The target is missing, suspended, pending deletion or hidden.
    NotFound,
    /// The follow already existed; nothing was written.
    Already,
    /// A request of the private target already waited; nothing was written.
    AlreadyRequested,
    /// A new request of a private target; `follows` is unchanged.
    Requested,
    /// A cap of DESIGN 4.12 refused it, named as the error's `limit`; nothing was written.
    Limit(&'static str),
    /// A new follow; the followee's dense id.
    New(u32),
}

/// A user id folded to the 31 bits of an advisory lock's second key. Two users sharing a key
/// only wait for each other.
pub(crate) fn fold31(id: Id) -> i32 {
    i32::try_from(id.as_i64().rem_euclid(1 << 31)).unwrap_or(0)
}

/// Takes the share locks of `LOCK_USERS_SQL` on both users and says whether `actor`, the one who
/// writes, exists and is active. A writer that adds a row refuses when it is not.
pub(crate) async fn lock_users(
    conn: &mut sqlx::PgConnection,
    actor: Id,
    other: Id,
) -> Result<bool, sqlx::Error> {
    let rows: Vec<(i64, bool)> = sqlx::query_as(LOCK_USERS_SQL)
        .bind(vec![actor.as_i64(), other.as_i64()])
        .fetch_all(conn)
        .await?;
    Ok(rows
        .iter()
        .any(|(id, active)| *id == actor.as_i64() && *active))
}

/// Adds to the follower count of `followee` and the following count of `follower`, locking the
/// two counter rows in ascending user id order, the order every writer uses.
pub(crate) async fn adjust_follow_counts(
    conn: &mut sqlx::PgConnection,
    follower: Id,
    followee: Id,
    delta: i64,
) -> Result<(), sqlx::Error> {
    let mut rows = [(follower, 0, delta), (followee, delta, 0)];
    rows.sort_by_key(|(id, _, _)| *id);
    for (id, followers, following) in rows {
        sqlx::query(COUNTERS_SQL)
            .bind(id.as_i64())
            .bind(followers)
            .bind(following)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

impl Graph {
    /// The statements of a follow, in lock order: both users rows (share, ascending ids), the
    /// follower's cap lock, the follow or request row, the notification, then the two counter
    /// rows (ascending ids), which are held only for their two statements and the commit. A
    /// private target not followed yet gets a request instead of a follow. The cache is not
    /// touched here.
    async fn follow_in(
        &self,
        conn: &mut sqlx::PgConnection,
        follower: &CurrentUser,
        target: Id,
    ) -> Result<Followed, sqlx::Error> {
        let active = lock_users(conn, follower.user_id, target).await?;
        self.seam("locked").await;
        if !active {
            return Ok(Followed::NotFound);
        }
        let row: Option<(i32, bool, bool, bool)> = sqlx::query_as(FOLLOW_TARGET_SQL)
            .bind(follower.user_id.as_i64())
            .bind(target.as_i64())
            .fetch_optional(&mut *conn)
            .await?;
        self.seam("target").await;
        let Some((dense, is_private, already, asked)) = row else {
            return Ok(Followed::NotFound);
        };
        if already {
            return Ok(Followed::Already);
        }
        if is_private && asked {
            return Ok(Followed::AlreadyRequested);
        }
        sqlx::query(FOLLOW_CAP_LOCK_SQL)
            .bind(fold31(follower.user_id))
            .execute(&mut *conn)
            .await?;
        // An approval that committed after the first read and before this lock made the follow:
        // read again under the lock, so a request never lands beside a follow.
        let following: bool = sqlx::query_scalar(FOLLOWS_SQL)
            .bind(follower.user_id.as_i64())
            .bind(target.as_i64())
            .fetch_one(&mut *conn)
            .await?;
        if following {
            return Ok(Followed::Already);
        }
        // A request made while the target was private becomes this follow: consumed here, it
        // leaves the sum of followees and requests where it was, so the caps do not apply.
        let converted = !is_private
            && asked
            && sqlx::query(DELETE_REQUEST_SQL)
                .bind(follower.user_id.as_i64())
                .bind(target.as_i64())
                .execute(&mut *conn)
                .await?
                .rows_affected()
                == 1;
        if !converted {
            let (followees, requests): (i64, i64) = sqlx::query_as(FOLLOW_CAP_SQL)
                .bind(follower.user_id.as_i64())
                .fetch_one(&mut *conn)
                .await?;
            if is_private && requests >= MAX_PENDING_REQUESTS {
                return Ok(Followed::Limit("follow_requests"));
            }
            if followees + requests >= MAX_FOLLOWEES {
                return Ok(Followed::Limit("followees"));
            }
        }
        if is_private {
            let inserted = sqlx::query(INSERT_REQUEST_SQL)
                .bind(follower.user_id.as_i64())
                .bind(target.as_i64())
                .execute(&mut *conn)
                .await?
                .rows_affected();
            if inserted == 0 {
                return Ok(Followed::AlreadyRequested);
            }
            self.notify(
                conn,
                NewNotification {
                    user_id: target,
                    kind: NotificationKind::FollowRequest,
                    actor_id: Some(follower.user_id),
                    post_id: None,
                    comment_id: None,
                    statement_id: None,
                    report_id: None,
                },
            )
            .await?;
            return Ok(Followed::Requested);
        }
        let Ok(dense) = u32::try_from(dense) else {
            return Ok(Followed::NotFound);
        };
        let inserted = sqlx::query(INSERT_FOLLOW_SQL)
            .bind(follower.user_id.as_i64())
            .bind(target.as_i64())
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if inserted == 0 {
            return Ok(Followed::Already);
        }
        self.seam("written").await;
        self.notify(
            conn,
            NewNotification {
                user_id: target,
                kind: NotificationKind::Follow,
                actor_id: Some(follower.user_id),
                post_id: None,
                comment_id: None,
                statement_id: None,
                report_id: None,
            },
        )
        .await?;
        self.seam("notified").await;
        adjust_follow_counts(conn, follower.user_id, target, 1).await?;
        self.seam("counted").await;
        Ok(Followed::New(dense))
    }

    /// Runs `follow_in_task` in a task of its own and awaits it, so a dropped request does not
    /// cancel a write that began; a panic in it answers 500.
    async fn follow(&self, user: &CurrentUser, target: Id) -> Result<&'static str, ApiError> {
        let (graph, user) = (self.clone(), user.clone());
        finish_write(
            "following a user",
            tokio::spawn(async move { graph.follow_in_task(&user, target).await }),
        )
        .await
    }

    /// Follows a public target, asks to follow a private one, or answers the state as it is for
    /// a target already followed or asked, in one transaction that ends in an explicit commit or
    /// rollback on every path. The followers cache guard is held from before the transaction
    /// until the cache action right after the commit call returned, with no await between them.
    /// The events go out after the commit has returned the connection.
    async fn follow_in_task(
        &self,
        user: &CurrentUser,
        target: Id,
    ) -> Result<&'static str, ApiError> {
        let write = self.write_followers(target);
        let mut tx = self.pool().begin().await.map_err(db("starting a follow"))?;
        self.seam("begun").await;
        let outcome = self.follow_in(&mut tx, user, target).await;
        let followee_dense = match outcome {
            Ok(Followed::New(dense)) => {
                self.seam("committing").await;
                if let Err(e) = self.commit(tx).await {
                    write.lost();
                    return Err(sn_db::map_err("committing a follow", e));
                }
                write.committed(user.dense_id, true);
                dense
            }
            Ok(Followed::Requested) => {
                // A request writes nothing to `follows`.
                write.unchanged();
                tx.commit()
                    .await
                    .map_err(db("committing a follow request"))?;
                return Ok("requested");
            }
            Ok(Followed::Already) => {
                write.unchanged();
                tx.rollback().await.map_err(db("ending a follow"))?;
                return Ok("following");
            }
            Ok(Followed::AlreadyRequested) => {
                write.unchanged();
                tx.rollback().await.map_err(db("ending a follow"))?;
                return Ok("requested");
            }
            Ok(Followed::Limit(limit)) => {
                write.unchanged();
                tx.rollback().await.map_err(db("ending a follow"))?;
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "the limit of followees or follow requests is reached",
                )
                .with_extra(serde_json::json!({ "limit": limit })));
            }
            Ok(Followed::NotFound) => {
                write.unchanged();
                tx.rollback().await.map_err(db("ending a follow"))?;
                return Err(not_found());
            }
            Err(e) => {
                // The error is the answer; a failed rollback closes the connection anyway.
                let _ = tx.rollback().await;
                return Err(sn_db::map_err("following a user", e));
            }
        };
        self.bus().publish(SocialEvent::Followed {
            follower_id: user.user_id,
            follower_dense: user.dense_id,
            followee_id: target,
            followee_dense,
        });
        self.bus().publish(SocialEvent::Engaged {
            viewer_id: user.user_id,
            post_id: None,
            author_id: target,
            kind: EngagementKind::Follow,
            request_id: None,
        });
        Ok("following")
    }

    /// Commits `tx`. A test seam may turn a commit that went through into the error of one
    /// whose answer was lost.
    pub(crate) async fn commit(
        &self,
        tx: sqlx::Transaction<'static, sqlx::Postgres>,
    ) -> Result<(), sqlx::Error> {
        tx.commit().await?;
        if self.seam("committed").await {
            return Err(sqlx::Error::Io(std::io::ErrorKind::ConnectionReset.into()));
        }
        Ok(())
    }

    /// The statements of an unfollow, in the lock order of a follow: both users rows, the
    /// follower's lock 7008, then, when `withdraw` is set, a waiting request of the target, which
    /// an unfollow withdraws, then the follow row and the counters. Lock 7008 serialises it with
    /// an approval of the same requester: an approval that consumed the request first has
    /// committed its follow when the lock is granted, and this deletes it; one that comes after
    /// finds no request. Once a withdrawal answers, no follow and no request of the pair exists
    /// unless a follow call of the follower that had not finished when it started made one.
    async fn unfollow_in(
        &self,
        conn: &mut sqlx::PgConnection,
        follower: Id,
        target: Id,
        withdraw: bool,
    ) -> Result<Option<(u32, u32)>, sqlx::Error> {
        lock_users(conn, follower, target).await?;
        self.seam("locked").await;
        sqlx::query(FOLLOW_CAP_LOCK_SQL)
            .bind(fold31(follower))
            .execute(&mut *conn)
            .await?;
        self.seam("unfollow_cap_locked").await;
        // Both go: a follow call that checked before an approval committed can have added a
        // request beside the follow the approval made.
        if withdraw {
            sqlx::query(DELETE_REQUEST_SQL)
                .bind(follower.as_i64())
                .bind(target.as_i64())
                .execute(&mut *conn)
                .await?;
        }
        let deleted: Option<(Option<i32>, Option<i32>)> = sqlx::query_as(DELETE_FOLLOW_SQL)
            .bind(follower.as_i64())
            .bind(target.as_i64())
            .fetch_optional(&mut *conn)
            .await?;
        let Some((follower_dense, followee_dense)) = deleted else {
            return Ok(None);
        };
        self.seam("written").await;
        adjust_follow_counts(conn, follower, target, -1).await?;
        self.seam("counted").await;
        let dense = |d: Option<i32>| d.and_then(|d| u32::try_from(d).ok()).unwrap_or(0);
        Ok(Some((dense(follower_dense), dense(followee_dense))))
    }

    /// Runs `unfollow_in_task` in a task of its own, like a follow.
    async fn unfollow(&self, user: &CurrentUser, target: Id) -> Result<(), ApiError> {
        let (graph, follower) = (self.clone(), user.user_id);
        finish_write(
            "unfollowing a user",
            tokio::spawn(async move { graph.unfollow_in_task(follower, target, true).await }),
        )
        .await
    }

    /// An unfollow, holding the followers cache guard like a follow. Removing a follower is the
    /// same write seen from the followee's side, so it runs this too, with `withdraw` unset: it
    /// removes a follow only, and a request from that user waits to be approved or declined.
    pub(crate) async fn unfollow_in_task(
        &self,
        follower: Id,
        target: Id,
        withdraw: bool,
    ) -> Result<(), ApiError> {
        let write = self.write_followers(target);
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("starting an unfollow"))?;
        self.seam("begun").await;
        let (follower_dense, followee_dense) =
            match self.unfollow_in(&mut tx, follower, target, withdraw).await {
                Ok(Some(dense)) => {
                    self.seam("committing").await;
                    if let Err(e) = self.commit(tx).await {
                        write.lost();
                        return Err(sn_db::map_err("committing an unfollow", e));
                    }
                    write.committed(dense.0, false);
                    dense
                }
                Ok(None) => {
                    write.unchanged();
                    // The withdrawal of a request, if any, is all there is to keep.
                    tx.commit().await.map_err(db("ending an unfollow"))?;
                    return Ok(());
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(sn_db::map_err("unfollowing a user", e));
                }
            };
        self.bus().publish(SocialEvent::Unfollowed {
            follower_id: follower,
            follower_dense,
            followee_id: target,
            followee_dense,
        });
        Ok(())
    }

    /// Briefs of `ids` in their order, missing ones left out.
    pub(crate) async fn briefs(&self, ids: &[i64]) -> Result<Vec<UserBrief>, ApiError> {
        let ids: Vec<Id> = ids.iter().copied().map(Id::from_i64).collect();
        self.accounts().briefs(&ids).await
    }

    /// One page of followers or followees of `owner` for `viewer`, or 404 when the viewer may
    /// not read the owner's lists.
    async fn list_page(
        &self,
        limiter: &RateLimiter,
        user: &CurrentUser,
        raw_owner: &str,
        query: Option<&str>,
        page_sql: &str,
    ) -> Result<Page<UserBrief>, ApiError> {
        let viewer = user.user_id;
        let (limit, cursor) = page_query(query)?;
        let owner: Id = raw_owner.parse().map_err(|_| not_found())?;
        check_rate(self, limiter, RateAction::GraphRead, user)?;
        let visible: bool = sqlx::query_scalar(LISTS_VISIBLE_SQL)
            .bind(viewer.as_i64())
            .bind(owner.as_i64())
            .fetch_one(self.pool())
            .await
            .map_err(db("checking a list's visibility"))?;
        if !visible {
            return Err(not_found());
        }
        let rows: Vec<i64> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{page_sql}{}", limit + 1)))
                .bind(viewer.as_i64())
                .bind(owner.as_i64())
                .bind(cursor.unwrap_or(0))
                .fetch_all(self.pool())
                .await
                .map_err(db("listing follows"))?;
        let (rows, next_cursor) = split_page(rows, limit, |id| *id);
        Ok(Page {
            items: self.briefs(&rows).await?,
            next_cursor,
        })
    }
}

/// `GET /users/by-username/{username}`: 200 Profile, or 404. Opening another user's profile
/// publishes an engagement of kind profile open.
async fn profile(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(username): Path<String>,
) -> Result<Json<Profile>, ApiError> {
    if !valid_username(&username) {
        return Err(not_found());
    }
    check_rate(&graph, &limiter, RateAction::GraphRead, &user)?;
    type Row = (
        i64,
        String,
        String,
        Option<String>,
        bool,
        String,
        i64,
        i64,
        i64,
        bool,
        bool,
        bool,
        bool,
    );
    let row: Option<Row> = sqlx::query_as(PROFILE_SQL)
        .bind(user.user_id.as_i64())
        .bind(&username)
        .fetch_optional(graph.pool())
        .await
        .map_err(db("loading a profile"))?;
    let Some((
        id,
        username,
        display_name,
        avatar,
        is_private,
        bio,
        posts,
        followers,
        following,
        follows,
        followed_by,
        requested,
        muting,
    )) = row
    else {
        return Err(not_found());
    };
    let id = Id::from_i64(id);
    let own = id == user.user_id;
    let relationship = (!own).then_some(RelationshipView {
        following: if follows {
            "following"
        } else if requested {
            "requested"
        } else {
            "none"
        },
        followed_by,
        muting,
    });
    let profile = Profile {
        user: UserBrief {
            id,
            username,
            display_name,
            avatar: parse_avatar(avatar.as_deref()),
            is_private,
        },
        bio,
        post_count: posts.max(0),
        follower_count: followers.max(0),
        following_count: following.max(0),
        relationship,
        can_view_posts: own || !is_private || follows,
    };
    if !own {
        graph.bus().publish(SocialEvent::Engaged {
            viewer_id: user.user_id,
            post_id: None,
            author_id: id,
            kind: EngagementKind::ProfileOpen,
            request_id: None,
        });
    }
    Ok(Json(profile))
}

async fn followers(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(owner): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<UserBrief>>, ApiError> {
    graph
        .list_page(
            &limiter,
            &user,
            &owner,
            query.as_deref(),
            FOLLOWERS_PAGE_SQL,
        )
        .await
        .map(Json)
}

async fn following(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(owner): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<UserBrief>>, ApiError> {
    graph
        .list_page(
            &limiter,
            &user,
            &owner,
            query.as_deref(),
            FOLLOWING_PAGE_SQL,
        )
        .await
        .map(Json)
}

/// How long a user counts as new for the follow rate (DESIGN 4.12).
const NEW_USER: time::Duration = time::Duration::hours(24);

/// `PUT /users/{user_id}/follow`: a public target, or any target already followed, answers
/// `following`; a private target not followed answers `requested` and holds a follow request
/// until the target approves or denies it; a missing, suspended, pending deletion or hidden
/// target answers 404; the user themself answers 422; past the caps of DESIGN 4.12, 409
/// `conflict` with `limit` `followees` or `follow_requests`. A user younger than 24 hours spends
/// the `follow_new_user` rule instead of `follow`.
async fn follow(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(Empty {}): Json<Empty>,
) -> Result<Json<FollowState>, ApiError> {
    let target: Id = target.parse().map_err(|_| not_found())?;
    if target == user.user_id {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "you cannot follow yourself",
        ));
    }
    let created = graph
        .accounts()
        .created_at(user.user_id)
        .await
        .map_err(db("reading the account's age"))?;
    let new_user = created.is_some_and(|at| at > time::OffsetDateTime::now_utc() - NEW_USER);
    let action = if new_user {
        RateAction::FollowNewUser
    } else {
        RateAction::Follow
    };
    check_rate(&graph, &limiter, action, &user)?;
    let following = graph.follow(&user, target).await?;
    Ok(Json(FollowState { following }))
}

/// `DELETE /users/{user_id}/follow`: 204 whether or not a follow existed, so the answer says
/// nothing about the target.
async fn unfollow(
    State(graph): State<Graph>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Ok(target) = target.parse::<Id>() {
        graph.unfollow(&user, target).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The answer of a write's task, or 500 when the task panicked. A write task holds one pool
/// connection while it runs, so the pool bounds how many run at once. At shutdown, graceful
/// shutdown awaits the requests in flight and so their tasks; a task still running when the
/// process exits leaves an uncommitted transaction the server rolls back, and a commit already
/// sent lands or not on the server while the cache it would have touched is gone with the
/// process.
pub(crate) async fn finish_write<T>(
    context: &'static str,
    task: tokio::task::JoinHandle<Result<T, ApiError>>,
) -> Result<T, ApiError> {
    task.await
        .unwrap_or_else(|e| Err(ApiError::internal(context, &e)))
}

/// The exclusive upper end of the range of names that start with `prefix`: the prefix with its
/// last byte raised by one. Every byte of a valid prefix is printable ASCII below `{`, so the
/// raised byte is ASCII too.
fn prefix_end(prefix: &str) -> String {
    let mut bytes = prefix.as_bytes().to_vec();
    if let Some(last) = bytes.last_mut() {
        *last += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `GET /search/users?q=`: up to 20 shown users whose name starts with `q`, case insensitively,
/// in name order.
async fn search(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Vec<UserBrief>>, ApiError> {
    let q = query_pairs(query.as_deref())
        .into_iter()
        .find(|(k, _)| k == "q")
        .map(|(_, v)| v)
        .unwrap_or_default();
    if !(1..=QUERY_MAX_CHARS).contains(&q.chars().count()) {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "q must be 1 to 30 characters",
        ));
    }
    check_rate(&graph, &limiter, RateAction::Search, &user)?;
    // A character no username holds matches nobody, which needs no query.
    if !q.bytes().all(username_byte) {
        return Ok(Json(Vec::new()));
    }
    let start = q.to_ascii_lowercase();
    let end = prefix_end(&start);
    let ids: Vec<i64> = sqlx::query_scalar(SEARCH_SQL)
        .bind(user.user_id.as_i64())
        .bind(&start)
        .bind(&end)
        .fetch_all(graph.pool())
        .await
        .map_err(db("searching users"))?;
    debug_assert!(ids.len() <= SEARCH_RESULTS as usize);
    Ok(Json(graph.briefs(&ids).await?))
}

/// `GET /suggestions/popular-users`: the 5 most followed public users, without users a block
/// separates from the viewer.
async fn popular_users(
    State(graph): State<Graph>,
    user: CurrentUser,
) -> Result<Json<Vec<UserBrief>>, ApiError> {
    let candidates = graph
        .popular_candidates()
        .await
        .map_err(db("ranking popular users"))?;
    let ids: Vec<i64> = sqlx::query_scalar(POPULAR_SHOWN_SQL)
        .bind(user.user_id.as_i64())
        .bind(candidates.as_slice())
        .fetch_all(graph.pool())
        .await
        .map_err(db("filtering popular users"))?;
    debug_assert!(ids.len() <= POPULAR_SHOWN);
    Ok(Json(graph.briefs(&ids).await?))
}

/// `GET /notifications`: the user's notifications, newest first.
async fn notifications(
    State(graph): State<Graph>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<NotificationView>>, ApiError> {
    type Row = (
        i64,
        i16,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Timestamp,
        bool,
    );
    let (limit, cursor) = page_query(query.as_deref())?;
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{NOTIFICATIONS_PAGE_SQL}{}",
        limit + 1
    )))
    .bind(user.user_id.as_i64())
    .bind(cursor.unwrap_or(i64::MAX))
    .fetch_all(graph.pool())
    .await
    .map_err(db("listing notifications"))?;
    let (rows, next_cursor) = split_page(rows, limit, |r| r.0);
    let mut actors: Vec<i64> = rows.iter().filter_map(|r| r.2).collect();
    actors.sort_unstable();
    actors.dedup();
    let briefs = graph.briefs(&actors).await?;
    let items = rows
        .into_iter()
        .filter_map(
            |(id, kind, actor, post, comment, statement, report, created_at, read)| {
                let kind = NotificationKind::from_i16(kind)?;
                let actor = match actor {
                    Some(a) => Some(briefs.iter().find(|b| b.id.as_i64() == a)?.clone()),
                    None => None,
                };
                Some(NotificationView {
                    id: Id::from_i64(id),
                    kind: kind.as_str(),
                    actor,
                    post_id: post.map(Id::from_i64),
                    comment_id: comment.map(Id::from_i64),
                    statement_id: statement.map(Id::from_i64),
                    report_id: report.map(Id::from_i64),
                    created_at: rfc3339(created_at),
                    read,
                })
            },
        )
        .collect();
    Ok(Json(Page { items, next_cursor }))
}

/// `POST /notifications/read`: marks the user's notifications up to `up_to_id` read.
async fn mark_read(
    State(graph): State<Graph>,
    user: CurrentUser,
    Json(body): Json<ReadBody>,
) -> Result<StatusCode, ApiError> {
    sqlx::query(MARK_READ_SQL)
        .bind(user.user_id.as_i64())
        .bind(body.up_to_id.as_i64())
        .execute(graph.pool())
        .await
        .map_err(db("marking notifications read"))?;
    Ok(StatusCode::NO_CONTENT)
}
